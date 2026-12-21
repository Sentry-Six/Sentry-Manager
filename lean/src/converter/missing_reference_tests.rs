use super::{
    auto_convert, contracts, ipc, jobstore, mp4w,
    runtime::{Converter, RuntimeOptions},
    testutil::tempdir,
};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const REL: &str = "RecentClips/2020-01-01_00-00-00-back.mp4";
const KEPT: &str = "source-missing-reference-frames";

fn ffmpeg(args: &[&str], output: &Path) {
    let r = Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).arg(output).output().unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
}

// Remove just the second IDR access unit before
// remuxing: frame_num 15 is followed by a reference P with frame_num 1.
fn source(base: &Path, missing_idr: bool, edited: bool) -> PathBuf {
    let path = base.join("footage").join(REL);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    for folder in ["out", "temp"] {
        fs::create_dir_all(base.join(folder)).unwrap();
    }
    let raw = base.join("generated.h264");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=25",
            "-frames:v",
            if edited { "66" } else { "64" },
            "-c:v",
            "libx264",
            "-crf",
            "1",
            "-bf",
            "0",
            "-x264-params",
            "ref=1:scenecut=0:keyint=16",
            "-bsf:v",
            if missing_idr { r"noise=drop=eq(n\,16),filter_units=remove_types=6" } else { "filter_units=remove_types=6" },
            "-f",
            "h264",
        ],
        &raw,
    );
    ffmpeg(&["-r", "25", "-i", raw.to_str().unwrap(), "-c:v", "copy", "-use_editlist", "0"], &path);
    if edited {
        // The fifth GOP starts with an IDR (input picture 64). Its following
        // P picture stays wholly in mdat but starts exactly at the edit end.
        let mut ticks = vec![400; if missing_idr { 65 } else { 66 }];
        *ticks.last_mut().unwrap() = 0;
        super::verifier::source_checks_tests::retime_generated(&path, &ticks);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(super::timeline::extract(&bytes).unwrap().samples.len(), ticks.len());
    }
    let proof = probe_frames(&path);
    let counts = &proof["streams"][0];
    if missing_idr {
        assert_eq!(counts["nb_read_packets"], if edited { "64" } else { "63" });
        assert_eq!(counts["nb_read_frames"], if edited { "50" } else { "49" });
        assert_eq!(proof["frames"][15]["pts_time"], "0.600000");
        assert_eq!(proof["frames"][16]["pts_time"], "1.200000");
    } else {
        assert_eq!(counts["nb_read_packets"], if edited { "65" } else { "64" });
        assert_eq!(counts["nb_read_frames"], if edited { "65" } else { "64" });
    }
    path
}

fn probe_frames(path: &Path) -> Value {
    let result = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_packets",
            "-count_frames",
            "-show_entries",
            "stream=nb_read_packets,nb_read_frames:frame=pts_time",
            "-show_frames",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(result.status.success() && result.stderr.is_empty(), "{}", String::from_utf8_lossy(&result.stderr));
    serde_json::from_slice(&result.stdout).unwrap()
}

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn open(base: &Path) -> Converter {
    let encoder = base.join("encoder");
    // Simulate NVENC with software-generated HEVC. Some cases supply a
    // fixed-count candidate or deliberately drop pictures from the encode.
    script(
        &encoder,
        r#"#!/bin/sh
set -eu
prev=
src=
for arg do
  if [ "$prev" = -i ] && [ -z "$src" ]; then src=$arg; fi
  prev=$arg
done
case "$arg" in
  -encoders) printf '%s\n' ' V..... hevc_nvenc' ' V..... libx265' ;;
  /dev/null) exit 0 ;;
  *.mp4)
    echo encode >> "$0.runs"
    if [ -f "$0.replace-input" ]; then mv "$0.replace-input" "$src"; fi
    if [ -f "$0.mp4" ]; then exec cp "$0.mp4" "$arg"; fi
    filter=null
    if [ -e "$0.drop" ]; then filter='select=not(between(n\,8\,10))'; fi
    exec ffmpeg -nostdin -v error -y -i "$src" -vf "$filter" -fps_mode passthrough -enc_time_base demux -c:v libx265 -x265-params pools=1:log-level=error -bf 0 -tag:v hvc1 -use_editlist 0 "$arg" ;;
  *) exec ffmpeg "$@" ;;
esac
"#,
    );
    let probe = base.join("probe");
    script(
        &probe,
        r#"#!/bin/sh
for last do :; done
for arg do
  if [ "$arg" = -show_frames ]; then
    printf '%s\n' "$last" >> "$0.proofs"
    if [ -e "$0.error" ]; then echo "decoder error in $last" >&2; fi
    if [ -e "$0.short" ]; then
      result=$(ffprobe "$@") || exit $?
      printf '%s\n' "$result" | sed 's/"nb_read_packets": "64"/"nb_read_packets": "63"/'
      exit
    fi
    if [ -e "$0.changed" ]; then touch "$last"; fi
  fi
done
if [ -e "$0.candidate-count" ]; then
  result=$(ffprobe "$@") || exit $?
  printf '%s\n' "$result" | sed -e 's/"nb_frames": "50"/"nb_frames": "49"/' -e 's/"nb_read_packets": "50"/"nb_read_packets": "49"/'
  exit
fi
exec ffprobe "$@"
"#,
    );
    let mut options = RuntimeOptions::new(base.join("data"), base.join("temp"), encoder.to_str().unwrap(), probe.to_str().unwrap());
    options.auto_timer = false;
    Converter::open(options).unwrap()
}

fn config(base: &Path, mode: &str) -> Value {
    json!({"sourceRoot":base.join("footage"), "destinationRoot":(mode=="separate").then(||base.join("out")),
        "outputMode":mode,"replacementConfirmed":mode=="replace","codec":"h265","profileId":"balanced","verifyMode":"quick",
        "includedGroups":["RecentClips"],"keepOffTarget":true,"networkMode":"staging","concurrency":1})
}

fn copies(base: &Path) -> usize {
    fs::read_to_string(base.join("encoder.runs")).unwrap_or_default().lines().count()
}

// These generated clips have moov after mdat. Resizing a table and its
// enclosing boxes leaves every media sample at its original offset.
fn with_table(original: &[u8], name: &[u8; 4], words: &[u32]) -> Vec<u8> {
    let tree = mp4w::parse(original).unwrap();
    let index = tree.find(mp4w::ROOT, name)[0];
    let table = tree.node(index);
    let payload: Vec<_> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
    let previous = (table.end - table.content) as usize;
    let mut bytes = original.to_vec();
    let mut current = index;
    while current != mp4w::ROOT {
        let n = tree.node(current);
        let size = (n.size as usize - previous + payload.len()) as u32;
        bytes[n.start as usize..n.start as usize + 4].copy_from_slice(&size.to_be_bytes());
        current = n.parent.unwrap();
    }
    bytes.splice(table.content as usize..table.end as usize, payload);
    bytes
}

fn with_edit(original: &[u8], words: &[u32]) -> Vec<u8> {
    with_table(original, b"elst", words)
}

fn retiming_fixture(base: &Path, missing_idr: bool) -> PathBuf {
    let src = source(base, missing_idr, false);
    let presented = if missing_idr { 62 } else { 63 };
    let decoded = if missing_idr { 48 } else { 63 };
    let mut ticks: Vec<_> = (0..presented).map(|i| if i % 2 == 0 { 390 } else { 410 }).collect();
    ticks.push(0);
    super::verifier::source_checks_tests::retime_generated(&src, &ticks);
    // Advertise the later IDRs as seek points. The initial IDR still decodes
    // from the beginning, but the first indexed sync selects source retiming.
    let sync: &[u32] = if missing_idr { &[0, 2, 32, 48] } else { &[0, 3, 17, 33, 49] };
    let bytes = with_table(&fs::read(&src).unwrap(), b"stss", sync);
    fs::write(&src, &bytes).unwrap();
    let timeline = super::timeline::extract(&bytes).unwrap();
    let (_, timing) = super::lead_in::source_timing_for(Some(&timeline.lead_in), Some(&timeline.undecodable)).unwrap();
    assert_eq!(timing, ticks[..presented]);
    let counts = timeline.presentation.unwrap();
    assert_eq!((counts.samples, counts.packets), (presented as u64, presented as u64 + 1));
    let proof = probe_frames(&src);
    assert_eq!(proof["streams"][0]["nb_read_packets"], (presented + 1).to_string());
    assert_eq!(proof["streams"][0]["nb_read_frames"], decoded.to_string());
    assert_eq!(proof["frames"].as_array().unwrap().len(), decoded);

    let candidate = base.join("encoder.mp4");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=160x96:rate=25", "-frames:v", "55", "-c:v", "libx265",
        "-x265-params", "pools=1:log-level=error", "-bf", "0", "-tag:v", "hvc1", "-use_editlist", "0"], &candidate);
    let encoded = fs::read(candidate).unwrap();
    assert_eq!(super::adapters::output_timing(&encoded).unwrap().len(), 55);
    let err = super::adapters::telemetry_bytes(&encoded, &timeline, super::adapters::Codec::H265).unwrap_err();
    assert_eq!(err.code, "FRAME_COUNT_MISMATCH");
    src
}

#[test]
fn missing_reference_proof_precedes_gpu_retry_and_skips_matching_output() {
    for (missing, drop_frame, noisy, expected) in [
        (true, false, false, KEPT),
        (true, false, true, "frame-count-mismatch"),
        (false, true, false, "frame-count-mismatch"),
        (false, false, false, "converted"),
    ] {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let src = source(base, missing, false);
        let original = fs::read(&src).unwrap();
        if drop_frame {
            fs::write(base.join("encoder.drop"), []).unwrap();
        }
        if noisy {
            fs::write(base.join("probe.error"), []).unwrap();
        }
        let service = open(base);
        let id = service.service.start(&config(base, "separate")).unwrap();
        service.service.when_idle(&id).unwrap();
        let job = service.store.load(&id).unwrap().unwrap().to_value();
        let item = &job["items"][0];
        assert_eq!(item["encoder"], "hevc_nvenc", "{item}");
        assert_eq!(item["resultCode"], expected, "{item}");
        let proofs = fs::read_to_string(base.join("probe.proofs")).unwrap_or_default();
        assert_eq!(proofs.lines().collect::<Vec<_>>(), if missing || drop_frame { vec![src.to_str().unwrap()] } else { vec![] });
        assert_eq!(copies(base), 1);
        assert_eq!(fs::read(&src).unwrap(), original);
        if expected == "frame-count-mismatch" {
            assert_eq!(item["state"], "failed");
            assert!(service.service.retry_temporary(&id).is_ok(), "genuine GPU losses remain retryable");
            let retried = service.service.when_idle(&id).unwrap();
            assert_eq!(copies(base), 2, "{retried}");
            assert_eq!(retried["items"][0]["resultCode"], "frame-count-mismatch");
            assert!(!base.join("out").join(REL).exists());
        } else {
            assert_eq!(item["state"], "completed");
            assert!(item["failure"].is_null());
            if expected == KEPT {
                assert_eq!(fs::read(base.join("out").join(REL)).unwrap(), original);
                assert_eq!(job["counters"]["savedBytes"], 0);
                assert_eq!(service.service.retry_temporary(&id).unwrap_err().code.as_deref(), Some("NO_FAILED_ITEMS"));
                assert_eq!(copies(base), 1);
            }
        }
        assert_eq!(fs::read_dir(base.join("temp/sentry-six-converter")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(base.join("temp")).unwrap().count(), 1);
        service.shutdown();
    }
}

#[test]
fn edited_missing_reference_keeps_original_even_if_output_lost_additional_frames() {
    for drop_frame in [false, true] {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let src = source(base, true, true);
        let original = fs::read(&src).unwrap();
        if drop_frame { fs::write(base.join("encoder.drop"), []).unwrap(); }
        let service = open(base);
        let id = service.service.start(&config(base, "separate")).unwrap();
        let job = service.service.when_idle(&id).unwrap();
        assert_eq!(job["items"][0]["resultCode"], KEPT, "{job}");
        assert_eq!(job["counters"]["savedBytes"], 0);
        assert_eq!(fs::read(base.join("out").join(REL)).unwrap(), original);
        assert_eq!(fs::read_to_string(base.join("probe.proofs")).unwrap().lines().collect::<Vec<_>>(), [src.to_str().unwrap()]);
        assert_eq!(copies(base), 1);
        service.shutdown();
    }
}

#[test]
fn edited_missing_reference_candidate_container_mismatch_stays_an_output_failure() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let src = source(base, true, true);
    let original = fs::read(&src).unwrap();
    fs::write(base.join("probe.candidate-count"), []).unwrap();
    let service = open(base);
    let id = service.service.start(&config(base, "separate")).unwrap();
    let job = service.service.when_idle(&id).unwrap();
    assert_eq!(job["items"][0]["resultCode"], "frame-count-mismatch");
    assert!(!base.join("probe.proofs").exists());
    assert!(!base.join("out").join(REL).exists());
    assert_eq!(fs::read(src).unwrap(), original);
    assert_eq!(copies(base), 1);
    service.shutdown();
}

#[test]
fn edited_missing_reference_inconclusive_proof_names_the_failed_check() {
    for (marker, reason) in [
        ("probe.short", "read 63 packets, expected 64"),
        ("probe.error", "stderr"),
        ("probe.changed", "source changed"),
    ] {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let src = source(base, true, true);
        let original = fs::read(&src).unwrap();
        fs::write(base.join(marker), []).unwrap();
        let service = open(base);
        let id = service.service.start(&config(base, "separate")).unwrap();
        let job = service.service.when_idle(&id).unwrap();
        let item = &job["items"][0];
        assert_eq!(item["state"], "failed", "{item}");
        assert_eq!(item["resultCode"], "frame-count-mismatch", "{item}");
        assert_eq!(fs::read(&src).unwrap(), original);
        assert!(!base.join("out").join(REL).exists());
        let lines: Vec<_> = super::service::LOGGED.lock().unwrap().iter()
            .filter(|line| line.contains(&id) && line.contains("proof inconclusive")).cloned().collect();
        assert_eq!(lines.len(), 1, "{marker}: {lines:?}");
        assert!(lines[0].contains(REL) && lines[0].contains(reason), "{}", lines[0]);
        assert!(!lines[0].contains(base.to_str().unwrap()), "{}", lines[0]);
        service.shutdown();
    }
}

#[test]
fn edited_missing_reference_unsupported_edits_never_authorize_a_keep() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let src = source(base, true, true);
    let original = fs::read(&src).unwrap();
    let service = open(base);
    let rate = 1 << 16;
    for words in [
        vec![0, 0],
        vec![0, 2, 1280, 0, rate, 1280, 12800, rate],
        vec![0, 1, 2560, u32::MAX, rate],
        vec![0, 1, 2560, 1, rate],
        vec![0, 1, 2560, 0, rate / 2],
        vec![1, 1, 2560, 0, rate],
    ] {
        let bytes = with_edit(&original, &words);
        fs::write(&src, &bytes).unwrap();
        let id = service.service.start(&config(base, "separate")).unwrap();
        let job = service.service.when_idle(&id).unwrap();
        let item = &job["items"][0];
        assert_eq!(item["state"], "failed", "elst {words:?}: {item}");
        assert_eq!(fs::read(&src).unwrap(), bytes);
        assert!(!base.join("out").join(REL).exists());
        if words[0] == 1 {
            // FFmpeg reads the normal presentation despite reserved flags.
            // The proof must decline this shape before trying the decoder.
            assert_eq!(item["resultCode"], "frame-count-mismatch", "{item}");
            let logged = super::service::LOGGED.lock().unwrap().iter()
                .any(|line| line.contains(&id) && line.contains("inconclusive") && line.contains("edit list"));
            assert!(logged);
        }
    }
    assert!(!base.join("probe.proofs").exists());
    service.shutdown();
}

#[test]
fn edited_missing_reference_packet_counts_follow_the_movie_clock_and_sync_samples() {
    let dir = tempdir().unwrap();
    let src = source(dir.path(), true, true);
    let original = fs::read(&src).unwrap();
    let rate = 1 << 16;
    for (words, omit, presented, delivered) in [
        (vec![0, 1, 2600, 0, rate], None, 65, 65),
        (vec![1 << 24, 1, 0, 1919, 0, 0, rate], None, 48, 48),
        // 62 presented samples, but FFmpeg also reads ahead to sync sample 64.
        (vec![0, 1, 2480, 0, rate], None, 62, 64),
        (vec![0, 1, 2480, 0, rate], Some(b"stss"), 62, 62),
        (vec![0, 1, 2480, 0, rate], Some(b"edts"), 65, 65),
    ] {
        let mut bytes = with_edit(&original, &words);
        if let Some(name) = omit {
            let tree = mp4w::parse(&bytes).unwrap();
            let typ = tree.node(tree.find(mp4w::ROOT, name)[0]).start as usize + 4;
            bytes[typ..typ + 4].copy_from_slice(b"free");
        }
        fs::write(&src, &bytes).unwrap();
        let probe = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0", "-count_packets",
            "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0"]).arg(&src).output().unwrap();
        assert!(probe.status.success() && probe.stderr.is_empty());
        assert_eq!(std::str::from_utf8(&probe.stdout).unwrap().trim(), delivered.to_string());
        let counts = super::timeline::extract(&bytes).unwrap().presentation.unwrap();
        assert_eq!((counts.samples, counts.packets), (presented, delivered));
    }
    let empty = with_edit(&original, &[0, 1, 0, 0, rate]);
    assert!(super::timeline::extract(&empty).unwrap().presentation.is_none());
    // An out-of-range v1 duration cannot become valid by rescaling it down.
    let mut bytes = with_edit(&original, &[1 << 24, 1, u32::MAX, u32::MAX, 0, 0, rate]);
    let tree = mp4w::parse(&bytes).unwrap();
    let scale = tree.node(tree.find(mp4w::ROOT, b"mvhd")[0]).content as usize + 12;
    bytes[scale..scale + 4].copy_from_slice(&100_000u32.to_be_bytes());
    assert!(super::timeline::extract(&bytes).unwrap().presentation.is_none());
}

#[test]
fn edited_missing_reference_read_ahead_packets_are_not_missing_pictures() {
    let rate = 1 << 16;
    for (missing_idr, end, result) in [(true, 2480, KEPT), (false, 2560, "frame-count-mismatch")] {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let src = source(base, missing_idr, true);
        let bytes = with_edit(&fs::read(&src).unwrap(), &[0, 1, end, 0, rate]);
        fs::write(&src, &bytes).unwrap();
        let service = open(base);
        let id = service.service.start(&config(base, "separate")).unwrap();
        let job = service.service.when_idle(&id).unwrap();
        assert_eq!(job["items"][0]["resultCode"], result, "{job}");
        if missing_idr {
            assert_eq!(fs::read(base.join("out").join(REL)).unwrap(), bytes);
        } else {
            assert!(!base.join("out").join(REL).exists());
        }
        service.shutdown();
    }
}

#[test]
fn retiming_missing_reference_proves_source_once_and_preserves_retry_on_failure() {
    for (mode, missing_idr, noisy, reason) in [
        ("staging", true, false, None),
        ("direct", true, false, None),
        ("staging", false, false, Some("63 presented samples")),
        ("staging", true, true, Some("stderr")),
    ] {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let src = retiming_fixture(base, missing_idr);
        let original = fs::read(&src).unwrap();
        if noisy { fs::write(base.join("probe.error"), []).unwrap(); }
        let service = open(base);
        let mut cfg = config(base, "separate");
        cfg["networkMode"] = json!(mode);
        let id = service.service.start(&cfg).unwrap();
        let job = service.service.when_idle(&id).unwrap();
        let item = &job["items"][0];
        assert_eq!(item["attempts"], 1);
        assert_eq!(item["encoder"], "hevc_nvenc");
        assert_eq!(copies(base), 1);
        let proof_paths = || fs::read_to_string(base.join("probe.proofs")).unwrap_or_default();
        assert_eq!(proof_paths().lines().collect::<Vec<_>>(), [src.to_str().unwrap()], "{item}");
        let diagnostics: Vec<_> = super::service::LOGGED.lock().unwrap().iter()
            .filter(|line| line.contains(&id) && line.contains("proof inconclusive")).cloned().collect();
        let destination = base.join("out").join(REL);
        if let Some(reason) = reason {
            assert_eq!(item["state"], "failed", "{item}");
            assert_eq!(item["resultCode"], "frame-count-mismatch");
            assert_eq!(diagnostics.len(), 1);
            assert!(diagnostics[0].contains(REL) && diagnostics[0].contains(reason), "{}", diagnostics[0]);
            assert!(!diagnostics[0].contains(base.to_str().unwrap()));
            service.service.retry_temporary(&id).unwrap();
            let retried = service.service.when_idle(&id).unwrap();
            assert_eq!(retried["items"][0]["resultCode"], "frame-count-mismatch");
            assert_eq!(copies(base), 2);
            assert_eq!(proof_paths().lines().collect::<Vec<_>>(), [src.to_str().unwrap(); 2]);
            assert!(!destination.exists());
        } else {
            assert_eq!(item["state"], "completed", "{item}");
            assert_eq!(item["resultCode"], KEPT);
            assert_eq!(job["counters"]["savedBytes"], 0);
            assert!(diagnostics.is_empty());
            assert_eq!(fs::read(destination).unwrap(), original);
        }
        assert_eq!(fs::read(src).unwrap(), original);
        assert_eq!(fs::read_dir(base.join("temp/sentry-six-converter")).unwrap().count(), 0);
        service.shutdown();
    }
}

#[test]
fn retiming_missing_reference_declines_a_changed_direct_input() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let src = retiming_fixture(base, false);
    // The new, fully playable edit presents 61 pictures instead of 63.
    // Both versions have 64 packets, so packet completeness alone cannot
    // bind a decode of the new file to the old presentation.
    let changed = with_edit(&fs::read(&src).unwrap(), &[0, 1, 2439, 0, 1 << 16]);
    let replacement = base.join("encoder.replace-input");
    fs::write(&replacement, &changed).unwrap();
    let probe = probe_frames(&replacement);
    assert_eq!(probe["streams"][0]["nb_read_packets"], "64");
    assert_eq!(probe["streams"][0]["nb_read_frames"], "61");
    let mut cfg = config(base, "separate");
    cfg["networkMode"] = json!("direct");
    let service = open(base);
    let id = service.service.start(&cfg).unwrap();
    let job = service.service.when_idle(&id).unwrap();
    assert_eq!(job["items"][0]["resultCode"], "frame-count-mismatch", "{}", job["items"][0]);
    assert!(super::service::LOGGED.lock().unwrap().iter()
        .any(|line| line.contains(&id) && line.contains("proof inconclusive: source changed")));
    assert!(!base.join("out").join(REL).exists());
    assert_eq!(fs::read(&src).unwrap(), changed);
    assert_eq!(copies(base), 1);
    service.shutdown();
}

#[test]
fn edited_missing_reference_automatic_failure_becomes_kept_and_survives_restart() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    assert_automatic_recovery(base, source(base, true, true), 9);
}

#[test]
fn retiming_missing_reference_automatic_failure_becomes_kept_and_survives_restart() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    assert_automatic_recovery(base, retiming_fixture(base, true), 10);
}

fn assert_automatic_recovery(base: &Path, src: PathBuf, previous_revision: i64) {
    let original = fs::read(&src).unwrap();
    let mtime = jobstore::mtime_ms(&fs::metadata(&src).unwrap());
    let mut cfg = config(base, "replace");
    cfg["autoConvert"] = json!(true);
    let old = open(base);
    let counters = contracts::create_empty_counters();
    let previous = old.store.create(json!({"config":cfg,"state":"completed","discoveryComplete":true,
        "counters":counters,"summary":contracts::serialize_summary(&counters),
        "items":[{"id":"item-000001","state":"failed","kind":"video","group":"RecentClips","relativePath":REL,"sourcePath":src,
            "sourceBytes":original.len(),"mtimeMs":mtime,"eventId":null,"camera":"back","timestampKey":"2020-01-01_00-00-00",
            "attempts":1,"resultCode":"frame-count-mismatch","failure":{"code":"frame-count-mismatch","retryable":false},"encoder":"hevc_nvenc"}]
    }).as_object().unwrap()).unwrap();
    old.shutdown();
    drop(old);
    let auto = base.join("data/converter-auto");
    fs::create_dir_all(&auto).unwrap();
    fs::write(auto.join("settings.json"), json!({"enabled":true,"configs":[cfg],"catchUp":true,"intervalMinutes":60}).to_string()).unwrap();
    let index = auto.join(format!("index-{}.json", auto_convert::setup_key(&cfg)));
    fs::write(&index, json!({"v":2,"files":{},"gaveUp":{REL:[original.len(),mtime,previous_revision]},"failures":{}}).to_string()).unwrap();

    let restarted = open(base);
    restarted.start().unwrap();
    restarted.auto.tick();
    let status = restarted.auto.get_state();
    let id = status["status"]["lastJobId"].as_str().expect("rediscovered previous automatic failure");
    assert_ne!(previous.id(), id);
    restarted.service.when_idle(id).unwrap();
    restarted.auto.tick();
    let job = restarted.store.load(id).unwrap().unwrap().to_value();
    let item = &job["items"][0];
    assert_eq!(item["state"], "skipped", "{item}");
    assert_eq!(item["resultCode"], KEPT);
    assert!(item["failure"].is_null() && item["outputPath"].is_null());
    for v in [item, &job] {
        for k in ["ownedPaths", "ownedArtifacts"] {
            assert!(v[k].as_object().is_none_or(|o| o.is_empty()));
        }
        assert!(v["publicationArtifact"].is_null());
    }
    assert_eq!(fs::read(&src).unwrap(), original);
    assert_eq!(copies(base), 1);
    assert_eq!(fs::read_to_string(base.join("probe.proofs")).unwrap().lines().collect::<Vec<_>>(), [src.to_str().unwrap()]);
    let saved: Value = serde_json::from_slice(&fs::read(index).unwrap()).unwrap();
    assert_eq!(saved["files"][REL], json!([original.len(), item["mtimeMs"]]));
    assert!(saved["gaveUp"][REL].is_null() && saved["failures"][REL].is_null());
    assert!(restarted.converted_index.has(item).is_none());
    let trimmed = ipc::sanitize_snapshot(&json!({"items":vec![item; 257]})).unwrap();
    assert_eq!(trimmed["itemKeptCounts"][KEPT], 257);
    assert_eq!(trimmed["itemStateCounts"]["failed"], 0);
    restarted.shutdown();
    drop(restarted);

    let again = open(base);
    again.start().unwrap();
    assert!(again.auto.is_known(&cfg, item));
    again.auto.tick();
    assert_eq!(again.service.list().unwrap().len(), 2);
    assert_eq!(copies(base), 1);
    again.shutdown();
}
