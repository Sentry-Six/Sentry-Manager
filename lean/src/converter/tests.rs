//! Parity with the Node converter on real encodes, frozen in
//! tests/fixtures/node-reference/converter-telemetry.tar.xz: Tesla-like
//! originals (keyframe first, lead-in, frame_num gaps, no keyframe), encoded
//! with the converter's arguments, and what the Node code read and wrote
//! (made by testdata/telemetryFixtures.js and verifierFixtures.js over
//! src/main/converter before it was removed). The Rust timeline must read
//! the same, and the Rust writer must produce the same bytes (or refuse with
//! the same code).
//!
//! The verifier needs ffprobe (skipped with a note without it). Set
//! LEAN_CONVERTER_FIXTURES=<dir> to use another unpacked copy.

use super::adapters::{telemetry_bytes, Codec};
use super::lead_in::{hold_frames, source_timing_for};
use super::timeline::extract;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn have(cmd: &str, arg: &str) -> bool {
    Command::new(cmd).arg(arg).output().map(|o| o.status.success()).unwrap_or(false)
}

pub fn fixtures() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Ok(d) = std::env::var("LEAN_CONVERTER_FIXTURES") {
            let d = PathBuf::from(d);
            if d.join("cases.json").exists() {
                return Some(d);
            }
        }
        Some(crate::reference::unpack("converter-telemetry", "fixtures"))
    })
    .as_ref()
}

/// Numbers as f64 and absent keys dropped, so 12 == 12.0 and undefined == missing.
pub fn norm(v: Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64().unwrap()),
        Value::Array(a) => Value::Array(a.into_iter().map(norm).collect()),
        Value::Object(o) => Value::Object(o.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, norm(v))).collect()),
        other => other,
    }
}

fn read_json(p: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

#[test]
fn timeline_and_writers_match_node() {
    let Some(dir) = fixtures() else { return };
    let index = read_json(&dir.join("cases.json"));
    let codecs: Vec<String> = index["codecs"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
    let mut checked = 0;
    for case in index["cases"].as_array().unwrap() {
        let name = case.as_str().unwrap();
        let source = std::fs::read(dir.join(format!("{name}.mp4"))).unwrap();
        let t = extract(&source).unwrap_or_else(|e| panic!("{name}: {e}"));
        let samples: Vec<Value> = t
            .samples
            .iter()
            .map(|s| {
                json!({
                    "ptsUs": s.pts_us, "durationUs": s.duration_us, "hasTelemetry": s.has_telemetry,
                    "fingerprints": s.sei_nals.iter().map(|r| r.fingerprint.clone()).collect::<Vec<_>>(),
                    "nals": s.sei_nals.iter().map(|r| super::tesla_sei::hex(&r.nal)).collect::<Vec<_>>(),
                })
            })
            .collect();
        let timing = source_timing_for(Some(&t.lead_in), Some(&t.undecodable));
        let rust = json!({
            "timescale": t.timescale,
            "lengthSize": t.length_size,
            "samples": samples,
            "events": t.events.len(),
            "leadIn": serde_json::to_value(&t.lead_in).unwrap(),
            "undecodable": serde_json::to_value(&t.undecodable).unwrap(),
            "sourceTiming": timing.map(|(ts, d)| json!({ "timescale": ts, "durationTicks": d })),
            "hold": hold_frames(Some(&t.lead_in)),
        });
        let node = read_json(&dir.join(format!("{name}.json")));
        assert_eq!(norm(rust), norm(node), "{name}: timeline");

        for codec in &codecs {
            let c = if codec == "h265" { Codec::H265 } else { Codec::Av1 };
            let Ok(enc) = std::fs::read(dir.join(format!("{name}.{codec}.enc"))) else { continue };
            let mine = telemetry_bytes(&enc, &t, c);
            let err = dir.join(format!("{name}.{codec}.err"));
            if err.exists() {
                let code = std::fs::read_to_string(&err).unwrap();
                // The frozen no-keyframe HEVC encode has no video track.
                // It remains refused, now explicitly as an empty encoder output.
                let expected = if name == "nokey" && codec == "h265" {
                    assert_eq!(code, "UNSUPPORTED_CONTAINER");
                    let tree = super::mp4w::parse(&enc).unwrap();
                    assert!(tree.find(super::mp4w::ROOT, b"trak").is_empty());
                    "ENCODED_NO_VIDEO_SAMPLES".into()
                } else { code };
                assert_eq!(mine.as_ref().err().map(|e| e.code.clone()), Some(expected), "{name} {codec}: refusal");
            } else {
                let out = std::fs::read(dir.join(format!("{name}.{codec}.out"))).unwrap();
                let mine = mine.unwrap_or_else(|e| panic!("{name} {codec}: {e}"));
                assert!(mine == out, "{name} {codec}: output bytes differ from Node's ({} vs {})", mine.len(), out.len());
                let inspected = match c {
                    Codec::H265 => serde_json::to_value(super::h265::inspect(&mine).unwrap()).unwrap(),
                    Codec::Av1 => serde_json::to_value(super::av1::inspect(&mine)).unwrap(),
                };
                assert_eq!(norm(inspected), norm(read_json(&dir.join(format!("{name}.{codec}.inspect.json")))), "{name} {codec}: inspection");
                checked += 1;
            }
            // the raw encode, without telemetry
            let raw = match c {
                Codec::H265 => match super::h265::inspect(&enc) {
                    Ok(i) => serde_json::to_value(i).unwrap(),
                    Err(e) => json!({ "error": e.code_or("NO_CODE") }),
                },
                Codec::Av1 => serde_json::to_value(super::av1::inspect(&enc)).unwrap(),
            };
            assert_eq!(norm(raw), norm(read_json(&dir.join(format!("{name}.{codec}.raw-inspect.json")))), "{name} {codec}: raw inspection");
        }
    }
    eprintln!("telemetry parity: {checked} outputs byte-identical to Node's");
}

/// (frozen from testdata/verifierFixtures.js) the Node verifier's verdict on good,
/// raw (no telemetry), truncated and tampered candidates, Quick and Full,
/// with and without a size profile. The Rust verifier must decide the same,
/// reason and details included.
#[test]
fn verifier_matches_node() {
    if !have("ffprobe", "-version") {
        eprintln!("skipped: the verifier needs ffprobe");
        return;
    }
    let Some(dir) = fixtures() else { return };
    let vdir = dir.join("verify");
    let runner = super::process::BoundedRunner { timeout_ms: 120_000, max_output_bytes: 4 * 1024 * 1024, ..Default::default() };
    let snaps = std::env::temp_dir().join(format!("lean-verifier-parity-{}", std::process::id()));
    std::fs::create_dir_all(&snaps).unwrap();
    let registry = super::snapshot::Registry::new(snaps.clone());
    let list = read_json(&vdir.join("list.json"));
    let mut n = 0;
    for e in list.as_array().unwrap() {
        let s = |k: &str| e[k].as_str().unwrap().to_string();
        let o = super::verifier::VerifyOptions {
            source: dir.join(s("source")),
            candidate: vdir.join(s("candidate")),
            codec: if s("codec") == "h265" { Codec::H265 } else { Codec::Av1 },
            profile_id: s("profileId"),
            verify_mode: Some(s("mode")),
            keep_off_target: false,
            allow_larger: false,
            trusted_snapshot: false,
            adopt_candidate: false,
            decode_accel: vec![],
            source_duration_us: None,
            source_timeline: None,
            ffprobe_path: "ffprobe".into(),
            ffmpeg_path: "ffmpeg".into(),
            run_ffprobe: &runner,
            run_full_decode: &runner,
            registry: &registry,
            on_decode_accel_fallback: None,
            cancel: None,
        };
        let v = super::verifier::verify_candidate(&o);
        if let Some(a) = &v.publication_artifact {
            assert!(Path::new(&a.path).exists() && a.path.starts_with(&*snaps.to_string_lossy()));
            let _ = std::process::Command::new("chmod").arg("-R").arg("u+w").arg(&snaps).status();
            let _ = std::fs::remove_dir_all(Path::new(&a.path).parent().unwrap());
        }
        let mut mine = v.to_json();
        mine.as_object_mut().unwrap().remove("publicationArtifact");
        let node = read_json(&vdir.join(s("file")));
        assert_eq!(norm(mine), norm(node), "{}", s("file"));
        n += 1;
    }
    let _ = std::fs::remove_dir_all(&snaps);
    eprintln!("verifier parity: {n} verdicts the same as Node's");
}

// ---- zero-length frames (a car's file with two frames at one time)

/// Each video sample's (pts, duration) in its track's time scale, and the scale.
fn sample_times(bytes: &[u8]) -> (u32, Vec<(i128, i64)>) {
    let tree = super::mp4w::parse(bytes).unwrap();
    let (track, _) = super::mp4w::select_video_track(&tree).unwrap();
    let ts = super::mp4w::track_timescale(&tree, track, |c, m| super::error::CError::new(c, m)).unwrap();
    (ts, super::mp4w::build_sample_index(&tree, track).unwrap().iter().map(|s| (s.pts, s.duration)).collect())
}

/// The original encoded the way the converter encodes it (libx265 at a set
/// bitrate, the held lead-in and the pictures left out), with its telemetry
/// written, then verified (Full). The verdict and the converted bytes.
fn convert_and_verify(dir: &Path, name: &str, source: &[u8]) -> (super::verifier::Verdict, Vec<u8>) {
    let src = dir.join(format!("{name}.mp4"));
    std::fs::write(&src, source).unwrap();
    let t = extract(source).unwrap();
    let drop = super::lead_in::filtered_frames(Some(&t.lead_in), Some(&t.undecodable));
    let args = super::planner::build_encode_args(&super::planner::EncodeArgs {
        codec: "h265",
        encoder: "libx265",
        bitrate: Some(250_000.0),
        hold_frames: hold_frames(Some(&t.lead_in)) as i64,
        drop_frames: &drop,
        x265_pools: Some(1),
        ..Default::default()
    })
    .unwrap();
    let enc = dir.join(format!("{name}.enc.mp4"));
    let out = Command::new("ffmpeg").args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(&src).args(&args).args(["-an", "-f", "mp4"]).arg(&enc).output().unwrap();
    assert!(out.status.success(), "{name}: ffmpeg: {}", String::from_utf8_lossy(&out.stderr));
    let candidate = dir.join(format!("{name}.out.mp4"));
    match telemetry_bytes(&std::fs::read(&enc).unwrap(), &t, Codec::H265) {
        Ok(b) => std::fs::write(&candidate, b).unwrap(),
        // (refused clips are verified as they came out of the encode)
        Err(_) => std::fs::copy(&enc, &candidate).map(|_| ()).unwrap(),
    }
    let runner = super::process::BoundedRunner { timeout_ms: 120_000, max_output_bytes: 4 * 1024 * 1024, ..Default::default() };
    let snaps = dir.join(format!("{name}-snapshots"));
    std::fs::create_dir_all(&snaps).unwrap();
    let registry = super::snapshot::Registry::new(snaps.clone());
    let o = super::verifier::VerifyOptions {
        source: src.clone(),
        candidate: candidate.clone(),
        codec: Codec::H265,
        profile_id: "custom".into(),
        verify_mode: Some("full".into()),
        keep_off_target: false,
        allow_larger: false,
        trusted_snapshot: false,
        adopt_candidate: false,
        decode_accel: vec![],
        source_duration_us: None,
        source_timeline: Some(&t),
        ffprobe_path: "ffprobe".into(),
        ffmpeg_path: "ffmpeg".into(),
        run_ffprobe: &runner,
        run_full_decode: &runner,
        registry: &registry,
        on_decode_accel_fallback: None,
        cancel: None,
    };
    let v = super::verifier::verify_candidate(&o);
    let bytes = std::fs::read(&candidate).unwrap();
    let _ = Command::new("chmod").arg("-R").arg("u+w").arg(&snaps).status();
    (v, bytes)
}

/// The original's frames without the zero-length ones before its last (and
/// without a zero-length last one), each at its own time: what a converted
/// copy must hold, frame for frame, besides the frames a decoder skips.
fn kept_times(source: &[u8], skipped: &[usize]) -> (u32, Vec<(i128, i64)>) {
    let (ts, all) = sample_times(source);
    let n = all.len();
    let mut kept: Vec<(i128, i64)> = vec![];
    for (i, s) in all.into_iter().enumerate() {
        if i + 1 == n && s.1 == 0 {
            break;
        }
        if s.1 == 0 {
            continue;
        }
        if skipped.contains(&i) {
            kept.last_mut().unwrap().1 += s.1;
            continue;
        }
        kept.push(s);
    }
    (ts, kept)
}

#[test]
fn zero_length_frames_convert_as_dropped_frames_every_frame_at_its_time() {
    if !have("ffmpeg", "-version") || !have("ffprobe", "-version") {
        eprintln!("skipped: needs ffmpeg and ffprobe");
        return;
    }
    let Some(fx) = fixtures() else { return };
    let dir = super::testutil::tempdir().unwrap();
    let job_clip = std::fs::read(crate::reference::dir().join("job-clip.mp4")).unwrap();
    let leadin = std::fs::read(fx.join("leadin.mp4")).unwrap();
    let gap = std::fs::read(fx.join("gap.mp4")).unwrap();
    // (name, original, its zero-length frames, the frames its decoder skips)
    let cases: Vec<(&str, &[u8], Vec<usize>, Vec<usize>)> = vec![
        // telemetry on every frame, the zero-length one's too
        ("one", &job_clip, vec![10], vec![]),
        ("two-apart", &job_clip, vec![5, 15], vec![]),
        ("two-together", &job_clip, vec![10, 11], vec![]),
        ("second-frame", &job_clip, vec![1], vec![]),
        // frames before the first keyframe (held), and a zero-length last frame
        ("lead-in", &leadin, vec![20], vec![]),
        ("lead-in-first-keyframe", &leadin, vec![5], vec![]),
        // a frame the decoder skips (sample 16), and a zero-length last frame
        ("skipped", &gap, vec![30], vec![16]),
        ("skipped-next-to-it", &gap, vec![17], vec![16]),
        // the frame the decoder skips lasts no time itself (it is left out
        // once, by the decoder), alone and next to one the encode leaves out
        ("skipped-and-zero-length", &gap, vec![16], vec![16]),
        ("skipped-and-zero-length-after-one", &gap, vec![15, 16], vec![16]),
    ];
    for (name, original, zero, skipped) in cases {
        let source = super::testutil::with_zero_length(original, &zero);
        assert_converts_every_frame_at_its_time(dir.path(), name, &source, &zero, &skipped);
    }
}

/// Converts `source` (its zero-length frames before the last `zero`, the
/// frames its decoder skips `skipped`) the converter's way, verifies it
/// (Full), and checks the converted copy frame for frame: every kept frame
/// at its original time, the frame count, each telemetry record in its frame.
fn assert_converts_every_frame_at_its_time(dir: &Path, name: &str, source: &[u8], zero: &[usize], skipped: &[usize]) {
    let t = extract(source).unwrap();
    let left_out: Vec<usize> = zero.iter().copied().filter(|z| !skipped.contains(z)).collect();
    assert_eq!(t.undecodable.zero_length, left_out, "{name}: left out by the encode");
    let mut dropped: Vec<usize> = zero.iter().chain(skipped.iter()).copied().collect();
    dropped.sort_unstable();
    dropped.dedup();
    assert_eq!(t.undecodable.samples, dropped, "{name}: dropped");
    let (v, out) = convert_and_verify(dir, name, source);
    assert!(v.ok, "{name}: {}", v.to_json());
    let expected = kept_times(source, skipped);
    assert_eq!(v.details["outputFrames"], json!(expected.1.len()), "{name}: {}", v.details);
    // (both only with frames left out: a clip with none is verified as any other)
    let left = !zero.is_empty() || !skipped.is_empty();
    assert_eq!(v.details["zeroLengthFrames"], if zero.is_empty() { Value::Null } else { json!(zero.len()) }, "{name}: {}", v.details);
    assert_eq!(v.details["frameTiming"], if left { json!("exact") } else { Value::Null }, "{name}: {}", v.details);
    assert_eq!(sample_times(&out), expected, "{name}: every frame at its original time");
    // the telemetry: every record of the original, each in its frame, a
    // zero-length frame's in the frame before it
    let i = super::h265::inspect(&out).unwrap();
    let records: usize = i.samples.iter().map(|s| s.telemetry_fingerprints.len()).sum();
    assert_eq!(records, t.events.len(), "{name}: telemetry kept");
    let mut want: Vec<Vec<String>> = vec![];
    for (k, s) in t.samples.iter().enumerate() {
        let fp: Vec<String> = s.sei_nals.iter().map(|r| r.fingerprint.clone()).collect();
        if k + 1 == t.samples.len() && s.duration_us == 0 {
            want.last_mut().unwrap().extend(fp);
        } else if dropped.contains(&k) {
            want.last_mut().unwrap().extend(fp);
        } else {
            want.push(fp);
        }
    }
    let got: Vec<Vec<String>> = i.samples.iter().map(|s| s.telemetry_fingerprints.clone()).collect();
    assert_eq!(got, want, "{name}: each record in its frame");
}

#[test]
fn repeated_frame_nums_convert_every_frame_at_its_time() {
    // A car's file whose encoder gave a reference picture the frame_num of
    // the one before it: FFmpeg shows both (frame_num::repeat_is_shown), so
    // nothing more is dropped. Alone, with a zero-length frame (the car's
    // 2026-11-28_14-07-22-right_repeater.mp4 has both, about 0.7 s apart:
    // frames 1377/1378 share a time, 1403/1404 a frame_num), and with a frame the decoder skips.
    if !have("ffmpeg", "-version") || !have("ffprobe", "-version") {
        eprintln!("skipped: needs ffmpeg and ffprobe");
        return;
    }
    let Some(fx) = fixtures() else { return };
    let dir = super::testutil::tempdir().unwrap();
    let job_clip = std::fs::read(crate::reference::dir().join("job-clip.mp4")).unwrap();
    let gap = std::fs::read(fx.join("gap.mp4")).unwrap();
    use super::testutil::{with_repeated_frame_num as repeat, with_zero_length as zero_length};
    // (name, original, its zero-length frames, the frames its decoder skips)
    let cases: Vec<(&str, Vec<u8>, Vec<usize>, Vec<usize>)> = vec![
        // the pictures after it moved down by one, or not (a gap of one after it)
        ("repeat", repeat(&job_clip, &[5], true), vec![], vec![]),
        ("repeat-gap-after", repeat(&job_clip, &[5], false), vec![], vec![]),
        ("repeat-after-keyframe", repeat(&job_clip, &[13], true), vec![], vec![]),
        ("repeat-three", repeat(&job_clip, &[5, 6], true), vec![], vec![]),
        // with a zero-length frame: next to the repeat, the zero-length one the
        // repeat itself, and apart (the car's clip)
        ("repeat-and-zero-length", zero_length(&repeat(&job_clip, &[6], true), &[5]), vec![5], vec![]),
        ("repeat-is-zero-length", zero_length(&repeat(&job_clip, &[6], true), &[6]), vec![6], vec![]),
        ("repeat-and-zero-length-apart", zero_length(&repeat(&job_clip, &[3], true), &[15]), vec![15], vec![]),
        // with the frame the decoder skips (sample 16) and a zero-length last frame
        ("repeat-and-skipped", repeat(&gap, &[20], true), vec![], vec![16]),
        ("repeat-next-to-skipped", repeat(&gap, &[15], false), vec![], vec![16]),
        ("repeat-zero-length-and-skipped", zero_length(&repeat(&gap, &[21], true), &[20]), vec![20], vec![16]),
    ];
    for (name, source, zero, skipped) in cases {
        assert_converts_every_frame_at_its_time(dir.path(), name, &source, &zero, &skipped);
    }
}

#[test]
fn zero_length_frames_that_cannot_be_left_out_are_refused_with_the_reason() {
    if !have("ffmpeg", "-version") || !have("ffprobe", "-version") {
        eprintln!("skipped: needs ffmpeg and ffprobe");
        return;
    }
    let Some(fx) = fixtures() else { return };
    let dir = super::testutil::tempdir().unwrap();
    let job_clip = std::fs::read(crate::reference::dir().join("job-clip.mp4")).unwrap();
    let leadin = std::fs::read(fx.join("leadin.mp4")).unwrap();
    for (name, original, zero, reason) in [
        // no frame before it to take its time
        ("first", &job_clip, vec![0], "zero-length-first"),
        ("first-and-later", &job_clip, vec![0, 10], "zero-length-first"),
        // never decoded (the lead-in is held from the first keyframe)
        ("in-the-lead-in", &leadin, vec![2], "zero-length-lead-in"),
    ] {
        let source = super::testutil::with_zero_length(original, &zero);
        let t = extract(&source).unwrap();
        assert_eq!(t.undecodable.frames, None, "{name}");
        assert_eq!(t.undecodable.reason.as_deref(), Some(reason), "{name}");
        assert!(super::lead_in::filtered_frames(Some(&t.lead_in), Some(&t.undecodable)).is_empty());
        assert_eq!(super::lead_in::source_timing_for(Some(&t.lead_in), Some(&t.undecodable)), None, "{name}: never retimed with a frame lasting no time");
        let (v, _) = convert_and_verify(dir.path(), name, &source);
        assert!(!v.ok, "{name}");
        assert_eq!(v.reason, Some("source-invalid"), "{name}");
        assert_eq!(v.details["zeroLength"]["reason"], reason, "{name}: {}", v.details);
        assert_eq!(v.details["zeroLength"]["sampleIndexes"], json!(zero), "{name}");
    }
}
