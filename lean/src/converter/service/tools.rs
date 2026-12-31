//! What the job service runs besides its job store and staging area
//! (runtime.js serviceDeps): ffprobe inspection, the telemetry timeline,
//! the telemetry writers, the verifier, the encoder planner, the network
//! checks and the destination guard. `Tools` is the seam the tests use.

use super::super::error::{CError, CResult};
use super::super::planner::{self, Planner, Selected};
use super::super::process::{BoundedRunner, ProcResult, RunOptions, Runner};
use super::super::recovery::{self, Facts, ReplaceState};
use super::super::snapshot::{Artifact, Registry};
use super::super::timeline::{self, Timeline};
use super::super::verifier::{self, Verdict, VerifyOptions};
use super::super::adapters::{self, Codec};
use super::super::jobstore::states::JobState;
use super::super::jobstore::Manifest;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// inspectVideo's answer (parseVideoProbe)
#[derive(Debug, Clone, PartialEq)]
pub struct Inspected {
    pub codec: String,
    pub duration_seconds: f64,
}

#[derive(Debug, PartialEq)]
pub enum SourceFrames {
    Count(u64),
    Inconclusive(String),
}

pub struct VerifyRequest<'a> {
    pub source: &'a str,
    pub candidate: &'a str,
    pub codec: &'a str,
    pub profile_id: &'a str,
    pub timeline: &'a Timeline,
    pub source_duration_us: Option<f64>,
    pub verify_mode: &'static str,
    pub keep_off_target: bool,
    pub allow_larger: bool,
    pub cancel: Arc<AtomicBool>,
    /// GPU decode for a Full verify (empty: the CPU)
    pub decode_accel: Vec<String>,
    pub on_decode_accel_fallback: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub trait Tools: Send + Sync {
    fn inspect_video(&self, source: &str, cancel: &Arc<AtomicBool>) -> CResult<Inspected>;
    /// Prove the original has packets but no playable frames. An unavailable
    /// or incomplete decode cannot authorize keeping a failed encode's source.
    fn source_has_no_playable_frames(&self, source: &str, cancel: &Arc<AtomicBool>) -> CResult<bool> {
        Ok(self.decode_source_frames(source, None, cancel)? == SourceFrames::Count(0))
    }
    fn decode_source_frames(&self, _source: &str, _expected_packets: Option<u64>, _cancel: &Arc<AtomicBool>) -> CResult<SourceFrames> {
        Ok(SourceFrames::Inconclusive("source decoder unavailable".into()))
    }
    fn read_timeline(&self, source: &str, cancel: &AtomicBool) -> CResult<Timeline>;
    fn write_telemetry(&self, codec: &str, candidate: &str, timeline: &Timeline, cancel: &AtomicBool) -> CResult<()>;
    fn verify(&self, r: &VerifyRequest) -> Verdict;
    /// The leftover tidy's proof that `converted` is a whole, good copy of `original`
    /// (leftovers::verify_converted): only reads both. Tools that cannot run the verifier
    /// say so, and the original is kept.
    fn verify_converted(&self, _original: &Path, _converted: &Path, _codec: &str) -> Result<(), String> {
        Err("no verifier here".into())
    }
    fn select(&self, codec: &str) -> CResult<Selected>;
    fn select_cpu_fallback(&self, codec: &str) -> CResult<Selected>;
    /// planner.selectFor(codec, device): a lane's GPU proven with its own arguments
    fn select_for(&self, codec: &str, _device: &super::super::planner::Device) -> CResult<Selected> {
        self.select(codec)
    }
    fn ffmpeg_path(&self) -> &str;
    /// Dimensions for the local GPU memory budget. Missing metadata uses the
    /// conservative UHD estimate; it does not weaken source verification.
    fn video_dimensions(&self, _source:&str, _cancel:&Arc<AtomicBool>)->Option<(u64,u64)> { None }
    /// network.checkPath(target, { allowAncestor })
    fn check_path(&self, target: &str, allow_ancestor: bool) -> bool {
        let mut probe = super::super::owned::resolve(Path::new(target));
        loop {
            match std::fs::metadata(&probe).map(|_| ()).or_else(|e| if e.kind() == std::io::ErrorKind::PermissionDenied { Err(e) } else { Err(e) }) {
                Ok(()) => return true,
                Err(e) => {
                    if e.kind() != std::io::ErrorKind::NotFound || !allow_ancestor {
                        return false;
                    }
                    match probe.parent() {
                        Some(p) if p != probe => probe = p.to_path_buf(),
                        _ => return false,
                    }
                }
            }
        }
    }
    /// createRecoveryInspector
    fn inspect_recovery(&self, m: &Manifest, cancel: &AtomicBool) -> CResult<Facts> {
        inspect_recovery(m, cancel)
    }
    /// readMp4VideoCodec for discovery (mp4Header.js): 'h264' / 'h265' /
    /// 'av1', None for anything else; file system errors are returned so
    /// discovery waits for the share
    fn read_video_codec(&self, source: &str, size: u64, cancel: &AtomicBool) -> std::io::Result<Option<String>> {
        let o = super::super::mp4_header::ReadOptions { size: Some(size), cancel: Some(cancel), ..Default::default() };
        Ok(super::super::mp4_header::read_mp4_video_codec(Path::new(source), &o)?.map(str::to_string))
    }
}

/// server/converterHost.js RETRYABLE (network.isRetryable)
pub const RETRYABLE: [&str; 12] = ["ENOENT", "ENOTCONN", "ENETDOWN", "EHOSTUNREACH", "ECONNRESET", "ETIMEDOUT", "EIO", "EHOSTDOWN", "ESTALE", "EAGAIN", "ECONNABORTED", "ENETUNREACH"];

pub fn is_retryable(code: &str) -> bool {
    RETRYABLE.contains(&code)
}

/// parseVideoProbe
pub fn parse_video_probe(r: &ProcResult) -> CResult<Inspected> {
    let fail = || CError::code("VIDEO_INSPECTION_FAILED");
    if r.status != Some(0) || r.error.is_some() || r.timed_out || r.output_limit_exceeded {
        return Err(fail());
    }
    let parsed: Value = serde_json::from_str(&r.stdout).map_err(|_| fail())?;
    let streams = parsed.get("streams").and_then(Value::as_array).ok_or_else(fail)?;
    if streams.len() > 1 || streams.first().is_some_and(|s| s["codec_type"].as_str().is_some_and(|kind| kind != "video")) {
        return Err(CError::new("SOURCE_EXTRA_TRACKS", "This clip has sound or other tracks the converter would drop."));
    }
    let stream = streams.first();
    let codec = match stream.and_then(|s| s.get("codec_name")).and_then(Value::as_str) {
        Some("h264") => "h264",
        Some("hevc") => "h265",
        Some("av1") => "av1",
        _ => return Err(fail()),
    };
    // Recorder shutdown stubs can have no duration at all. They are kept,
    // never submitted to an encoder; an unknown/zero frame count is not proof.
    if codec == "h264" && stream.and_then(|s| s.get("nb_frames")).is_some_and(|v| v == "1" || v == 1) {
        return Err(CError::code("SOURCE_TOO_SHORT"));
    }
    // Number(stream.duration || format.duration)
    let pick = |v: Option<&Value>| -> Option<Value> { v.filter(|x| super::super::jobstore::normalize::truthy(x)).cloned() };
    let raw = pick(stream.and_then(|s| s.get("duration"))).or_else(|| pick(parsed.get("format").and_then(|f| f.get("duration"))));
    let duration = match raw {
        Some(Value::String(s)) => verifier::js_number(&s),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    };
    if !duration.is_finite() || duration <= 0.0 {
        return Err(fail());
    }
    Ok(Inspected { codec: codec.into(), duration_seconds: duration })
}

pub fn probe_args(source: &str) -> Vec<String> {
    ["-v", "error", "-show_streams", "-show_entries", "stream=codec_type,codec_name,duration,nb_frames:format=duration", "-of", "json", source].iter().map(|s| s.to_string()).collect()
}

/// createRecoveryInspector(manifest): the facts of the job's active clip.
pub fn inspect_recovery(m: &Manifest, cancel: &AtomicBool) -> CResult<Facts> {
    let item = m.active_item();
    let recovery_from = super::recorded_from(m);
    let replacing = m.state() == JobState::Replacing || recovery_from == Some(JobState::Replacing);
    let copying = m.state() == JobState::Copying || recovery_from == Some(JobState::Copying);
    // item.ownedPaths || manifest.ownedPaths || {}
    let owned = item.and_then(|i| i.get("ownedPaths")).filter(|v| v.is_object()).or_else(|| m.get("ownedPaths").filter(|v| v.is_object()).cloned());
    let path_of = |k: &str| owned.as_ref().and_then(|o| o.get(k)).and_then(Value::as_str).map(str::to_string);
    let config = m.config();
    let separate_final = if config["outputMode"] == "replace" {
        None
    } else {
        match (config.get("destinationRoot").and_then(Value::as_str), item.and_then(|i| i.str("relativePath")).as_deref()) {
            (Some(d), Some(rel)) if !d.is_empty() && !rel.is_empty() => {
                let mut p = super::super::owned::resolve(Path::new(d));
                for part in rel.split('/') {
                    p.push(part);
                }
                Some(super::super::owned::resolve(&p).to_string_lossy().to_string())
            }
            _ => None,
        }
    };
    let artifact: Option<Artifact> = item
        .and_then(|i| i.get("publicationArtifact"))
        .filter(|v| v.is_object())
        .or_else(|| m.get("publicationArtifact").filter(|v| v.is_object()).cloned())
        .and_then(|v| serde_json::from_value(v).ok());
    let source = item.and_then(|i| i.str("sourcePath"));
    let (rc, ec, dp, rb) = (path_of("replacementCandidate"), path_of("encodedCandidate"), path_of("destinationPartial"), path_of("replacementBackup"));
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(CError::code("CANCELLED"));
    }
    // (no clip: nothing at its paths)
    let src = source.clone().unwrap_or_default();
    let s = ReplaceState {
        replacing: replacing && source.is_some(),
        copying,
        source: &src,
        separate_final: if config["outputMode"] == "replace" { None } else { separate_final.as_deref() },
        replacement_candidate: rc.as_deref(),
        encoded_candidate: ec.as_deref(),
        destination_partial: dp.as_deref(),
        replacement_backup: rb.as_deref(),
        artifact: artifact.as_ref(),
    };
    let mut facts = recovery::inspect(&s, Some(cancel)).map_err(CError::from)?;
    if replacing && artifact.is_none() && facts.source_exists {
        if let Some(mark) = item.and_then(|i| i.get("expectedOutput")).and_then(|v| serde_json::from_value::<super::super::staging::Mark>(v.clone()).ok()) {
            facts.final_valid = recovery::matches_content(&src, mark.size, &mark.sha256, Some(cancel))?;
        }
    }
    if copying && facts.partial_exists && facts.final_valid && !facts.partial_final_proven {
        if let (Some(partial), Some(dest), Some(a), Some(meta)) = (dp.as_deref(), separate_final.as_deref(), artifact.as_ref(),
            item.and_then(|i| i.get("ownedArtifacts")).and_then(|v| v.get("destinationPartial").cloned()).and_then(|v| serde_json::from_value(v.clone()).ok())) {
            use std::os::unix::fs::MetadataExt;
            let st = std::fs::symlink_metadata(partial)?;
            facts.partial_final_proven = st.is_file() && st.nlink() == 1
                && recovery::recorded_copy_pair(partial, &meta, &std::fs::symlink_metadata(dest)?, a)
                && recovery::matches_digest(partial, a, Some(cancel))?;
        }
    }
    if replacing && source.is_none() {
        // exists(replacing ? owned.replacementCandidate : ...) with no final to check
        facts.candidate_exists = rc.as_deref().is_some_and(|p| std::fs::symlink_metadata(p).is_ok());
        facts.final_exists = false;
        facts.source_exists = false;
        facts.final_valid = false;
    }
    Ok(facts)
}

/// The tools of a real server: ffprobe/ffmpeg as child processes, the
/// round-one telemetry writers and verifier.
pub struct RealTools {
    pub ffmpeg: String,
    pub ffprobe: String,
    pub registry: Arc<Registry>,
    pub planner: Arc<Planner<BoundedRunner>>,
    pub runner: BoundedRunner,
}

impl RealTools {
    pub fn new(ffmpeg: &str, ffprobe: &str, registry: Arc<Registry>) -> RealTools {
        Self::with_planner(ffmpeg, ffprobe, registry, Arc::new(Planner::new(BoundedRunner::host(), "linux", ffmpeg)))
    }
    /// sharing the runtime's planner (its proofs serve the device list too)
    pub fn with_planner(ffmpeg: &str, ffprobe: &str, registry: Arc<Registry>, planner: Arc<Planner<BoundedRunner>>) -> RealTools {
        RealTools { ffmpeg: ffmpeg.into(), ffprobe: ffprobe.into(), registry, planner, runner: BoundedRunner::host() }
    }
}

fn codec_of(c: &str) -> CResult<Codec> {
    match c {
        "h265" => Ok(Codec::H265),
        "av1" => Ok(Codec::Av1),
        _ => Err(CError::code("UNSUPPORTED_CODEC")),
    }
}

pub(super) fn no_playable_frames_error() -> CError {
    CError::new("SOURCE_NO_PLAYABLE_FRAMES", "The recording has no complete frame to play. Kept as recorded.")
}

pub(super) type SourceVersion = (u64, u64, u64, i64, i64, i64, i64);

pub(super) fn source_version(source: &str) -> Option<SourceVersion> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(source).ok().filter(|m| m.is_file())?;
    Some((m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec()))
}

impl Tools for RealTools {
    fn decode_source_frames(&self, source: &str, expected_packets: Option<u64>, cancel: &Arc<AtomicBool>) -> CResult<SourceFrames> {
        // show_frames forces a full decode and emits an explicit [] for zero
        // frames. A missing nb_read_frames field alone is not a zero count.
        // No interval, packet or frame limit: reaching a bound is inconclusive.
        let before = source_version(source);
        let args = ["-v", "error", "-select_streams", "v:0", "-count_packets", "-count_frames", "-show_frames", "-show_entries",
            "frame=media_type:stream=nb_read_packets,nb_read_frames", "-of", "json", source].map(str::to_string);
        let result = self.runner.run(&self.ffprobe, &args, &RunOptions { timeout_ms: Some(30_000), cancel: Some(cancel.clone()), cwd: None });
        if cancel.load(std::sync::atomic::Ordering::SeqCst) || result.as_ref().is_ok_and(|r| r.aborted) {
            return Err(CError::code("CANCELLED"));
        }
        if before.is_none() { return Ok(SourceFrames::Inconclusive("source identity unavailable before decode".into())); }
        if before != source_version(source) { return Ok(SourceFrames::Inconclusive("source changed during decode".into())); }
        let count = result.map_err(|_| "source probe could not run".to_owned()).and_then(|r| decoded_frame_count(&r, expected_packets));
        Ok(match count {
            Ok(n) => SourceFrames::Count(n),
            Err(reason) => SourceFrames::Inconclusive(reason),
        })
    }
    fn video_dimensions(&self, source:&str, cancel:&Arc<AtomicBool>)->Option<(u64,u64)> {
        let args=["-v","error","-select_streams","v:0","-show_entries","stream=width,height","-of","json",source].map(str::to_string);
        let r=self.runner.run(&self.ffprobe,&args,&RunOptions{timeout_ms:Some(5000),cancel:Some(cancel.clone()),..Default::default()}).ok()?;
        if r.status!=Some(0)||r.timed_out||r.aborted||r.output_limit_exceeded {return None;}
        let v:Value=serde_json::from_str(&r.stdout).ok()?;
        let (w,h)=(v["streams"][0]["width"].as_u64()?,v["streams"][0]["height"].as_u64()?);
        (w>0&&h>0&&w<=32768&&h<=32768).then_some((w,h))
    }
    fn inspect_video(&self, source: &str, cancel: &Arc<AtomicBool>) -> CResult<Inspected> {
        let before = source_version(source);
        let run = |timeout: u64| self.runner.run(&self.ffprobe, &probe_args(source), &RunOptions { timeout_ms: Some(timeout), cancel: Some(cancel.clone()), cwd: None }).map_err(|_| CError::code("VIDEO_INSPECTION_FAILED"));
        let first = run(30_000)?;
        if cancel.load(std::sync::atomic::Ordering::SeqCst) || first.aborted {
            return Err(CError::code("CANCELLED"));
        }
        let timed_out = first.timed_out;
        let probe = if timed_out { run(120_000)? } else { first };
        if cancel.load(std::sync::atomic::Ordering::SeqCst) || probe.aborted {
            return Err(CError::code("CANCELLED"));
        }
        let inspected = parse_video_probe(&probe).or_else(|e| {
            // Read the original, never an encoder output. Keep the network
            // error if the share failed during the read.
            if e.code != "VIDEO_INSPECTION_FAILED" { return Err(e); }
            let bytes = match std::fs::read(source) {
                Ok(bytes) => bytes,
                Err(err) if is_retryable(super::super::owned::errno_code(&err)) => return Err(err.into()),
                Err(_) => return Err(e),
            };
            if cancel.load(std::sync::atomic::Ordering::SeqCst) { return Err(CError::code("CANCELLED")); }
            if let Some(defect) = index_rejection(source, before, &bytes, &probe, timed_out) {
                return Err(defect);
            }
            if let Err(defect) = timeline::extract(&bytes) {
                let classified = source_defect(defect, &bytes);
                if kept_code(&classified.code).is_some() { return Err(classified); }
            }
            Err(e)
        })?;
        // Subsecond recordings can end before their first keyframe. Share one
        // bounded decode with the existing two-sample/100 ms shutdown check.
        let check_one_frame = inspected.duration_seconds <= 0.1 || probe_frame_count(&probe, "nb_frames") == Some(2);
        if inspected.codec == "h264" && (inspected.duration_seconds < 1.0 || check_one_frame) {
            match self.decode_source_frames(source, None, cancel)? {
                SourceFrames::Count(0) => return Err(no_playable_frames_error()),
                SourceFrames::Count(1) if check_one_frame => return Err(CError::code("SOURCE_TOO_SHORT")),
                _ => {}
            }
        }
        Ok(inspected)
    }
    fn read_timeline(&self, source: &str, cancel: &AtomicBool) -> CResult<Timeline> {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(CError::code("CANCELLED"));
        }
        let bytes = std::fs::read(source)?;
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(CError::code("CANCELLED"));
        }
        let timeline=timeline::extract(&bytes).map_err(|e|source_defect(e,&bytes))?;
        if verifier::zero_length_refusal(&timeline).is_some() {
            return Err(CError::new("SOURCE_DUPLICATE_TIMESTAMP","Two recorded frames share one timestamp."));
        }
        Ok(timeline)
    }
    fn write_telemetry(&self, codec: &str, candidate: &str, timeline: &Timeline, cancel: &AtomicBool) -> CResult<()> {
        adapters::write_telemetry(Path::new(candidate), timeline, codec_of(codec)?, cancel)
    }
    fn verify_converted(&self, original: &Path, converted: &Path, codec: &str) -> Result<(), String> {
        super::super::leftovers::verify_converted(original, converted, codec, &self.ffprobe, &self.ffmpeg, &self.runner, &self.registry, None)
    }
    fn verify(&self, r: &VerifyRequest) -> Verdict {
        let codec = match codec_of(r.codec) {
            Ok(c) => c,
            Err(_) => return Verdict { ok: false, reason: Some("verification-failed"), retryable: false, source_bytes: None, output_bytes: None, details: Value::Null, publication_artifact: None, same_seconds: false, same_frame_times: false },
        };
        let fallback = r.on_decode_accel_fallback.clone().map(|f| move || f());
        verifier::verify_candidate(&VerifyOptions {
            source: PathBuf::from(r.source),
            candidate: PathBuf::from(r.candidate),
            codec,
            profile_id: r.profile_id.into(),
            verify_mode: Some(r.verify_mode.into()),
            keep_off_target: r.keep_off_target,
            allow_larger: r.allow_larger,
            trusted_snapshot: true,
            adopt_candidate: true,
            decode_accel: r.decode_accel.clone(),
            source_duration_us: r.source_duration_us,
            source_timeline: Some(r.timeline),
            ffprobe_path: self.ffprobe.clone(),
            ffmpeg_path: self.ffmpeg.clone(),
            run_ffprobe: &self.runner,
            run_full_decode: &self.runner,
            registry: &self.registry,
            on_decode_accel_fallback: fallback.as_ref().map(|f| f as &(dyn Fn() + Sync)),
            cancel: Some(r.cancel.clone()),
        })
    }
    fn select(&self, codec: &str) -> CResult<Selected> {
        match self.planner.select(codec, true) {
            Ok(Some(s)) => Ok(s),
            Ok(None) => self.select_cpu_fallback(codec),
            Err(e) => Err(CError::new("ENCODER_UNAVAILABLE", e)),
        }
    }
    fn select_cpu_fallback(&self, codec: &str) -> CResult<Selected> {
        self.planner.select_cpu_fallback(codec).map_err(|e| CError::new("ENCODER_UNAVAILABLE", e))
    }
    fn select_for(&self, codec: &str, device: &super::super::planner::Device) -> CResult<Selected> {
        match self.planner.select_for(codec, device, true) {
            Ok(Some(s)) => Ok(s),
            Ok(None) => self.select_cpu_fallback(codec),
            Err(e) => Err(CError::new("ENCODER_UNAVAILABLE", e)),
        }
    }
    fn ffmpeg_path(&self) -> &str {
        &self.ffmpeg
    }
}

pub fn bitrate_floor(codec: &str) -> i64 {
    planner::bitrate_floor(codec)
}

fn complete_probe(r: &ProcResult) -> Result<Value, &'static str> {
    if r.aborted { return Err("probe aborted"); }
    if r.timed_out { return Err("probe timed out"); }
    if r.output_limit_exceeded { return Err("probe output limit exceeded"); }
    if r.error.is_some() { return Err("probe process error"); }
    if r.signal.is_some() { return Err("probe terminated by signal"); }
    if r.status != Some(0) { return Err("probe did not exit successfully"); }
    serde_json::from_str(&r.stdout).map_err(|_| "invalid probe JSON")
}

fn stream_count(parsed: &Value, field: &str) -> Option<u64> {
    let streams = parsed.get("streams")?.as_array()?;
    if streams.len() != 1 { return None; }
    let count = streams[0].get(field)?;
    count.as_u64().or_else(|| count.as_str()?.parse().ok())
}

fn probe_frame_count(r: &ProcResult, field: &str) -> Option<u64> {
    stream_count(&complete_probe(r).ok()?, field)
}

fn decoded_frame_count(r: &ProcResult, expected_packets: Option<u64>) -> Result<u64, String> {
    let parsed = complete_probe(r)?;
    if !r.stderr.is_empty() { return Err("probe stderr present".into()); }
    let packets = stream_count(&parsed, "nb_read_packets").ok_or("missing or invalid packet count")?;
    if let Some(expected) = expected_packets {
        if packets != expected { return Err(format!("read {packets} packets, expected {expected}")); }
    }
    if packets == 0 { return Err("no video packets read".into()); }
    let frames = parsed["frames"].as_array().ok_or("missing decoded frame list")?;
    if frames.iter().any(|f| f["media_type"] != "video") { return Err("non-video entry in decoded frame list".into()); }
    // ffprobe omits nb_read_frames for zero. A supplied counter must agree
    // with the explicit frame list, including for the one-frame shutdown case.
    if frames.is_empty() && parsed["streams"][0].get("nb_read_frames").is_none() { return Ok(0); }
    let count = stream_count(&parsed, "nb_read_frames").ok_or("missing or invalid decoded frame count")?;
    if count != frames.len() as u64 { return Err(format!("frame counter is {count}, frame list has {}", frames.len())); }
    Ok(count)
}

#[cfg(test)]
#[test]
fn shutdown_stub_partial_probe_counts_are_never_proof() {
    let good = ProcResult { status: Some(0), stdout: r#"{"streams":[{"nb_read_frames":"1"}]}"#.into(), ..Default::default() };
    assert_eq!(probe_frame_count(&good, "nb_read_frames"), Some(1));
    for incomplete in [
        ProcResult { timed_out: true, ..good.clone() },
        ProcResult { aborted: true, ..good.clone() },
        ProcResult { output_limit_exceeded: true, ..good.clone() },
        ProcResult { error: Some("PROCESS_START_FAILED".into()), ..good.clone() },
        ProcResult { status: None, ..good.clone() },
    ] { assert_eq!(probe_frame_count(&incomplete, "nb_read_frames"), None); }
}

#[cfg(test)]
#[test]
fn no_playable_stub_requires_a_clean_complete_decode_and_packets() {
    let good = ProcResult { status: Some(0), stdout: r#"{"frames":[],"streams":[{"nb_read_packets":"7"}]}"#.into(), ..Default::default() };
    assert_eq!(decoded_frame_count(&good, None), Ok(0));
    assert_eq!(decoded_frame_count(&good, Some(8)).unwrap_err(), "read 7 packets, expected 8");
    for (incomplete, reason) in [
        (ProcResult { status: Some(1), ..good.clone() }, "exit"),
        (ProcResult { status: None, ..good.clone() }, "exit"),
        (ProcResult { timed_out: true, ..good.clone() }, "timed out"),
        (ProcResult { aborted: true, ..good.clone() }, "aborted"),
        (ProcResult { output_limit_exceeded: true, ..good.clone() }, "output limit"),
        (ProcResult { error: Some("PROCESS_START_FAILED".into()), ..good.clone() }, "process error"),
        (ProcResult { signal: Some("SIGTERM".into()), ..good.clone() }, "signal"),
        (ProcResult { stderr: "decoder error".into(), ..good.clone() }, "stderr"),
    ] { assert!(decoded_frame_count(&incomplete, None).unwrap_err().contains(reason), "{incomplete:?}"); }
    for body in [
        r#"{"streams":[{"nb_read_packets":"7"}]}"#, // absent count is not zero
        r#"{"frames":[],"streams":[{"nb_read_packets":"0"}]}"#,
        r#"{"frames":[],"streams":[{}]}"#,
        r#"{"frames":[],"streams":[{"nb_read_packets":"N/A"}]}"#,
        r#"{"frames":[],"streams":[{"nb_read_packets":"7","nb_read_frames":"1"}]}"#,
        r#"{"frames":[],"streams":[{"nb_read_packets":"7"},{"nb_read_packets":"7"}]}"#,
        r#"{"frames":[{"media_type":"video"}],"streams":[{"nb_read_packets":"7"}]}"#,
        r#"{"frames":[{"media_type":"audio"}],"streams":[{"nb_read_packets":"7","nb_read_frames":"1"}]}"#,
        r#"{"frames":null,"streams":[{"nb_read_packets":"7"}]}"#,
        "not json",
    ] { assert!(decoded_frame_count(&ProcResult { stdout: body.into(), ..good.clone() }, None).is_err(), "{body}"); }
}

/// A normal format rejection can corroborate the box layout. A process
/// failure, an I/O diagnostic (even alongside "moov atom not found"), or a
/// partial probe cannot. Never search the media payload for box names.
fn missing_index_diagnostic(probe: &ProcResult) -> Option<bool> {
    if probe.status != Some(1) || probe.signal.is_some() || probe.error.is_some()
        || probe.aborted || probe.timed_out || probe.output_limit_exceeded {
        return None;
    }
    let mut missing_index = false;
    for line in probe.stderr.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let message = line.strip_prefix('[').and_then(|s| s.split_once("] ")).map_or(line, |(_, msg)| msg);
        if message == "moov atom not found" {
            missing_index = true;
        } else if message != "Invalid data found when processing input" && !message.ends_with(": Invalid data found when processing input") {
            return None;
        }
    }
    Some(missing_index)
}

fn unfinished_error() -> CError {
    CError::new("SOURCE_UNFINISHED_FILE", "The original MP4 is missing its index or ends inside its media data.")
}

fn stable_read(source: &str, before: Option<SourceVersion>, bytes: &[u8]) -> bool {
    before.is_some_and(|v| v.2 == bytes.len() as u64 && Some(v) == source_version(source))
}

fn index_rejection(source: &str, before: Option<SourceVersion>, bytes: &[u8], probe: &ProcResult, first_timed_out: bool) -> Option<CError> {
    if first_timed_out { return None; }
    let missing = missing_index_diagnostic(probe)?;
    let defect = if unfinished_mp4(bytes, missing) {
        unfinished_error()
    } else if missing && invalid_mp4_start(bytes) && clean_mp4_rejection(source, probe) {
        CError::new("SOURCE_INVALID_MP4_START", "The first MP4 box has a non-printable type and extends past the end of the file.")
    } else {
        return None;
    };
    stable_read(source, before, bytes).then_some(defect)
}

/// A regular box length larger than the *whole* file, and no plausible
/// four-character type. Leave short headers, extended sizes and recognizable
/// boxes alone. This proves an invalid start, not that the file was ever video.
fn invalid_mp4_start(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize > bytes.len()
        && bytes[4..8].iter().any(|b| !(b' '..=b'~').contains(b))
}

/// Without a recognizable box, require ffprobe's complete empty JSON object
/// and exactly the two MP4 errors for this input. A suffix match could hide
/// a share error, a different path or a diagnostic from another demuxer.
fn clean_mp4_rejection(source: &str, probe: &ProcResult) -> bool {
    let mut lines = probe.stderr.lines();
    let address = lines.next()
        .and_then(|line| line.strip_prefix("[mov,mp4,m4a,3gp,3g2,mj2 @ 0x"))
        .and_then(|s| s.strip_suffix("] moov atom not found"));
    address.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
        && lines.next().and_then(|s| s.strip_suffix(": Invalid data found when processing input")) == Some(source)
        && lines.next().is_none()
        && serde_json::from_str::<Value>(&probe.stdout).is_ok_and(|v| v.as_object().is_some_and(|o| o.is_empty()))
}

/// A front-loaded index can pass ffprobe even when mdat was cut off.
/// The timeline might have come from a staged copy. Confirm against the
/// original before attributing that failure to the recording.
pub(super) fn original_mdat_error(error: CError, original: &str) -> CError {
    if error.code != "INVALID_MP4" || error.message != "MP4 box exceeds its containing range: mdat" {
        return error;
    }
    let Some(before) = source_version(original) else { return error };
    let Ok(bytes) = std::fs::read(original) else { return error };
    if unfinished_mp4(&bytes, false) && stable_read(original, Some(before), &bytes) {
        return unfinished_error();
    }
    error
}

fn unfinished_mp4(mut bytes: &[u8], missing_index: bool) -> bool {
    // ffprobe can print the same error for arbitrary data named .mp4.
    // Require a recognizable MP4 box even for that specific diagnostic.
    let (mut ftyp, mut mdat, mut moov) = (false, false, false);
    while !bytes.is_empty() {
        if bytes.len() < 8 { break; }
        let kind = &bytes[4..8];
        let (size, header) = match u32::from_be_bytes(bytes[..4].try_into().unwrap()) {
            0 => (bytes.len() as u64, 8),
            1 if bytes.len() >= 16 => (u64::from_be_bytes(bytes[8..16].try_into().unwrap()), 16),
            1 => break,
            n => (u64::from(n), 8),
        };
        if size < header { return false; }
        if size > bytes.len() as u64 {
            return ftyp && kind == b"mdat";
        }
        match kind {
            b"ftyp" if size >= header + 8 => ftyp = true,
            b"mdat" => mdat = true,
            b"moov" => moov = true,
            _ => {}
        }
        bytes = &bytes[size as usize..];
    }
    !moov && ((ftyp && mdat && bytes.is_empty()) || (missing_index && (ftyp || mdat)))
}

#[cfg(test)]
#[test]
fn unfinished_file_partial_probe_is_not_proof() {
    let rejected = ProcResult { status: Some(1), stderr: "moov atom not found".into(), ..Default::default() };
    assert_eq!(missing_index_diagnostic(&rejected), Some(true));
    for incomplete in [
        ProcResult { timed_out: true, ..rejected.clone() },
        ProcResult { aborted: true, ..rejected.clone() },
        ProcResult { output_limit_exceeded: true, ..rejected.clone() },
        ProcResult { error: Some("PROCESS_START_FAILED".into()), ..rejected.clone() },
        ProcResult { signal: Some("SIGTERM".into()), ..rejected.clone() },
        ProcResult { stderr: "moov atom not found\nConnection timed out".into(), ..rejected },
    ] { assert_eq!(missing_index_diagnostic(&incomplete), None); }
}

#[cfg(test)]
#[test]
fn invalid_mp4_start_needs_the_whole_rejection_for_this_file_and_a_stable_read() {
    use crate::converter::testutil::tempdir;
    let dir = tempdir().unwrap();
    let path = dir.path().join("generated clip.mp4");
    let source = path.to_str().unwrap();
    let bytes = [0x97, 0xfb, 0xc2, 0x92, 0x02, 0xf1, 0xdd, 0xe7].repeat(32);
    std::fs::write(source, &bytes).unwrap();
    let before = source_version(source);
    let missing = "[mov,mp4,m4a,3gp,3g2,mj2 @ 0x1ab] moov atom not found";
    let invalid = format!("{source}: Invalid data found when processing input");
    let clean = ProcResult { status: Some(1), stdout: "{\n\n}\n".into(),
        stderr: format!("{missing}\n{invalid}\n"), ..Default::default() };
    let check = |probe: &ProcResult| index_rejection(source, before, &bytes, probe, false);
    assert_eq!(check(&clean).unwrap().code, "SOURCE_INVALID_MP4_START");
    for probe in [
        ProcResult { timed_out: true, ..clean.clone() },
        ProcResult { signal: Some("SIGTERM".into()), ..clean.clone() },
        ProcResult { aborted: true, ..clean.clone() },
        ProcResult { output_limit_exceeded: true, ..clean.clone() },
        ProcResult { error: Some("PROCESS_START_FAILED".into()), ..clean.clone() },
        ProcResult { status: None, ..clean.clone() },
        ProcResult { status: Some(0), ..clean.clone() },
        ProcResult { status: Some(2), ..clean.clone() },
    ] { assert!(check(&probe).is_none(), "{probe:?}"); }
    for stdout in ["", "{", "{}\npartial", r#"{"streams":[]}"#, r#"{"format":{"duration":"1"}}"#] {
        assert!(check(&ProcResult { stdout: stdout.into(), ..clean.clone() }).is_none(), "{stdout}");
    }
    for stderr in [
        String::new(), missing.to_string(), invalid.clone(), format!("{invalid}\n{missing}"),
        format!("{missing}\nother.mp4: Invalid data found when processing input"),
        format!("{missing}\nInput/output error: Invalid data found when processing input"),
        format!("[read error] moov atom not found\n{invalid}"),
        clean.stderr.replace("0x1ab", "0x"), clean.stderr.replace("0x1ab", "0x1ab EIO"),
        format!("{missing}\n{invalid}\n{invalid}"), format!("Connection timed out\n{}", clean.stderr),
        format!("{}[file @ 0x1ab] Input/output error", clean.stderr),
    ] { assert!(check(&ProcResult { stderr, ..clean.clone() }).is_none()); }
    assert!(index_rejection(source, before, &bytes, &clean, true).is_none(), "first probe timed out");
    assert!(index_rejection(source, None, &bytes, &clean, false).is_none());
    assert!(index_rejection(source, before, &bytes[..128], &clean, false).is_none(), "short read");
    let link = dir.path().join("link.mp4");
    std::os::unix::fs::symlink(source, &link).unwrap();
    assert!(source_version(link.to_str().unwrap()).is_none());
    std::fs::File::open(source).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
    assert!(check(&clean).is_none(), "same length, different modification time");
    let current = source_version(source);
    let other = dir.path().join("other");
    std::fs::write(&other, &bytes).unwrap();
    std::fs::rename(other, source).unwrap();
    assert!(index_rejection(source, current, &bytes, &clean, false).is_none(), "same size, different file");
}

#[cfg(test)]
#[test]
fn invalid_mp4_start_does_not_guess_from_a_name_or_a_missing_index() {
    for bytes in [
        &b""[..], b"\xff\xff\xff\xff\xff\xff\xff", b"plain text named .mp4",
        b"\0\0\0\0\xff\xff\xff\xff", b"\0\0\0\x01\xff\xff\xff\xff\0\0\0\0\0\0\0\x10",
        b"\0\0\0\x08\xff\xff\xff\xff", b"\0\0\0\x08free", b"\xff\xff\xff\xffmdat",
        b"\xff\xff\xff\xffftyp", b"\xff\xff\xff\xffabcd", b"\0\0\0\x10ftypmp42\0\0\0\0",
    ] { assert!(!invalid_mp4_start(bytes), "{bytes:?}"); }
}

/// Only precise defects read from the original qualify. Never classify encoder
/// output or a generic probe/verifier failure as damage to the source.
fn source_defect(e:CError,bytes:&[u8])->CError {
    let code=if e.code=="INVALID_H264" && e.message=="NAL length exceeds sample boundary" && e.path.as_deref().is_some_and(|p|p.starts_with("samples[")) {Some("SOURCE_NAL_BOUNDARY")}
        else if e.code=="INVALID_MP4" && ["Truncated stsz full box","Truncated stsz table"].contains(&e.message.as_str()) && truncated_sample_table(bytes) {Some("SOURCE_UNFINISHED_SAMPLE_TABLE")} else {None};
    match code {Some(code)=>CError{code:code.into(),..e},None=>e}
}
fn truncated_sample_table(bytes:&[u8])->bool {
    use super::super::mp4w;
    let Ok(tree)=mp4w::parse(bytes) else {return false;};
    tree.find(mp4w::ROOT,b"stsz").iter().any(|&id| {
        let Ok(p)=tree.payload(id) else {return false;};
        // A constant-size table needs only the 12-byte header, no entries.
        if p.len()<12 {return true;}
        let size=u32::from_be_bytes(p[4..8].try_into().unwrap());
        let count=u32::from_be_bytes(p[8..12].try_into().unwrap());
        size==0 && (p.len() as u64)<12+u64::from(count)*4
    })
}
const KEPT_SOURCE_CODES: &[(&str, &str)] = &[
    ("SOURCE_NO_PLAYABLE_FRAMES", "source-no-playable-frames"),
    ("SOURCE_MISSING_REFERENCE_FRAMES", "source-missing-reference-frames"),
    ("SOURCE_DUPLICATE_TIMESTAMP", "source-duplicate-timestamp"),
    ("SOURCE_NAL_BOUNDARY", "source-nal-boundary"),
    ("SOURCE_UNFINISHED_FILE", "source-unfinished-file"),
    ("SOURCE_INVALID_MP4_START", "source-invalid-mp4-start"),
    ("SOURCE_UNFINISHED_SAMPLE_TABLE", "source-unfinished-sample-table"),
    ("SOURCE_MIXED_VIDEO_SETTINGS", "source-mixed-video-settings"),
    ("SOURCE_EXTRA_TRACKS", "source-extra-tracks"),
    ("SOURCE_ACCESS_CHANGED", "source-access-changed"),
    ("REPLACEMENT_OWNERSHIP", "replacement-ownership"),
];

pub fn kept_code(code: &str) -> Option<&'static str> {
    KEPT_SOURCE_CODES.iter().find_map(|&(error, reason)| (error == code).then_some(reason))
}

pub fn is_kept(code: &str) -> bool {
    kept_result(code).is_some()
}

pub(super) fn kept_result(code: &str) -> Option<&'static str> {
    match code {
        "no-savings" => Some("no-savings"),
        "too-short" => Some("too-short"),
        _ => KEPT_SOURCE_CODES.iter().find_map(|&(_, reason)| (reason == code).then_some(reason)),
    }
}
