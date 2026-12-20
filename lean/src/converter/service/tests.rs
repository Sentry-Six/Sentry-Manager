//! The job service end to end on Tesla-like clips (needs ffmpeg with
//! libx265):
//! - conversions in place (direct and through local staging) and to a
//!   separate folder, compared with how the Node converter ran the same job
//!   (frozen in tests/fixtures/node-reference/converter-jobs.json: the job's
//!   shape, its events, each output's codec and digest, the ffmpeg runs it
//!   asked for; both sides run libx265 on one frame thread through
//!   FFMPEG_ONE_FRAME_THREAD, so the bytes are the same however busy the
//!   machine is);
//! - the crash suites (test/converterCrashReplace, converterCrashSeparate,
//!   fixtures/crashPoints.js): the converter killed with SIGKILL at each
//!   point of a conversion, started again, and the job finishes by itself
//!   with every clip converted and nothing left behind; the original is never
//!   lost.
//!
//! The clip (node-reference/job-clip.mp4: 2 s, 12 fps, 320x240 H.264 with
//! Tesla telemetry) was made by lean/parity/converterJobs.js clip.

use super::super::jobstore::{Manifest, Patch, StoreHooks};
use super::super::runtime::{Converter, RuntimeOptions};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

fn ok(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd).args(args).output().is_ok_and(|o| o.status.success())
}

fn available() -> bool {
    ok("ffmpeg", &["-version"]) && Command::new("ffmpeg").args(["-hide_banner", "-encoders"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("libx265"))
}

struct Fixtures {
    dir: PathBuf,
    clip: PathBuf,
    /// the ffmpeg the converter runs: FFMPEG_ONE_FRAME_THREAD
    ffmpeg: PathBuf,
}

/// ffmpeg with libx265 on one frame thread (added to -x265-params, or given as
/// its own -x265-params before the output when the encode has none), and a
/// pool of 4 threads (the converter's pools=<usable CPUs>, run as pools=4: the
/// pool Node's frozen outputs were encoded with; its size changes the bytes,
/// so they are the same on a machine with other CPUs). It first appends the
/// arguments it was given, as they came, to "$0.args": the count, then each
/// argument, each one NUL-terminated.
const FFMPEG_ONE_FRAME_THREAD: &str = r##"#!/bin/sh
printf '%s\0' "$#" "$@" >> "$0.args"
n=$# i=0 p= codec= params=
for a do
  shift
  i=$((i + 1))
  case $p in
    -c:v) codec=$a ;;
    -x265-params) params=1; a="$(printf '%s' "$a" | sed 's/\(^\|:\)pools=[0-9]*/\1pools=4/'):frame-threads=1" ;;
  esac
  if [ "$i" = "$n" ] && [ "$codec" = libx265 ] && [ -z "$params" ]; then
    set -- "$@" -x265-params frame-threads=1
  fi
  set -- "$@" "$a"
  p=$a
done
exec ffmpeg "$@"
"##;

/// The ffmpeg runs a FFMPEG_ONE_FRAME_THREAD copy recorded, as the converter
/// asked for them, with the base folder and the random ids made alike (as
/// Node's were when they were recorded: converter-jobs.json "ffmpegCalls").
fn ffmpeg_calls(wrapper: &Path, base: &Path) -> Vec<Vec<String>> {
    let recorded = fs::read(format!("{}.args", wrapper.display())).unwrap_or_default();
    let mut parts = recorded.split(|b| *b == 0).map(|p| String::from_utf8_lossy(p).into_owned());
    let bases = [fs::canonicalize(base).unwrap(), base.to_path_buf()].map(|b| b.to_string_lossy().into_owned());
    let id = regex::Regex::new("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap();
    let mut calls = vec![];
    while let Some(n) = parts.next().filter(|n| !n.is_empty()) {
        let n: usize = n.parse().unwrap();
        calls.push(parts.by_ref().take(n).map(|a| id.replace_all(&bases.iter().fold(a, |a, b| a.replace(b.as_str(), "<base>")), "<id>").into_owned()).collect());
    }
    calls
}

/// An encode's run without planner::cpu_decode_args right before its -i (other runs as
/// they are)
fn without_cpu_decode_args(call: &[String]) -> Vec<String> {
    let d = super::super::planner::cpu_decode_args();
    match call.windows(3).position(|w| w[0] == d[0] && w[1] == d[1] && w[2] == "-i") {
        Some(at) if call.iter().any(|a| a == "-progress") => [&call[..at], &call[at + 2..]].concat(),
        _ => call.to_vec(),
    }
}

fn fixtures() -> &'static Fixtures {
    static F: OnceLock<Fixtures> = OnceLock::new();
    F.get_or_init(|| {
        let dir = std::env::var("LEAN_CONVERTER_JOB_FIXTURES").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join(format!("lean-jobs-fixtures-{}", std::process::id())));
        fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");
        if !clip.exists() {
            fs::copy(crate::reference::dir().join("job-clip.mp4"), &clip).unwrap();
        }
        // libx265 encodes a few frames at once (frame threads), and the size it
        // gives a frame can depend on whether the frames before it are done, so
        // on a busy machine a clip now and then comes out with other bytes
        // (frames 0 and 1 the same, every frame from 2 on another size). One
        // frame thread gives the same bytes every time; Node's frozen outputs
        // and ffmpeg runs were recorded through this same script.
        // (written every time, so a folder kept with LEAN_CONVERTER_JOB_FIXTURES runs this script)
        let ffmpeg = dir.join("ffmpeg-one-frame-thread");
        fs::write(&ffmpeg, FFMPEG_ONE_FRAME_THREAD).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();
        Fixtures { dir, clip, ffmpeg }
    })
}

const EVENT: &str = "TeslaCam/SentryClips/2026-10-20_07-44-14";

fn clip_name(i: usize) -> String {
    format!("2026-10-20_07-{:02}-00-front.mp4", 40 + i)
}

fn make_base(tag: &str, clips: usize) -> PathBuf {
    let base = fixtures().dir.join(format!("{tag}-{}", super::super::jobstore::random_uuid().unwrap()));
    let folder = base.join("footage").join(EVENT);
    fs::create_dir_all(&folder).unwrap();
    for i in 0..clips {
        fs::copy(&fixtures().clip, folder.join(clip_name(i))).unwrap();
    }
    for d in ["data", "temp", "out"] {
        fs::create_dir_all(base.join(d)).unwrap();
    }
    base
}

/// The first line of `ffmpeg -version`.
fn ffmpeg_version() -> String {
    let o = Command::new("ffmpeg").arg("-version").output().unwrap();
    String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").split(" Copyright").next().unwrap_or("").to_string()
}

fn sha(p: &Path) -> String {
    super::super::tesla_sei::hex(&Sha256::digest(fs::read(p).unwrap()))
}

fn codec_of(p: &Path) -> String {
    let o = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0"]).arg(p).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn config(base: &Path, mode: &str, network: &str, concurrency: i64) -> Value {
    let root = fs::canonicalize(base.join("footage/TeslaCam")).unwrap();
    let out = fs::canonicalize(base.join("out")).unwrap();
    json!({
        "sourceRoot": root, "destinationRoot": if mode == "replace" { Value::Null } else { json!(out) },
        "codec": "h265", "profileId": "custom", "bitrateKbps": 250, "networkMode": network, "outputMode": mode,
        "includedGroups": ["RecentClips", "SavedClips", "SentryClips"], "groupOrder": ["SavedClips", "SentryClips", "RecentClips"],
        "replacementConfirmed": mode == "replace", "concurrency": concurrency, "verifyMode": "quick"
    })
}

fn open(base: &Path, ffmpeg: &str, ffprobe: &str, hooks: Option<Arc<dyn StoreHooks>>) -> Converter {
    Converter::open(RuntimeOptions {
        tune: Some(Box::new(|o| {
            o.backoff_initial_ms = 50;
            o.backoff_max_ms = 200;
            // (these tests run their clips at once as set, on any machine)
            o.read_host = Arc::new(super::cpu_gate::roomy_host);
        })),
        hooks,
        ..RuntimeOptions::new(fs::canonicalize(base.join("data")).unwrap(), fs::canonicalize(base.join("temp")).unwrap(), ffmpeg, ffprobe)
    })
    .unwrap()
}

/// Everything the converter may leave behind that it should not.
fn leftovers(base: &Path) -> Vec<String> {
    let mut found = vec![];
    for e in fs::read_dir(base.join("footage").join(EVENT)).unwrap() {
        let n = e.unwrap().file_name().to_string_lossy().to_string();
        if n.starts_with("TEMP-") || n.starts_with("BACKUP-") || n.starts_with(".sentry-owned-remove-") || n.starts_with(".sentry-tidy-") || n.ends_with(".partial") {
            found.push(n);
        }
    }
    fn walk(dir: &Path, base: &Path, found: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd {
            let e = e.unwrap();
            let n = e.file_name().to_string_lossy().to_string();
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), base, found);
            } else if n.ends_with(".partial") || n.starts_with(".sentry-owned-remove-") {
                found.push(e.path().strip_prefix(base).unwrap().to_string_lossy().to_string());
            }
        }
    }
    walk(&base.join("out"), base, &mut found);
    for e in fs::read_dir(base.join("temp")).unwrap() {
        let n = e.unwrap().file_name().to_string_lossy().to_string();
        if n == "sentry-six-converter" {
            for i in fs::read_dir(base.join("temp").join(&n)).unwrap() {
                found.push(format!("temp/{n}/{}", i.unwrap().file_name().to_string_lossy()));
            }
        } else if n.starts_with("sentry-six-verification-") {
            found.push(format!("temp/{n}"));
        }
    }
    found
}

fn output_of(base: &Path, mode: &str, name: &str) -> PathBuf {
    if mode == "replace" {
        base.join("footage").join(EVENT).join(name)
    } else {
        base.join("out/SentryClips/2026-10-20_07-44-14").join(name)
    }
}

fn assert_recovered(base: &Path, job: &Value, mode: &str, names: &[String], before: &[String]) {
    assert_eq!(job["state"], "completed", "finished by itself: {}", job.get("recovery").unwrap_or(&Value::Null));
    assert!(job.get("recovery").map_or(true, Value::is_null));
    for item in job["items"].as_array().unwrap() {
        assert_eq!(item["state"], "completed", "{}: {} {}", item["relativePath"], item["state"], item["resultCode"]);
        assert_eq!(item["resultCode"], "converted");
    }
    for (n, name) in names.iter().enumerate() {
        assert_eq!(codec_of(&output_of(base, mode, name)), "hevc", "{name} holds its conversion");
        if mode == "separate" {
            assert_eq!(sha(&base.join("footage").join(EVENT).join(name)), before[n], "{name}: the original is untouched");
        }
    }
    let mut now: Vec<String> = fs::read_dir(base.join("footage").join(EVENT)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    now.sort();
    assert_eq!(now, names, "only the clips are in the folder");
    assert_eq!(leftovers(base), Vec::<String>::new(), "nothing left behind");
}

fn names_and_hashes(base: &Path) -> (Vec<String>, Vec<String>) {
    let folder = base.join("footage").join(EVENT);
    let mut names: Vec<String> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    names.sort();
    let hashes = names.iter().map(|n| sha(&folder.join(n))).collect();
    (names, hashes)
}


/// What two runs of the same job must share.
fn shape(job: &Value) -> Value {
    let items: Vec<Value> = job["items"].as_array().unwrap().iter().map(|i| json!({
        "id": i["id"], "state": i["state"], "kind": i["kind"], "relativePath": i["relativePath"], "resultCode": i["resultCode"],
        "eligibleVideo": i["eligibleVideo"], "attempts": i["attempts"], "encoder": i["encoder"], "group": i["group"], "eventId": i["eventId"],
    })).collect();
    json!({ "state": job["state"], "items": items, "files": job["counters"]["files"], "summaryFiles": job["summary"]["files"], "discoveryComplete": job["discoveryComplete"], "revisionAtLeast": job["revision"].as_i64().unwrap() > 5 })
}

#[test]
fn conversions_as_node_runs_them() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    for (mode, network) in [("replace", "direct"), ("replace", "staging"), ("separate", "direct")] {
        let rust_base = make_base(&format!("rust-{mode}-{network}"), 2);
        let node_base = make_base(&format!("node-{mode}-{network}"), 2);
        let (names, before) = names_and_hashes(&rust_base);
        let ffmpeg = &fixtures().ffmpeg;
        fs::write(format!("{}.args", ffmpeg.display()), "").unwrap();
        let c = open(&rust_base, ffmpeg.to_str().unwrap(), "ffprobe", None);
        let events: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let e2 = events.clone();
        c.service.subscribe(Arc::new(move |e: &super::Event| e2.lock().unwrap().push(e["type"].as_str().unwrap_or("").to_string())));
        c.start().unwrap();
        // (libx265 on both sides: a hardware encoder's output differs from run to run)
        let mut cfg = config(&rust_base, mode, network, 1);
        cfg["lanes"] = json!([{ "device": "cpu", "concurrency": 1 }]);
        let id = c.service.start(&cfg).unwrap();
        let job = c.service.when_idle(&id).unwrap();
        c.shutdown();
        assert_recovered(&rust_base, &job, mode, &names, &before);
        let key = |list: Vec<String>| list.into_iter().filter(|t| t != "snapshot" && t != "progress").collect::<Vec<_>>();
        let theirs = crate::reference::answer("converter-jobs", &[], &json!({ "mode": mode, "network": network }));
        assert_eq!(shape(&job), theirs["shape"], "{mode} {network}");
        // the same events, apart from how many live updates went out
        assert_eq!(json!(key(events.lock().unwrap().clone())), theirs["events"], "{mode} {network}");
        // (libx265 at a set bitrate on one frame thread, the same telemetry
        // writer: byte for byte with the same ffmpeg; another ffmpeg encodes
        // other bytes, and may be asked other things)
        let same_ffmpeg = theirs["ffmpeg"] == json!(ffmpeg_version());
        if !same_ffmpeg {
            eprintln!("note: {} is not the ffmpeg Node's outputs were made with ({}): their digests and ffmpeg runs are not compared", ffmpeg_version(), theirs["ffmpeg"]);
        }
        // the same ffmpeg runs, as each converter asked for them (before the one frame thread)
        let ran = ffmpeg_calls(&fixtures().ffmpeg, &rust_base);
        let encodes = ran.iter().filter(|c| c.windows(2).any(|w| w[0] == "-i" && w[1].starts_with("<base>/")) && c.iter().any(|a| a == "libx265")).count();
        assert_eq!(encodes, names.len(), "{mode} {network}: every clip's encode recorded: {ran:?}");
        if same_ffmpeg {
            // (libx265's pool: one thread per usable CPU, on Node's machine then and on this one now)
            let read = |p: &str| fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default();
            let pools = super::super::planner::default_x265_pools(std::env::consts::OS, super::super::planner::usable_cpus(&read));
            let node_ran = crate::reference::subst(&theirs["ffmpegCalls"], &[("pools=<cpus>".into(), format!("pools={pools}"))]);
            // (Node left the encode's decoder threads to ffmpeg: the same frames and bytes,
            // planner::cpu_decode_args, so the runs are compared without them)
            let ran = ran.iter().map(|c| without_cpu_decode_args(c)).collect::<Vec<_>>();
            assert_eq!(json!(ran), node_ran, "{mode} {network}: ffmpeg as Rust and as Node ran it");
        }
        for (n, name) in names.iter().enumerate() {
            let a = output_of(&rust_base, mode, name);
            let b = &theirs["outputs"][n];
            assert_eq!(b["name"], json!(name));
            assert_eq!(json!(codec_of(&a)), b["codec"]);
            if same_ffmpeg {
                assert_eq!(json!(sha(&a)), b["sha256"], "{mode} {network} {name}: the same output as Node's");
            }
        }
        fs::remove_dir_all(&rust_base).unwrap();
        fs::remove_dir_all(&node_base).unwrap();
    }
}

// ---- a car's file with a zero-length frame -------------------------------------

/// (pts, duration) of each video sample, in the track's time scale, and the scale
fn sample_ticks(p: &Path) -> (u32, Vec<(i128, i64)>) {
    let b = fs::read(p).unwrap();
    let tree = super::super::mp4w::parse(&b).unwrap();
    let (track, _) = super::super::mp4w::select_video_track(&tree).unwrap();
    let ts = super::super::mp4w::track_timescale(&tree, track, |c, m| super::super::error::CError::new(c, m)).unwrap();
    (ts, super::super::mp4w::build_sample_index(&tree, track).unwrap().iter().map(|s| (s.pts, s.duration)).collect())
}

/// The clip's frame 10 lasts no time (frame 11 starts at its time), as in the
/// owner's RecentClips clip: it converts in place and to a separate folder,
/// verified (Full), with one frame fewer and every other frame at its own time.
#[test]
fn a_clip_with_a_zero_length_frame_converts_with_every_frame_at_its_time() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265");
        return;
    }
    let original = super::super::testutil::with_zero_length(&fs::read(&fixtures().clip).unwrap(), &[10]);
    let (ts, all) = {
        let p = fixtures().dir.join("zero-length.mp4");
        fs::write(&p, &original).unwrap();
        sample_ticks(&p)
    };
    assert_eq!(all.len(), 24);
    assert_eq!((all[10].1, all[10].0), (0, all[11].0), "two frames at one time");
    let kept: Vec<(i128, i64)> = all.iter().enumerate().filter(|(i, _)| *i != 10).map(|(_, s)| *s).collect();
    for (mode, network) in [("separate", "direct"), ("replace", "direct"), ("replace", "staging")] {
        let base = make_base(&format!("zero-length-{mode}-{network}"), 1);
        let name = clip_name(0);
        fs::write(base.join("footage").join(EVENT).join(&name), &original).unwrap();
        let (names, before) = names_and_hashes(&base);
        // (its own copy of the recording ffmpeg: the runs it asked for are this test's)
        let ffmpeg = base.join("ffmpeg-one-frame-thread");
        fs::write(&ffmpeg, FFMPEG_ONE_FRAME_THREAD).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();
        let c = open(&base, ffmpeg.to_str().unwrap(), "ffprobe", None);
        c.start().unwrap();
        let mut cfg = config(&base, mode, network, 1);
        cfg["lanes"] = json!([{ "device": "cpu", "concurrency": 1 }]);
        cfg["verifyMode"] = json!("full");
        let id = c.service.start(&cfg).unwrap();
        let job = c.service.when_idle(&id).unwrap();
        c.shutdown();
        assert_recovered(&base, &job, mode, &names, &before);
        let out = output_of(&base, mode, &name);
        assert_eq!(sample_ticks(&out), (ts, kept.clone()), "{mode} {network}: 23 frames, each at its original time");
        let o = Command::new("ffprobe").args(["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"]).arg(&out).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "23", "{mode} {network}: 23 frames decode");
        // the encode left the zero-length frame out itself (no node, no zero-copy)
        let ran = ffmpeg_calls(&ffmpeg, &base);
        assert!(ran.iter().any(|c| c.windows(2).any(|w| w[0] == "-vf" && w[1] == "select=not(eq(n\\,10))")), "{ran:?}");
        fs::remove_dir_all(&base).unwrap();
    }
}

/// The clip's picture 6 repeats picture 5's frame_num, as in the owner's
/// RecentClips clip 2026-11-28_14-07-22-right_repeater.mp4, alone and with
/// picture 5 lasting no time (the two at one time, as in the car's file):
/// FFmpeg shows both pictures, so it converts in place and to a separate
/// folder, verified (Full), every kept frame at its own time, every
/// telemetry record kept (the zero-length frame's in the frame before it).
#[test]
fn a_clip_with_a_repeated_frame_num_converts_with_every_frame_at_its_time() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265");
        return;
    }
    let repeated = super::super::testutil::with_repeated_frame_num(&fs::read(&fixtures().clip).unwrap(), &[6], true);
    for (case, zero) in [("repeat", vec![]), ("repeat-and-zero-length", vec![5usize])] {
        let original = super::super::testutil::with_zero_length(&repeated, &zero);
        let frame_nums = super::super::testutil::frame_nums(&original);
        assert_eq!(frame_nums[5], frame_nums[6], "{case}: a repeated frame_num");
        let timeline = super::super::timeline::extract(&original).unwrap();
        assert_eq!((timeline.undecodable.samples.clone(), timeline.undecodable.zero_length.clone()), (zero.clone(), zero.clone()), "{case}");
        let (ts, all) = {
            let p = fixtures().dir.join(format!("{case}.mp4"));
            fs::write(&p, &original).unwrap();
            sample_ticks(&p)
        };
        assert_eq!(all.len(), 24);
        let kept: Vec<(i128, i64)> = all.iter().enumerate().filter(|(i, _)| !zero.contains(i)).map(|(_, s)| *s).collect();
        for (mode, network) in [("separate", "direct"), ("replace", "direct")] {
            let base = make_base(&format!("{case}-{mode}-{network}"), 1);
            let name = clip_name(0);
            fs::write(base.join("footage").join(EVENT).join(&name), &original).unwrap();
            let (names, before) = names_and_hashes(&base);
            let ffmpeg = base.join("ffmpeg-one-frame-thread");
            fs::write(&ffmpeg, FFMPEG_ONE_FRAME_THREAD).unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();
            let c = open(&base, ffmpeg.to_str().unwrap(), "ffprobe", None);
            c.start().unwrap();
            let mut cfg = config(&base, mode, network, 1);
            cfg["lanes"] = json!([{ "device": "cpu", "concurrency": 1 }]);
            cfg["verifyMode"] = json!("full");
            let id = c.service.start(&cfg).unwrap();
            let job = c.service.when_idle(&id).unwrap();
            c.shutdown();
            assert_recovered(&base, &job, mode, &names, &before);
            let out = output_of(&base, mode, &name);
            assert_eq!(sample_ticks(&out), (ts, kept.clone()), "{case} {mode}: {} frames, each at its original time", kept.len());
            let o = Command::new("ffprobe").args(["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"]).arg(&out).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), kept.len().to_string(), "{case} {mode}: every frame decodes");
            let inspected = super::super::h265::inspect(&fs::read(&out).unwrap()).unwrap();
            let records: usize = inspected.samples.iter().map(|s| s.telemetry_fingerprints.len()).sum();
            assert_eq!(records, timeline.events.len(), "{case} {mode}: every telemetry record kept");
            if !zero.is_empty() {
                let fp = |k: usize| timeline.samples[k].sei_nals.iter().map(|r| r.fingerprint.clone()).collect::<Vec<_>>();
                assert_eq!(inspected.samples[4].telemetry_fingerprints, [fp(4), fp(5)].concat(), "{case} {mode}: the zero-length frame's record in the frame before it");
            }
            let ran = ffmpeg_calls(&ffmpeg, &base);
            let select = ran.iter().any(|c| c.windows(2).any(|w| w[0] == "-vf" && w[1] == "select=not(eq(n\\,5))"));
            assert_eq!(select, !zero.is_empty(), "{case} {mode}: {ran:?}");
            fs::remove_dir_all(&base).unwrap();
        }
    }
}

// ---- the crash suites ----------------------------------------------------------

fn copy_field(item: &Value) -> &'static str {
    if item.get("ownedPaths").and_then(|o| o.get("destinationPartial")).is_some() {
        "destinationPartial"
    } else {
        "replacementCandidate"
    }
}

fn die() -> ! {
    // SAFETY: the whole process group, ffmpeg included (docker kill)
    unsafe {
        libc::kill(0, libc::SIGKILL);
        libc::kill(libc::getpid(), libc::SIGKILL);
    }
    unreachable!()
}

struct Point(String);

fn items(v: &Value) -> Vec<Value> {
    v.get("items").and_then(Value::as_array).cloned().unwrap_or_default()
}

impl StoreHooks for Point {
    fn before_write(&self, patch: &Patch, current: &Manifest) {
        let p = patch.to_value();
        let cur = current.to_value();
        let find = |id: &Value| items(&cur).into_iter().find(|e| e["id"] == *id);
        let hit = match self.0.as_str() {
            "snapshot-unrecorded" => items(&p).iter().any(|i| i["ownedArtifacts"][copy_field(i)]["state"] == "intent" && find(&i["id"]).map_or(true, |c| c["ownedArtifacts"].get(copy_field(i)).is_none())),
            "before-result" => items(&p).iter().any(|i| i["state"] == "completed" && find(&i["id"]).map_or(true, |c| c["state"] != "completed")),
            "cleanup-unrecorded" => items(&p).iter().any(|i| i["state"] == "completed" && find(&i["id"]).is_some_and(|c| c["state"] == "completed" && c["ownedPaths"].as_object().is_some_and(|o| !o.is_empty())) && i["ownedPaths"].as_object().map_or(true, |o| o.is_empty())),
            _ => false,
        };
        if hit {
            die();
        }
    }
    fn after_write(&self, next: &Manifest, previous: Option<&Manifest>) {
        let m = next.to_value();
        let prev = previous.map(|p| p.to_value()).unwrap_or(json!({ "items": [] }));
        let hit = match self.0.as_str() {
            "slot-entered" => m["replacementPhase"] == "candidate-written" || m["state"] == "copying",
            "backup-recorded" => m["replacementPhase"] == "original-backed-up",
            "final-recorded" => m["replacementPhase"] == "candidate-promoted",
            "save-recorded" => items(&m).iter().any(|i| i["ownedArtifacts"][copy_field(i)]["state"] == "intent" && i.get("replacementPhase").is_none()),
            "copy-recorded" => items(&m).iter().any(|i| {
                let s = i["ownedArtifacts"]["replacementCandidate"]["state"].as_str().or(i["ownedArtifacts"]["destinationPartial"]["state"].as_str());
                matches!(s, Some("owned") | Some("cleanup-pending")) && i.get("replacementPhase").is_none() && m["state"] != "copying"
            }),
            "after-result" => items(&m).iter().any(|i| i["state"] == "completed" && !items(&prev).iter().any(|e| e["id"] == i["id"] && e["state"] == "completed")),
            "rolled-back" => m["replacementPhase"] == "backup-restored",
            _ => false,
        };
        if hit {
            die();
        }
    }
}

fn wrapper(base: &Path, name: &str, body: &str) -> String {
    let p = base.join(format!("{name}-crash.sh"));
    fs::write(&p, format!("#!/bin/sh\n{body}\nexec {name} \"$@\"\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p.to_string_lossy().to_string()
}

/// The child: runs a job on LEAN_CRASH_BASE and dies at LEAN_CRASH_POINT.
#[test]
fn crash_child_entry() {
    let (Ok(base), Ok(point)) = (std::env::var("LEAN_CRASH_BASE"), std::env::var("LEAN_CRASH_POINT")) else { return };
    // SAFETY: a process group of its own, so the kill takes its ffmpeg too
    unsafe {
        libc::setpgid(0, 0);
    }
    let base = PathBuf::from(base);
    let mode = std::env::var("LEAN_CRASH_MODE").unwrap_or_else(|_| "replace".into());
    let network = std::env::var("LEAN_CRASH_NET").unwrap_or_else(|_| "direct".into());
    let concurrency: i64 = std::env::var("LEAN_CRASH_CONCURRENCY").ok().and_then(|c| c.parse().ok()).unwrap_or(1);
    let ffmpeg = if point == "encode" {
        wrapper(&base, "ffmpeg", "case \"$*\" in *-progress*) kill -9 -$(ps -o pgid= $PPID | tr -d ' ') 2>/dev/null; kill -9 $PPID; exit 1;; esac")
    } else if point == "lowered" {
        // every encode waits (the converter dies before any is let go)
        wrapper(&base, "ffmpeg", &format!("case \"$*\" in *-progress*) while [ ! -f \"{}/release\" ]; do kill -0 $PPID 2>/dev/null || exit 1; sleep 0.05; done;; esac", base.display()))
    } else {
        "ffmpeg".into()
    };
    let ffprobe = if point == "verify" { wrapper(&base, "ffprobe", "case \"$*\" in *sentry-six-verification-*) kill -9 $PPID; exit 1;; esac") } else { "ffprobe".into() };
    let no_links = std::env::var("LEAN_CRASH_NOLINKS").is_ok_and(|v| v == "1");
    let p2 = point.clone();
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    *super::super::owned::TEST_HOOK.write().unwrap() = Some(Arc::new(move |event: &str, from: &Path, to: &Path| {
        let (f, t) = (name(from), name(to));
        let to_backup = t.starts_with("BACKUP-");
        let final_move = !to_backup && t.ends_with("front.mp4");
        if event == "link-before" && no_links {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no links"));
        }
        match (p2.as_str(), event) {
            ("backup-renamed", "promote-after" | "link-after") if to_backup => die(),
            ("before-final", "promote-before" | "replace-before") if final_move => die(),
            ("after-final", "promote-after" | "replace-after") if final_move => die(),
            ("quarantined", "quarantined") if f.starts_with("BACKUP-") && t.starts_with(".sentry-owned-remove-") => die(),
            ("rolled-back", "promote-before" | "replace-before") if f.starts_with("TEMP-") && t.ends_with("front.mp4") => Err(std::io::Error::from_raw_os_error(libc::EPERM)),
            _ => Ok(()),
        }
    }));
    // the points inside a file copy (crashPoints.js fsOpen)
    let p3 = point.clone();
    *super::super::fs_hook::HOOK.write().unwrap() = Some(Arc::new(move |event: &str, path: &Path| -> Option<usize> {
        let n = name(path);
        let copy = n.starts_with("TEMP-H265-") || n.ends_with(".partial");
        let staged = n.ends_with("-source.mp4");
        match (p3.as_str(), event) {
            ("temp-created", "open-new") if copy => die(),
            ("temp-torn", "write") if copy => Some(0),
            ("temp-torn", "written-part") if copy => die(),
            ("temp-complete", "copied") if copy => die(),
            ("temp-readback", "read-open") if copy => die(),
            ("staging-copy", "write") if staged => Some(0),
            ("staging-copy", "written-part") if staged => die(),
            ("writer", "truncated") if n.ends_with("-encoded.mp4") => die(),
            _ => None,
        }
    }));
    let c = open(&base, &ffmpeg, &ffprobe, Some(Arc::new(Point(point.clone()))));
    c.start().unwrap();
    let id = c.service.start(&config(&base, &mode, &network, concurrency)).unwrap();
    if point == "lowered" {
        // several encoding at once, then fewer at once (one), then the stop
        while c.service.active_encodes().len() < concurrency as usize {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        c.service.set_concurrency(&id, &json!(1)).unwrap();
        die();
    }
    c.service.when_idle(&id).unwrap();
    eprintln!("kill point not reached");
    std::process::exit(3);
}

fn crash(base: &Path, point: &str, mode: &str, network: &str, concurrency: usize, no_links: bool) -> std::process::Output {
    let exe = std::env::current_exe().unwrap();
    Command::new(exe)
        .args(["--exact", "converter::service::tests::crash_child_entry", "--nocapture", "--test-threads=1"])
        .env("LEAN_CRASH_BASE", base)
        .env("LEAN_CRASH_POINT", point)
        .env("LEAN_CRASH_MODE", mode)
        .env("LEAN_CRASH_NET", network)
        .env("LEAN_CRASH_CONCURRENCY", concurrency.to_string())
        .env("LEAN_CRASH_NOLINKS", if no_links { "1" } else { "" })
        .output()
        .unwrap()
}

fn crash_and_recover(point: &str, mode: &str, network: &str, concurrency: usize) {
    crash_and_recover_on(point, mode, network, concurrency, false)
}

fn crash_and_recover_on(point: &str, mode: &str, network: &str, concurrency: usize, no_links: bool) {
    eprintln!("kill point {point} ({mode}, {network}, {concurrency} at once)");
    let base = make_base(&format!("crash-{point}"), concurrency.max(1));
    let (names, before) = names_and_hashes(&base);
    let died = crash(&base, point, mode, network, concurrency, no_links);
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(died.status.signal(), Some(libc::SIGKILL), "the converter died at {point}: {}", String::from_utf8_lossy(&died.stderr).chars().take(600).collect::<String>());
    // nothing of the original was lost at the moment of the crash: it is at
    // its name or kept as its backup
    if mode == "replace" {
        let folder = base.join("footage").join(EVENT);
        for name in &names {
            let at_name = folder.join(name).exists();
            let backup = fs::read_dir(&folder).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("BACKUP-"));
            assert!(at_name || backup, "{point}: {name} is at its name or kept as its backup");
        }
    }
    let job = {
        let c = open(&base, "ffmpeg", "ffprobe", None);
        c.start().unwrap();
        let id = c.store.list().unwrap()[0].id().to_string();
        // (the recovery runs on its own thread; wait for it and the job)
        std::thread::sleep(std::time::Duration::from_millis(200));
        let job = c.service.when_idle(&id).unwrap();
        c.shutdown();
        job
    };
    assert_recovered(&base, &job, mode, &names, &before);
    fs::remove_dir_all(&base).unwrap();
}

/// test/converterCrashReplace, converterCrashSeparate, converterCrashParallel:
/// the points inside a file copy (and the telemetry writer)
#[test]
fn crash_inside_a_file_copy_finishes_by_itself() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    for point in ["writer", "temp-created", "temp-torn", "temp-complete", "temp-readback"] {
        crash_and_recover(point, "replace", "direct", 1);
        crash_and_recover(point, "separate", "direct", 1);
    }
    crash_and_recover("writer", "separate", "staging", 1);
    crash_and_recover("staging-copy", "replace", "staging", 1);
    crash_and_recover("writer", "replace", "staging", 1);
    // several at once through staging, one copy half written or being read back
    crash_and_recover("temp-torn", "replace", "staging", 3);
    crash_and_recover("temp-readback", "separate", "staging", 3);
    // and one at a time, in place
    crash_and_recover("temp-torn", "replace", "direct", 1);
}

/// three clips under way, lowered to one at once, then killed: all three are
/// cleaned up and converted
#[test]
fn crash_after_fewer_at_once_finishes_every_clip() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    crash_and_recover("lowered", "replace", "staging", 3);
}

const REPLACE_POINTS: [&str; 12] = ["encode", "verify", "snapshot-unrecorded", "save-recorded", "copy-recorded", "slot-entered", "backup-recorded", "final-recorded", "before-result", "after-result", "cleanup-unrecorded", "verify"];

#[test]
fn crash_replacing_originals_finishes_by_itself() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    for point in &REPLACE_POINTS[..11] {
        crash_and_recover(point, "replace", "direct", 1);
    }
}

#[test]
fn crash_in_the_moves_of_a_replacement() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    for point in ["backup-renamed", "before-final", "after-final", "quarantined", "rolled-back"] {
        crash_and_recover(point, "replace", "direct", 1);
    }
    // a share without hard links: the original moved aside, the copy moved in
    for point in ["backup-renamed", "before-final", "rolled-back"] {
        crash_and_recover_on(point, "replace", "direct", 1, true);
    }
    crash_and_recover("after-final", "replace", "staging", 1);
    crash_and_recover("before-final", "replace", "direct", 1);
}

#[test]
fn crash_through_local_staging_and_separately() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    for point in ["encode", "copy-recorded", "final-recorded"] {
        crash_and_recover(point, "replace", "staging", 1);
    }
    for point in ["encode", "verify", "save-recorded", "copy-recorded", "slot-entered", "after-result"] {
        crash_and_recover(point, "separate", "direct", 1);
    }
}

#[test]
fn crash_with_several_at_once() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    for point in ["encode", "backup-recorded", "after-result"] {
        crash_and_recover(point, "replace", "direct", 3);
    }
}

/// (These points were restarted by the Node converter while it was still
/// in the repository, each reading the other's interrupted jobs; now the
/// Rust converter restarts them. That both write the same job files is
/// checked by jobstore's parity with the frozen Node store.)
#[test]
fn crash_at_each_point_of_one_clip_finishes_by_itself() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265");
        return;
    }
    for point in ["encode", "copy-recorded", "backup-recorded", "final-recorded", "after-result"] {
        crash_and_recover(point, "replace", "direct", 1);
    }
}

// ---- test/restartResume.test.js and a cancel ------------------------------------

/// The restart comes while the footage share cannot be inspected yet (here a file stands where its
/// folder is, so every path in it answers ENOTDIR, as a share still reconnecting answers EHOSTDOWN or
/// ESTALE): the converter starts all the same, and once the share is back the interrupted
/// replacement is recovered and the job finishes, with no Resume and no restart.
#[test]
fn a_share_unreachable_at_the_restart_does_not_stop_the_converter_and_the_job_resumes_once_it_is_back() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("crash-unreachable", 1);
    let (names, before) = names_and_hashes(&base);
    let died = crash(&base, "backup-renamed", "replace", "direct", 1, false);
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(died.status.signal(), Some(libc::SIGKILL), "the converter died: {}", String::from_utf8_lossy(&died.stderr).chars().take(600).collect::<String>());
    let share = base.join("footage/TeslaCam");
    let away = base.join("footage/TeslaCam.away");
    fs::rename(&share, &away).unwrap();
    fs::write(&share, b"not a folder").unwrap();
    let c = open(&base, "ffmpeg", "ffprobe", None);
    c.start().expect("the converter starts while one job cannot be recovered yet");
    let id = c.store.list().unwrap()[0].id().to_string();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_ne!(c.service.get(&id).unwrap()["state"], "completed");
    fs::remove_file(&share).unwrap();
    fs::rename(&away, &share).unwrap();
    assert!(until(|| c.service.get(&id).unwrap()["state"] == "completed", 120_000), "the job carries on once the share is back: {}", c.service.get(&id).unwrap());
    let job = c.service.when_idle(&id).unwrap();
    c.shutdown();
    assert_recovered(&base, &job, "replace", &names, &before);
    fs::remove_dir_all(&base).unwrap();
}

/// What the background retry recovers is the job as the restart left it: one the user has acted on
/// meanwhile (its job file changed) is theirs, and not recovered behind their back.
#[test]
fn a_job_changed_while_its_share_was_unreachable_is_not_recovered_behind_the_users_back() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("crash-unreachable-changed", 1);
    let died = crash(&base, "backup-renamed", "replace", "direct", 1, false);
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(died.status.signal(), Some(libc::SIGKILL), "the converter died: {}", String::from_utf8_lossy(&died.stderr).chars().take(600).collect::<String>());
    let share = base.join("footage/TeslaCam");
    let away = base.join("footage/TeslaCam.away");
    fs::rename(&share, &away).unwrap();
    fs::write(&share, b"not a folder").unwrap();
    let c = open(&base, "ffmpeg", "ffprobe", None);
    c.start().expect("the converter starts while one job cannot be recovered yet");
    let id = c.store.list().unwrap()[0].id().to_string();
    let before = c.store.load(&id).unwrap().unwrap();
    // (stands for a command of the user's: the job file is written again)
    c.store.transition(&id, Patch::new()).unwrap();
    fs::remove_file(&share).unwrap();
    fs::rename(&away, &share).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(4));
    let after = c.store.load(&id).unwrap().unwrap();
    assert_eq!(after.state(), before.state(), "not recovered by the retry: {}", c.service.get(&id).unwrap());
    assert_eq!(after.revision(), before.revision() + 1);
    c.shutdown();
    fs::remove_dir_all(&base).unwrap();
}

/// A Pause and a Resume while the share is still away, its number at once changed before and after
/// the Resume: the job is recovered once the share is back, and goes on without another Resume.
#[test]
fn a_job_paused_and_resumed_while_its_share_was_unreachable_is_recovered_and_goes_on() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("crash-unreachable-resumed", 1);
    let (names, before) = names_and_hashes(&base);
    crash(&base, "backup-renamed", "replace", "direct", 1, false);
    let share = base.join("footage/TeslaCam");
    let away = base.join("footage/TeslaCam.away");
    fs::rename(&share, &away).unwrap();
    fs::write(&share, b"not a folder").unwrap();
    let c = open(&base, "ffmpeg", "ffprobe", None);
    c.start().unwrap();
    let id = c.store.list().unwrap()[0].id().to_string();
    c.service.pause(&id).unwrap();
    c.service.set_concurrency(&id, &json!(2)).unwrap();
    // (long enough for the try begun at the start to look at the job again)
    std::thread::sleep(std::time::Duration::from_millis(1_000));
    c.service.resume(&id).unwrap();
    c.service.set_concurrency(&id, &json!(3)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1_000));
    assert_ne!(c.service.get(&id).unwrap()["state"], "completed");
    fs::remove_file(&share).unwrap();
    fs::rename(&away, &share).unwrap();
    assert!(until(|| c.service.get(&id).unwrap()["state"] == "completed", 120_000), "it goes on once the share is back: {}", c.service.get(&id).unwrap());
    let job = c.service.when_idle(&id).unwrap();
    c.shutdown();
    assert_recovered(&base, &job, "replace", &names, &before);
    fs::remove_dir_all(&base).unwrap();
}

/// A job asked to pause whose interrupted replacement is still to be finished: one Resume is enough.
#[test]
fn one_resume_finishes_an_interrupted_replacement_that_was_asked_to_pause() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("crash-replacing-paused", 2);
    let (names, before) = names_and_hashes(&base);
    crash(&base, "backup-renamed", "replace", "direct", 1, false);
    let c = open(&base, "ffmpeg", "ffprobe", None);
    let id = c.store.list().unwrap()[0].id().to_string();
    // (as the restart leaves it when finishing the swap fails: paused, not running)
    let tools = c.service.0.o.tools.clone();
    let signal = Arc::new(std::sync::atomic::AtomicBool::new(false));
    c.store.recover(&id, &mut |m| tools.inspect_recovery(m, &signal), true).unwrap();
    assert_eq!(c.service.pause(&id).unwrap()["state"], "paused");
    c.service.resume(&id).unwrap();
    assert!(until(|| c.service.get(&id).unwrap()["state"] == "completed", 120_000), "one Resume is enough: {}", c.service.get(&id).unwrap());
    let job = c.service.when_idle(&id).unwrap();
    c.shutdown();
    assert_recovered(&base, &job, "replace", &names, &before);
    fs::remove_dir_all(&base).unwrap();
}

fn holding_probe(base: &Path) -> String {
    let b = base.to_string_lossy();
    wrapper(base, "ffprobe", &format!("case \"$*\" in *07-42-00-front*) [ -f \"{b}/released\" ] || {{ touch \"{b}/reached\"; while [ ! -f \"{b}/released\" ]; do sleep 0.05; done; }} ;; esac"))
}

fn until(mut f: impl FnMut() -> bool, ms: u64) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

#[test]
fn stopped_between_two_clips_the_job_carries_on_after_the_restart() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("restart", 4);
    let probe = holding_probe(&base);
    let c = open(&base, "ffmpeg", &probe, None);
    c.start().unwrap();
    let id = c.service.start(&config(&base, "replace", "direct", 1)).unwrap();
    assert!(until(|| base.join("reached").exists(), 60_000), "the third clip is reached");
    c.shutdown();
    let stopped = c.service.get(&id).unwrap();
    assert_eq!(stopped["state"], "paused");
    assert!(stopped.get("activeItemId").map_or(true, Value::is_null), "no clip was half done");
    assert_eq!(stopped["recovery"], json!({ "fromState": "waiting", "action": "resume-queue" }));
    fs::write(base.join("released"), b"").unwrap();
    let c = open(&base, "ffmpeg", "ffprobe", None);
    c.start().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let job = c.service.when_idle(&id).unwrap();
    assert_eq!(job["state"], "completed", "no Resume or Cancel needed");
    assert_eq!(job["items"].as_array().unwrap().iter().filter(|i| i["state"] == "completed").count(), 4);
    c.shutdown();
    fs::remove_dir_all(&base).unwrap();
}

/// An ffmpeg that does not end on SIGTERM (stuck on a dropped share) is killed a few seconds after
/// a Cancel: the Cancel, and every other job's commands behind it, do not wait out the stall timeout.
#[test]
fn cancel_does_not_wait_for_an_encoder_that_ignores_the_stop() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("cancel-stuck", 2);
    let b = base.to_string_lossy().to_string();
    let ffmpeg = wrapper(&base, "ffmpeg", &format!("case \"$*\" in *-progress*) trap '' TERM; touch \"{b}/encoding\"; while :; do sleep 0.05; done;; esac"));
    let c = open(&base, &ffmpeg, "ffprobe", None);
    c.start().unwrap();
    let id = c.service.start(&config(&base, "replace", "direct", 1)).unwrap();
    assert!(until(|| base.join("encoding").exists(), 60_000), "an encode started");
    let t = std::time::Instant::now();
    let job = c.service.cancel(&id).unwrap();
    assert!(t.elapsed() < std::time::Duration::from_secs(25), "the cancel took {:?}", t.elapsed());
    assert_eq!(job["state"], "cancelled");
    c.shutdown();
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_paused_job_stays_paused_through_a_restart_and_resume_finishes_it() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("paused", 4);
    let probe = holding_probe(&base);
    let c = open(&base, "ffmpeg", &probe, None);
    c.start().unwrap();
    let id = c.service.start(&config(&base, "replace", "direct", 1)).unwrap();
    assert!(until(|| base.join("reached").exists(), 60_000));
    c.service.pause(&id).unwrap();
    fs::write(base.join("released"), b"").unwrap();
    assert!(until(|| c.service.get(&id).unwrap()["state"] == "paused", 60_000), "paused");
    c.shutdown();
    let c = open(&base, "ffmpeg", "ffprobe", None);
    c.start().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(c.service.get(&id).unwrap()["state"], "paused", "still paused after the restart");
    c.service.resume(&id).unwrap();
    let job = c.service.when_idle(&id).unwrap();
    assert_eq!(job["state"], "completed");
    c.shutdown();
    // a cancel: the clips not done are cancelled, the converted ones kept
    let base2 = make_base("cancel", 4);
    let probe = holding_probe(&base2);
    let c = open(&base2, "ffmpeg", &probe, None);
    c.start().unwrap();
    let id = c.service.start(&config(&base2, "replace", "direct", 1)).unwrap();
    assert!(until(|| base2.join("reached").exists(), 60_000));
    let job = c.service.cancel(&id).unwrap();
    assert_eq!(job["state"], "cancelled");
    let states: Vec<&str> = job["items"].as_array().unwrap().iter().map(|i| i["state"].as_str().unwrap()).collect();
    assert_eq!(states, vec!["completed", "completed", "cancelled", "cancelled"]);
    assert_eq!(leftovers(&base2), Vec::<String>::new());
    c.shutdown();
    fs::remove_dir_all(&base).unwrap();
    fs::remove_dir_all(&base2).unwrap();
}

/// Automatic conversion resumes a job left paused at its first tick, while the start's recovery of
/// that job has not ended: it runs, and does not stand at "waiting" with nothing running it.
#[test]
fn a_paused_job_resumed_before_its_recovery_at_the_start_ended_runs() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("resumed-early", 4);
    let probe = holding_probe(&base);
    let c = open(&base, "ffmpeg", &probe, None);
    c.start().unwrap();
    let id = c.service.start(&config(&base, "replace", "direct", 1)).unwrap();
    assert!(until(|| base.join("reached").exists(), 60_000));
    c.service.pause(&id).unwrap();
    fs::write(base.join("released"), b"").unwrap();
    assert!(until(|| c.service.get(&id).unwrap()["state"] == "paused", 60_000), "paused");
    c.shutdown();
    let c = open(&base, "ffmpeg", "ffprobe", None);
    // (as Converter::start does it, the resume in between)
    c.service.recover(&id, true).unwrap();
    c.service.resume(&id).unwrap();
    c.service.continue_recovery(&id).unwrap();
    assert!(until(|| c.service.get(&id).unwrap()["state"] == "completed", 120_000), "it stands at {}", c.service.get(&id).unwrap()["state"]);
    c.shutdown();
    fs::remove_dir_all(&base).unwrap();
}

// ---- leftover BACKUP- names after a discarded job ------------------------------

/// A Recycle Bin that keeps what it is given in `<base>/bin` (the real one is footage/bin.rs).
struct SinkBin(PathBuf);

impl super::super::leftovers::OriginalsBin for SinkBin {
    fn adopt_original(&self, backup: &Path, original: &Path, dev: u64, ino: u64) -> Result<String, String> {
        use std::os::unix::fs::MetadataExt;
        let st = fs::symlink_metadata(backup).map_err(|e| e.to_string())?;
        assert_eq!((st.dev(), st.ino()), (dev, ino));
        fs::create_dir_all(&self.0).unwrap();
        fs::rename(backup, self.0.join(original.file_name().unwrap())).map_err(|e| e.to_string())?;
        Ok("sink-1".into())
    }
    fn holds(&self, _original: &Path) -> bool {
        false
    }
}

/// Killed at `point` in a replace, the job then discarded (its record set aside, as the
/// owner's Discard does), and a new replace job of the same folder run to the end.
fn discard_then_replace_again(point: &str, no_links: bool, bin: bool) -> (PathBuf, Vec<String>, Vec<String>, Value, String) {
    let base = make_base(&format!("tidy-{point}"), 1);
    let (names, before) = names_and_hashes(&base);
    let died = crash(&base, point, "replace", "direct", 1, no_links);
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(died.status.signal(), Some(libc::SIGKILL), "died at {point}: {}", String::from_utf8_lossy(&died.stderr).chars().take(600).collect::<String>());
    let backup = format!("BACKUP-{}", names[0]);
    assert!(base.join("footage").join(EVENT).join(&backup).exists(), "{point}: the crash left {backup}");
    // Discard, before anything recovers it: the record is set aside
    let jobs = fs::canonicalize(base.join("data")).unwrap().join("converter-jobs");
    let store = super::super::jobstore::JobStore::new(&jobs).unwrap();
    let old = store.list().unwrap()[0].id().to_string();
    assert!(store.discard(&old).unwrap());
    let c = Converter::open(RuntimeOptions {
        tune: Some(Box::new(|o| {
            o.backoff_initial_ms = 50;
            o.backoff_max_ms = 200;
            // (these tests run their clips at once as set, on any machine)
            o.read_host = Arc::new(super::cpu_gate::roomy_host);
        })),
        originals_bin: if bin { Some(Arc::new(SinkBin(base.join("bin")))) } else { None },
        ..RuntimeOptions::new(fs::canonicalize(base.join("data")).unwrap(), fs::canonicalize(base.join("temp")).unwrap(), "ffmpeg", "ffprobe")
    })
    .unwrap();
    c.start().unwrap();
    let id = c.service.start(&config(&base, "replace", "direct", 1)).unwrap();
    let job = c.service.when_idle(&id).unwrap();
    let snap = c.service.get(&id).unwrap();
    c.shutdown();
    // the job file and its journal keep their format
    for f in ["job.json", "job.journal"] {
        let text = fs::read_to_string(jobs.join(&id).join(f)).unwrap_or_default();
        assert!(!text.contains("backupCleanup"), "{f}");
    }
    let mut job = job;
    job["backupCleanup"] = snap["backupCleanup"].clone();
    (base, names, before, job, backup)
}

fn tidy_logged(needle: &str) -> usize {
    super::LOGGED.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|l| l.starts_with("[CONVERTER] BACKUP cleanup: ") && l.contains(needle)).count()
}

#[test]
fn a_discarded_jobs_leftover_backup_is_tidied_by_the_next_replace() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    // killed after the backup link (P1): the second name goes, the clip converts
    let (base, names, before, job, backup) = discard_then_replace_again("backup-renamed", false, false);
    assert_recovered(&base, &job, "replace", &names, &before);
    // (the second name, and the unfinished copy the replace had written beside the clip)
    assert_eq!(job["backupCleanup"], json!({ "removed": 2, "restored": 0, "binned": 0, "kept": 0, "unverified": 0, "keptWhy": [] }));
    assert_eq!(tidy_logged(&format!("removed the second name \"{backup}\" in \"SentryClips/2026-10-20_07-44-14/\"")), 1);
    assert_eq!(tidy_logged(&format!("removed the unfinished copy \"TEMP-H265-{}\" in \"SentryClips/2026-10-20_07-44-14/\" (H.265;", names[0])), 1);
    fs::remove_dir_all(&base).unwrap();

    // no hard links, killed after the original was moved aside (P6): it is put back and converted
    let (base, names, before, job, backup) = discard_then_replace_again("backup-renamed", true, false);
    assert_recovered(&base, &job, "replace", &names, &before);
    assert_eq!(job["backupCleanup"], json!({ "removed": 1, "restored": 1, "binned": 0, "kept": 0, "unverified": 0, "keptWhy": [] }));
    assert_eq!(tidy_logged(&format!("put the original back: \"{backup}\" -> \"{}\"", names[0])), 1);
    fs::remove_dir_all(&base).unwrap();

    // killed after the copy was renamed over the original (P3): the clip is the converted
    // copy, its original goes to the Recycle Bin
    let (base, names, before, job, backup) = discard_then_replace_again("after-final", false, true);
    assert_eq!(job["state"], "completed");
    assert_eq!(job["items"][0]["resultCode"], "already-converted", "{}", job["items"][0]);
    assert_eq!(job["backupCleanup"]["binned"], 1, "{}", job["backupCleanup"]);
    assert_eq!(sha(&base.join("bin").join(&names[0])), before[0], "the original, whole, in the bin");
    assert_eq!(codec_of(&base.join("footage").join(EVENT).join(&names[0])), "hevc");
    assert!(!base.join("footage").join(EVENT).join(&backup).exists());
    assert_eq!(tidy_logged(&format!("moved \"{backup}\" in \"SentryClips/2026-10-20_07-44-14/\" to the Recycle Bin as the original of \"{}\" (item sink-1;", names[0])), 1);
    fs::remove_dir_all(&base).unwrap();

    // the same without a Recycle Bin: kept, and the snapshot says why
    let (base, names, before, job, backup) = discard_then_replace_again("after-final", false, false);
    assert_eq!(job["backupCleanup"]["kept"], 1);
    let why = &job["backupCleanup"]["keptWhy"][0];
    assert_eq!(why["path"], format!("SentryClips/2026-10-20_07-44-14/{backup}"));
    assert!(why["why"].as_str().unwrap().contains("no Recycle Bin"), "{why}");
    assert_eq!(sha(&base.join("footage").join(EVENT).join(&backup)), before[0], "the original is kept");
    let _ = names;
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_backup_a_stopped_job_can_still_recover_is_left_to_it() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    // killed after the backup link, not discarded: a new replace job of that folder is
    // refused while the stopped one is unfinished, and its recovery settles the name itself
    let base = make_base("tidy-owned", 1);
    let (names, before) = names_and_hashes(&base);
    crash(&base, "backup-renamed", "replace", "direct", 1, false);
    let c = open(&base, "ffmpeg", "ffprobe", None);
    let jobs = c.store.list().unwrap();
    let old = jobs[0].id().to_string();
    // its record owns the backup: the tidy keeps it
    let mut o = super::super::leftovers::Owners::default();
    o.add_manifest(&jobs[0], false);
    let folder = fs::canonicalize(base.join("footage").join(EVENT)).unwrap();
    let why = o.why(&[folder.join(&names[0])], &[folder.join(format!("BACKUP-{}", names[0]))]).unwrap();
    assert!(why.starts_with(&format!("job {old} ")), "{why}");
    c.start().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let job = c.service.when_idle(&old).unwrap();
    c.shutdown();
    assert_recovered(&base, &job, "replace", &names, &before);
    fs::remove_dir_all(&base).unwrap();
}

// ---- an encode killed for lack of memory ------------------------------------------

fn open_tuned(base: &Path, ffmpeg: &str, tune: impl FnOnce(&mut super::Options) + 'static) -> Converter {
    Converter::open(RuntimeOptions {
        tune: Some(Box::new(move |o| {
            o.backoff_initial_ms = 50;
            o.backoff_max_ms = 200;
            o.read_host = Arc::new(super::cpu_gate::roomy_host);
            tune(o);
        })),
        ..RuntimeOptions::new(fs::canonicalize(base.join("data")).unwrap(), fs::canonicalize(base.join("temp")).unwrap(), ffmpeg, "ffprobe")
    })
    .unwrap()
}

/// A fake kernel OOM-kill counter: the number in `file` (0 while it is missing).
fn counter(file: PathBuf) -> Arc<dyn Fn() -> Option<u64> + Send + Sync> {
    Arc::new(move || Some(fs::read_to_string(&file).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)))
}

/// An ffmpeg whose encodes (not its checks) first add a line to "encodes", then, while `kills`
/// is above 0, count one down, raise the OOM-kill counter by `raise` and SIGKILL themselves,
/// as Linux's OOM killer ends a process. While a file "slow" is there, an encode first waits 2 s.
fn killing_ffmpeg(base: &Path, kills: usize, raise: usize) -> String {
    let b = base.to_string_lossy();
    fs::write(base.join("kills"), format!("{kills}\n")).unwrap();
    fs::write(base.join("oom_kill"), "0\n").unwrap();
    wrapper(
        base,
        "ffmpeg",
        &format!(
            "case \"$*\" in *-progress*) echo run >> \"{b}/encodes\"; [ -f \"{b}/slow\" ] && sleep 2; k=$(cat \"{b}/kills\"); if [ \"$k\" -gt 0 ]; then echo $((k - 1)) > \"{b}/kills\"; echo $(( $(cat \"{b}/oom_kill\") + {raise} )) > \"{b}/oom_kill\"; kill -9 $$; fi;; esac"
        ),
    )
}

fn encodes(base: &Path) -> usize {
    fs::read_to_string(base.join("encodes")).map(|s| s.lines().count()).unwrap_or(0)
}

/// The owner's report: a clip Linux killed for lack of memory showed as "cancelled" and was
/// never tried again. Now it is encoded again (with the same encoder, not as a new attempt)
/// and converts; a replace keeps its backup rules (nothing is left behind).
#[test]
fn an_encode_killed_for_lack_of_memory_is_encoded_again_and_converts() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("oom-once", 2);
    let (names, before) = names_and_hashes(&base);
    let ffmpeg = killing_ffmpeg(&base, 1, 1);
    let file = base.join("oom_kill");
    let c = open_tuned(&base, &ffmpeg, move |o| o.oom_kills = counter(file));
    c.start().unwrap();
    let id = c.service.start(&config(&base, "replace", "direct", 1)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let job = c.service.when_idle(&id).unwrap();
    assert_recovered(&base, &job, "replace", &names, &before);
    for item in job["items"].as_array().unwrap() {
        assert_eq!(item["attempts"], 1, "an encode killed for lack of memory is not an attempt: {item}");
        assert!(item.get("failure").map_or(true, Value::is_null), "{item}");
    }
    assert_eq!(encodes(&base), 3, "two clips, one encoded again");
    // fewer x265 encodes at once from now on (one ran when it was killed: still one)
    let limits = c.service.cpu_limits();
    assert_eq!(limits["h265"]["reason"], "after-out-of-memory", "{limits}");
    assert_eq!(limits["h265"]["atOnce"], 1, "{limits}");
    c.shutdown();
    fs::remove_dir_all(&base).unwrap();
}

/// Killed for lack of memory every time: after OOM_RETRIES more tries the clip fails with
/// out-of-memory (never cancelled), retryable, its original untouched; Retry failed runs it again.
/// A SIGKILL the counters did not count is encoder-killed, not cancelled either.
#[test]
fn a_clip_that_keeps_running_out_of_memory_fails_with_out_of_memory_not_cancelled() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    for (tag, raise, code) in [("oom-always", 1, "out-of-memory"), ("killed", 0, "encoder-killed")] {
        let base = make_base(tag, 1);
        let (names, before) = names_and_hashes(&base);
        let ffmpeg = killing_ffmpeg(&base, 100, raise);
        let file = base.join("oom_kill");
        let c = open_tuned(&base, &ffmpeg, move |o| o.oom_kills = counter(file));
        c.start().unwrap();
        let id = c.service.start(&config(&base, "replace", "direct", 1)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let job = c.service.when_idle(&id).unwrap();
        let item = &job["items"][0];
        assert_eq!(item["state"], "failed", "{tag}: {item}");
        assert_eq!(item["resultCode"], code, "{tag}: {item}");
        assert_eq!(item["failure"], json!({ "code": code, "retryable": true }), "{tag}");
        assert_eq!(item["attempts"], 1, "{tag}");
        assert_eq!(encodes(&base), 1 + super::cpu_gate::OOM_RETRIES as usize, "{tag}: encoded again {} times", super::cpu_gate::OOM_RETRIES);
        assert_eq!(sha(&base.join("footage").join(EVENT).join(&names[0])), before[0], "{tag}: the original is untouched");
        assert_eq!(leftovers(&base), Vec::<String>::new(), "{tag}: nothing left behind");
        // memory again: Retry failed converts it
        fs::write(base.join("kills"), "0\n").unwrap();
        c.service.retry_failed(&id).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let job = c.service.when_idle(&id).unwrap();
        assert_eq!(job["items"][0]["state"], "completed", "{tag}: {}", job["items"][0]);
        c.shutdown();
        fs::remove_dir_all(&base).unwrap();
    }
}

/// Review (a test that failed 1 run in 23 under load): a Retry failed sent just as the run
/// ended relaunched the job's runtime while the ending run was taking it out of the service's
/// map, so the job ran where no command (Pause, Cancel, whenIdle) reached it. The end of a run
/// now leaves the map with the commands' lock held: the Retry waits for it and runs the job
/// on a runtime the map holds.
#[test]
fn a_retry_failed_as_the_run_ends_runs_where_the_commands_reach_it() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("retry-as-it-ends", 1);
    let ffmpeg = killing_ffmpeg(&base, 100, 1);
    let file = base.join("oom_kill");
    let (at_end, ended) = std::sync::mpsc::channel::<()>();
    let (sent_tx, sent) = std::sync::mpsc::channel::<()>();
    let hook = std::sync::Mutex::new(Some((at_end, sent)));
    let c = open_tuned(&base, &ffmpeg, move |o| {
        o.oom_kills = counter(file);
        // the first run's end, the runtime about to leave the map: the Retry failed is sent
        // now, and the end goes on once it was answered (or after 3 s, if it waits for this)
        o.before_forget = Some(Arc::new(move || {
            if let Some((tx, sent)) = hook.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = sent.recv_timeout(std::time::Duration::from_secs(3));
            }
        }));
    });
    c.start().unwrap();
    let id = c.service.start(&config(&base, "replace", "direct", 1)).unwrap();
    ended.recv_timeout(std::time::Duration::from_secs(120)).expect("the run ended");
    fs::write(base.join("kills"), "0\n").unwrap();
    // (the run again lasts past the checks below)
    fs::write(base.join("slow"), "").unwrap();
    c.service.retry_failed(&id).unwrap();
    let _ = sent_tx.send(());
    // (the ending run's last step is done by now)
    std::thread::sleep(std::time::Duration::from_millis(300));
    let live = c.service.live_jobs();
    assert!(live.iter().any(|j| j["id"] == json!(id)), "the relaunched job is in the service's map: {live:?}");
    let job = c.service.when_idle(&id).unwrap();
    assert_eq!(job["items"][0]["state"], "completed", "{}", job["items"][0]);
    c.shutdown();
    fs::remove_dir_all(&base).unwrap();
}

/// Two cars' automatic jobs stopped by a restart: both carry on at once, the second does not wait
/// for the first to end.
#[test]
fn after_a_restart_every_interrupted_job_carries_on_at_once() {
    if !available() {
        eprintln!("skipped: needs ffmpeg with libx265 and node");
        return;
    }
    let base = make_base("two-cars", 1);
    let event = EVENT.trim_start_matches("TeslaCam/");
    let second = base.join("second/TeslaCam");
    fs::create_dir_all(second.join(event)).unwrap();
    fs::copy(&fixtures().clip, second.join(event).join(clip_name(0))).unwrap();
    fs::create_dir_all(base.join("out2")).unwrap();
    let released = base.join("released");
    let ffmpeg = wrapper(&base, "ffmpeg", &format!("case \"$*\" in *-progress*) while [ ! -f \"{}\" ]; do sleep 0.05; done;; esac", released.to_string_lossy()));
    let auto = |root: &Path, out: &Path, device: &str| {
        let mut c = config(&base, "separate", "direct", 1);
        c["sourceRoot"] = json!(fs::canonicalize(root).unwrap());
        c["destinationRoot"] = json!(fs::canonicalize(out).unwrap());
        c["autoConvert"] = json!(true);
        c["lanes"] = json!([{ "device": device, "concurrency": 1 }]);
        c
    };
    let c = open(&base, &ffmpeg, "ffprobe", None);
    c.start().unwrap();
    let ids = [
        c.service.start(&auto(&base.join("footage/TeslaCam"), &base.join("out"), "pci:0000:08:00.0")).unwrap(),
        c.service.start(&auto(&second, &base.join("out2"), "pci:0000:09:00.0")).unwrap(),
    ];
    let encoding = |c: &Converter| ids.iter().all(|id| c.service.get(id).unwrap()["state"] == "encoding");
    assert!(until(|| encoding(&c), 60_000), "both encode");
    c.shutdown();
    let c = open(&base, &ffmpeg, "ffprobe", None);
    c.start().unwrap();
    assert!(until(|| encoding(&c), 60_000), "both encode again: {:?}", ids.iter().map(|id| c.service.get(id).unwrap()["state"].clone()).collect::<Vec<_>>());
    fs::write(&released, b"").unwrap();
    for id in &ids {
        assert_eq!(c.service.when_idle(id).unwrap()["state"], "completed");
    }
    c.shutdown();
    fs::remove_dir_all(&base).unwrap();
}
