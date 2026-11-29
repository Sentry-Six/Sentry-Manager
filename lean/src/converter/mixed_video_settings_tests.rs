use super::{verify, R};
use crate::converter::{
    auto_convert, contracts, h265, ipc, jobstore, mp4w,
    runtime::{Converter, RuntimeOptions},
    service::tools::kept_code,
    testutil::tempdir, timeline,
};
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command, sync::{Arc, atomic::{AtomicUsize, Ordering}}};

const KEPT: &str = "source-mixed-video-settings";

fn ffmpeg(base: &Path, args: &[&str]) {
    let output = Command::new("ffmpeg").current_dir(base).args(["-nostdin", "-v", "error"]).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn mixed_original(base: &Path) -> Vec<u8> {
    // Two closed-GOP encodes with different SPS/PPS and a distinct telemetry
    // payload in each. Drop the first IDR to reproduce the undecodable lead-in.
    for (name, refs, drop) in [("first", "1", r",noise=drop=eq(n\,0)"), ("second", "3", "")] {
        let filter = format!("filter_units=remove_types=6,h264_metadata=sei_user_data=42424242-4242-4242-4242-424242426942+{name}{drop}");
        ffmpeg(base, &["-f", "lavfi", "-i", "testsrc2=size=160x96:rate=25", "-frames:v", "24", "-c:v", "libx264",
            "-qp", "0", "-g", "12", "-bf", "0", "-threads", "1", "-refs", refs, "-bsf:v", &filter,
            "-video_track_timescale", "10000", "-use_editlist", "0", &format!("{name}.mp4")]);
    }
    // The concat mux result supplies the combined media, sizes and timing. It
    // keeps just the first description, so restore the second entry and chunk.
    fs::write(base.join("parts.txt"), "file first.mp4\nfile second.mp4\n").unwrap();
    ffmpeg(base, &["-f", "concat", "-auto_convert", "0", "-i", "parts.txt", "-c", "copy", "-copyinkf", "-use_editlist", "0", "joined.mp4"]);
    let joined = fs::read(base.join("joined.mp4")).unwrap();
    let second = fs::read(base.join("second.mp4")).unwrap();
    let tree = mp4w::parse(&joined).unwrap();
    let second_tree = mp4w::parse(&second).unwrap();
    let table = |tree: &mp4w::Tree, name| tree.find(mp4w::ROOT, name)[0];
    assert!(tree.node(table(&tree, b"mdat")).end <= tree.node(table(&tree, b"moov")).start);
    let entries = tree.payload(table(&tree, b"stsd")).unwrap();
    let other = second_tree.payload(table(&second_tree, b"stsd")).unwrap();
    assert_eq!((&entries[12..16], &other[12..16]), (&b"avc1"[..], &b"avc1"[..]));
    assert_ne!(&entries[8..], &other[8..]);
    let samples = mp4w::build_sample_index(&tree, mp4w::select_video_track(&tree).unwrap().0).unwrap();
    assert_eq!(samples.len(), 47);
    let words = |v: &[u32]| v.iter().flat_map(|w| w.to_be_bytes()).collect::<Vec<_>>();
    let replacements = [
        (*b"stsd", [words(&[0, 2]), entries[8..].to_vec(), other[8..].to_vec()].concat()),
        (*b"stsc", words(&[0, 2, 1, 23, 1, 2, 24, 2])),
        (*b"stco", words(&[0, 2, samples[0].offset as u32, samples[23].offset as u32])),
    ];
    fn rebuild(tree: &mp4w::Tree, id: usize, replacements: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
        let n = tree.node(id);
        let payload = if let Some((_, bytes)) = replacements.iter().find(|(typ, _)| *typ == n.typ) {
            bytes.clone()
        } else if n.children.is_empty() {
            tree.payload(id).unwrap().to_vec()
        } else {
            n.children.iter().flat_map(|&c| rebuild(tree, c, replacements)).collect()
        };
        mp4w::make_box(&n.typ, &payload).unwrap()
    }
    tree.top().iter().flat_map(|&id| rebuild(&tree, id, &replacements)).collect()
}

fn counts(file: &Path) -> (u32, u32) {
    let output = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0", "-count_packets", "-count_frames",
        "-show_entries", "stream=nb_read_packets,nb_read_frames", "-of", "json"]).arg(file).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let meta: Value = serde_json::from_slice(&output.stdout).unwrap();
    let count = |key: &str| meta["streams"][0][key].as_str().unwrap().parse().unwrap();
    (count("nb_read_packets"), count("nb_read_frames"))
}

#[test]
fn a_plain_transcode_cannot_verify_both_descriptions_and_their_telemetry() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let bytes = mixed_original(base);
    let tree = mp4w::parse(&bytes).unwrap();
    let samples = mp4w::build_sample_index(&tree, mp4w::select_video_track(&tree).unwrap().0).unwrap();
    let mut events = vec![];
    for s in samples {
        assert_eq!(s.description, if s.index < 23 { 1 } else { 2 });
        let at = s.offset as usize;
        for nal in timeline::parse_length_prefixed(&bytes[at..at + s.size as usize], 4).unwrap() {
            if let Some(payload) = timeline::timeline_tesla_payload(nal) {
                events.push((s.description, payload));
            }
        }
    }
    assert_eq!(events, [(1, b"Bfirst\0".to_vec()), (2, b"Bsecond\0".to_vec()), (2, b"Bsecond\0".to_vec())]);
    let source = base.join("mixed.mp4");
    fs::write(&source, &bytes).unwrap();
    assert_eq!(counts(&source), (47, 36));
    ffmpeg(base, &["-i", "mixed.mp4", "-fps_mode", "passthrough", "-c:v", "libx265", "-x265-params", "pools=1:frame-threads=1",
        "-bf", "0", "-tag:v", "hvc1", "-use_editlist", "0", "candidate.mp4"]);
    let candidate = base.join("candidate.mp4");
    assert_eq!(counts(&candidate), (36, 36));
    let inspected = h265::inspect(&fs::read(&candidate).unwrap()).unwrap();
    assert_eq!(inspected.sample_count, 36);
    assert!(inspected.telemetry_fingerprints.is_empty());
    for mode in ["quick", "full"] {
        let verdict = verify(&source, &candidate, mode);
        assert_eq!(verdict.reason, Some(R::SOURCE_INVALID), "{mode}: {}", verdict.to_json());
        assert_eq!(verdict.details["kind"], "h264-container");
    }
}

#[test]
fn only_a_complete_multiple_description_table_qualifies() {
    let dir = tempdir().unwrap();
    let mixed = mixed_original(dir.path());
    let single = fs::read(dir.path().join("second.mp4")).unwrap();
    assert!(timeline::extract(&single).is_ok());
    let start = |bytes: &[u8]| {
        let tree = mp4w::parse(bytes).unwrap();
        tree.node(tree.find(mp4w::ROOT, b"stsd")[0]).content as usize
    };
    for (source, offset, patch, expected) in [
        (&single, 4, 0u32.to_be_bytes(), "UNSUPPORTED_CONTAINER"),
        (&single, 4, 2u32.to_be_bytes(), "UNSUPPORTED_CONTAINER"),
        (&mixed, 4, 1u32.to_be_bytes(), "UNSUPPORTED_CONTAINER"),
        (&mixed, 4, 3u32.to_be_bytes(), "UNSUPPORTED_CONTAINER"),
        (&mixed, 0, [1, 0, 0, 0], "UNSUPPORTED_CONTAINER"),
        // The first ordinary avc1 box contains a 78-byte visual header, then avcC.
        (&single, 8 + 8 + 78 + 4, *b"free", "UNSUPPORTED_CONTAINER"),
        (&single, 12, *b"mp4v", "UNSUPPORTED_CODEC"),
    ] {
        let mut bytes = source.clone();
        let at = start(&bytes) + offset;
        bytes[at..at + 4].copy_from_slice(&patch);
        let err = timeline::extract(&bytes).unwrap_err();
        assert_eq!(err.code, expected, "{err}");
        assert_eq!(kept_code(&err.code), None);
    }
    let mut truncated = mixed.clone();
    let first = start(&truncated) + 8;
    let second = first + mp4w::be32(&truncated, first) as usize;
    truncated[second..second + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(timeline::extract(&truncated).unwrap_err().code, "UNSUPPORTED_CONTAINER");
    // A correctly sized padding box, even one left over from an old avc1
    // entry, is not a second description. A sample entry also needs a data reference.
    for (offset, invalid) in [(second + 4, &b"free"[..]), (second + 8 + 6, &[0, 0][..])] {
        let mut bytes = mixed.clone();
        bytes[offset..offset + invalid.len()].copy_from_slice(invalid);
        assert_eq!(timeline::extract(&bytes).unwrap_err().code, "UNSUPPORTED_CONTAINER");
    }
    let err = timeline::extract(&mixed).unwrap_err();
    assert_eq!(kept_code(&err.code), Some(KEPT), "{err}");
}

#[test]
fn automatic_restart_keeps_four_failed_originals_in_place() { recover("replace"); }

#[test]
fn automatic_restart_copies_four_failed_originals_to_a_separate_folder() { recover("separate"); }

fn recover(mode: &str) {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let original = mixed_original(base);
    let root = base.join("footage");
    let group = "RecentClips/2020-01-01";
    for path in [root.join(group), base.join("temp"), base.join("out")] { fs::create_dir_all(path).unwrap(); }
    let config = json!({"sourceRoot":root, "destinationRoot":(mode=="separate").then(|| base.join("out")), "outputMode":mode,
        "replacementConfirmed":mode=="replace", "codec":"h265", "profileId":"balanced", "includedGroups":["RecentClips"],
        "verifyMode":"quick", "networkMode":"staging", "concurrency":1, "autoConvert":true});
    let mut items = vec![];
    let mut failures = serde_json::Map::new();
    let mut gave_up = serde_json::Map::new();
    for (i, camera) in ["front", "left_pillar", "left_repeater", "right_pillar"].into_iter().enumerate() {
        let relative = format!("{group}/2020-01-01_00-00-00-{camera}.mp4");
        let source = root.join(&relative);
        fs::write(&source, &original).unwrap();
        let mtime = jobstore::mtime_ms(&fs::metadata(&source).unwrap());
        items.push(json!({"id":format!("item-{:06}", i + 1), "state":"failed", "kind":"video", "group":"RecentClips",
            "eventId":null, "relativePath":relative, "sourcePath":source, "sourceBytes":original.len(), "mtimeMs":mtime,
            "camera":camera, "timestampKey":"2020-01-01_00-00-00", "attempts":0, "resultCode":"unsupported-container",
            "failure":{"code":"unsupported-container","retryable":false}}));
        // Include a recording that hit the three-failure limit before the update.
        if i == 3 { gave_up.insert(relative, json!([original.len(), mtime, 8])); }
        else { failures.insert(relative, json!(1)); }
    }
    let spawns = Arc::new(AtomicUsize::new(0));
    let open = || {
        let mut options = RuntimeOptions::new(base.join("data"), base.join("temp"), "ffmpeg", "ffprobe");
        options.auto_timer = false;
        let spawns = spawns.clone();
        options.tune = Some(Box::new(move |o| o.on_spawn = Some(Arc::new(move |_| { spawns.fetch_add(1, Ordering::SeqCst); }))));
        Converter::open(options).unwrap()
    };
    let before = open();
    let counters = contracts::create_empty_counters();
    let old = before.store.create(json!({"config":config, "state":"completed", "discoveryComplete":true,
        "items":items, "counters":counters, "summary":contracts::serialize_summary(&counters)}).as_object().unwrap()).unwrap();
    before.shutdown();
    drop(before);
    let auto = base.join("data/converter-auto");
    fs::create_dir_all(&auto).unwrap();
    fs::write(auto.join("settings.json"), json!({"enabled":true, "configs":[config], "intervalMinutes":60}).to_string()).unwrap();
    let index = auto.join(format!("index-{}.json", auto_convert::setup_key(&config)));
    fs::write(&index, json!({"v":2, "files":{}, "failures":failures, "gaveUp":gave_up}).to_string()).unwrap();

    let after = open();
    after.start().unwrap();
    after.auto.tick();
    let status = after.auto.get_state();
    let id = status["status"]["lastJobId"].as_str().expect("next scheduled job");
    assert_ne!(id, old.id());
    after.service.when_idle(id).unwrap();
    after.auto.tick();
    let job = after.store.load(id).unwrap().unwrap().to_value();
    let saved: Value = serde_json::from_slice(&fs::read(index).unwrap()).unwrap();
    let rows = job["items"].as_array().unwrap();
    assert_eq!(job["state"], "completed");
    assert_eq!(rows.len(), 4);
    for item in rows {
        assert_eq!(item["resultCode"], KEPT, "{item}");
        assert_eq!(item["state"], if mode == "replace" { "skipped" } else { "completed" });
        assert!(item["failure"].is_null());
        assert_eq!(item["attempts"], 0);
        let relative = item["relativePath"].as_str().unwrap();
        assert_eq!(fs::read(root.join(relative)).unwrap(), original);
        if mode == "separate" { assert_eq!(fs::read(base.join("out").join(relative)).unwrap(), original); }
        else { assert!(item["outputPath"].is_null()); }
        assert_eq!(saved["files"][relative], json!([item["sourceBytes"], item["mtimeMs"]]));
        assert!(after.converted_index.has(item).is_none());
    }
    for record in rows.iter().chain([&job]) {
        for key in ["ownedArtifacts", "ownedPaths"] {
            assert!(record[key].as_object().is_none_or(|m| m.is_empty()), "{} still has {key}: {}", record["id"], record[key]);
        }
        assert!(record["publicationArtifact"].is_null());
    }
    assert_eq!(saved["failures"], json!({}));
    assert_eq!(saved["gaveUp"], json!({}));
    assert_eq!(job["counters"]["files"], 0);
    assert_eq!(job["counters"]["savedBytes"], 0);
    assert_eq!(spawns.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read_dir(root.join(group)).unwrap().count(), 4);
    if mode == "separate" { assert_eq!(fs::read_dir(base.join("out").join(group)).unwrap().count(), 4); }
    assert_eq!(fs::read_dir(base.join("temp")).unwrap().count(), 1);
    assert_eq!(fs::read_dir(base.join("temp/sentry-six-converter")).unwrap().count(), 0);
    assert_eq!(after.service.get(old.id()).unwrap()["items"], json!(items));
    let trimmed = ipc::sanitize_snapshot(&json!({"items":vec![&rows[0]; 257]})).unwrap();
    assert_eq!(trimmed["itemKeptCounts"][KEPT], 257);
    assert_eq!(trimmed["itemStateCounts"]["failed"], 0);
    after.shutdown();
    drop(after);

    let again = open();
    again.start().unwrap();
    again.auto.tick();
    assert!(rows.iter().all(|item| again.auto.is_known(&config, item)));
    assert_eq!(again.service.list().unwrap().len(), 2);
    assert_eq!(spawns.load(Ordering::SeqCst), 0);
    again.shutdown();
}
