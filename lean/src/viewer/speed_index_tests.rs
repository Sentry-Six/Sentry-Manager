// test/speedIndex.test.js, the parts that hold in Rust

use super::*;
use serde_json::Map;
use crate::footage::Kind;
use crate::scanner::FileEntry;
use crate::viewer::pace::Pace;
use crate::viewer::telemetry_api::Limiter;
use crate::viewer::testkit::{self, Car, Rec};

fn entry(rel: &str, day: &str, size: u64, mtime: f64) -> (String, FileEntry) {
    let cam = if rel.contains("front") { Some("front".to_string()) } else { Some("back".to_string()) };
    (rel.to_string(), FileEntry { identity: None, rel: rel.into(), size, mtime_ms: mtime, ctime_ms: mtime, birthtime_ms: 0.0, kind: Kind::Clip, typ: crate::footage::Typ::RecentClips, day: day.into(), camera: cam.map(Into::into), event_id: None })
}

fn set_files(car: &Car, list: Vec<(String, FileEntry)>) {
    car.ctx.files.lock().unwrap().insert("v1".into(), Arc::new(list.into_iter().collect()));
}

fn index(car: &Car) -> Arc<SpeedIndex> {
    SpeedIndex::new(car.data.join("speeds"), car.ctx.clone(), Arc::new(Pace::fixed(|| false)), 0, Limiter::new(|| 2))
}

fn run(idx: &Arc<SpeedIndex>) {
    idx.kick();
    idx.settled();
}

fn day_file(car: &Car, day: &str) -> Map<String, Value> {
    serde_json::from_str::<Value>(&std::fs::read_to_string(car.data.join("speeds/v1").join(format!("{day}.json"))).unwrap()).unwrap().as_object().unwrap().clone()
}

fn write_day(car: &Car, day: &str, v: Value) {
    std::fs::create_dir_all(car.data.join("speeds/v1")).unwrap();
    std::fs::write(car.data.join("speeds/v1").join(format!("{day}.json")), v.to_string()).unwrap();
}

#[test]
fn indexes_front_clips_once_and_again_when_they_change() {
    let car = Car::new("si-once");
    let clip = car.root.join("RecentClips/2026-10-11_10-00-11-front.mp4");
    let recs: Vec<Option<Rec>> = (0..16).map(|n| Some(Rec { v: 0.3 + n as f32, ..Rec::default() })).collect();
    testkit::clip(&clip, 4, &recs, 4);
    std::fs::write(car.root.join("RecentClips/2026-10-11_10-00-11-back.mp4"), "not read").unwrap();
    car.scan();
    let idx = index(&car);
    assert!(idx.day("v1", "2026-10-11").is_empty());
    assert_eq!(idx.status()["running"], json!(false));
    idx.kick();
    assert_eq!(idx.status()["running"], json!(true), "running as soon as it is started");
    idx.settled();
    let s = idx.status();
    assert_eq!((s["running"].clone(), s["done"].clone(), s["total"].clone(), s["last"].clone()), (json!(false), json!(1), json!(1), json!(1)));
    assert_eq!(idx.day("v1", "2026-10-11"), vec![("RecentClips/2026-10-11_10-00-11-front.mp4".to_string(), json!([0.3, 4.3, 8.3, 12.3]))]);

    // after a restart: read from disk, nothing read again
    let again = index(&car);
    assert_eq!(again.day("v1", "2026-10-11").len(), 1);
    let before = std::fs::metadata(car.data.join("speeds/v1/2026-10-11.json")).unwrap().modified().unwrap();
    run(&again);
    assert_eq!(std::fs::metadata(car.data.join("speeds/v1/2026-10-11.json")).unwrap().modified().unwrap(), before);
    assert_eq!(again.status()["total"], json!(0));

    // the clip changes: left out until read again; one the quick read cannot read goes to the full read
    std::fs::write(&clip, vec![1u8; 200]).unwrap();
    car.scan();
    assert!(again.day("v1", "2026-10-11").is_empty());
    run(&again);
    assert_eq!(again.day("v1", "2026-10-11"), vec![("RecentClips/2026-10-11_10-00-11-front.mp4".to_string(), Value::Null)]);
    assert!(again.day("v1", "nonsense").is_empty());
}

#[test]
fn a_footage_folder_a_level_up_or_down_keeps_what_was_read() {
    let car = Car::new("si-move");
    let day = "2026-10-11";
    let sum = json!({ "b": null, "t": null, "v": [3, 20], "g": [], "k": 2 });
    write_day(&car, day, json!({
        "RecentClips/2026-10-11_10-00-11-front.mp4": [1000, 5000, [1, 2], sum],
        "SavedClips/2026-10-11_10-05-00/2026-10-11_10-00-11-front.mp4": [1000, 5000, [9], sum],
    }));
    set_files(&car, vec![entry("TeslaCam/RecentClips/2026-10-11_10-00-11-front.mp4", day, 1000, 5000.4)]);
    let idx = index(&car);
    run(&idx);
    assert_eq!(idx.status()["total"], json!(0), "nothing to read again");
    assert_eq!(idx.day("v1", day), vec![("TeslaCam/RecentClips/2026-10-11_10-00-11-front.mp4".to_string(), json!([1, 2]))]);
    let mut keys: Vec<String> = day_file(&car, day).keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["SavedClips/2026-10-11_10-05-00/2026-10-11_10-00-11-front.mp4", "TeslaCam/RecentClips/2026-10-11_10-00-11-front.mp4"]);

    // a clip under its old path that has changed since is read again
    let mut data = day_file(&car, day);
    data.insert("RecentClips/2026-10-11_11-00-00-front.mp4".into(), json!([1000, 5000, [4], sum]));
    write_day(&car, day, Value::Object(data));
    set_files(&car, vec![entry("TeslaCam/RecentClips/2026-10-11_10-00-11-front.mp4", day, 1000, 5000.4), entry("TeslaCam/RecentClips/2026-10-11_11-00-00-front.mp4", day, 2000, 5000.4)]);
    let fresh = index(&car);
    run(&fresh);
    assert_eq!(fresh.status()["total"], json!(1));
}

#[test]
fn a_move_is_not_taken_for_a_clip_still_there() {
    let car = Car::new("si-move2");
    let day = "2026-10-11";
    write_day(&car, day, json!({ "RecentClips/a-front.mp4": [1000, 5000, [1], null] }));
    // (clips there to read: one that is not there is no answer)
    for rel in ["TeslaCam/RecentClips/a-front.mp4", "RecentClips/b-front.mp4"] {
        std::fs::create_dir_all(car.root.join(rel).parent().unwrap()).unwrap();
        std::fs::write(car.root.join(rel), vec![0u8; 1000]).unwrap();
    }
    set_files(&car, vec![entry("RecentClips/a-front.mp4", day, 1000, 5000.0), entry("TeslaCam/RecentClips/a-front.mp4", day, 1000, 5000.0)]);
    let idx = index(&car);
    run(&idx);
    assert_eq!(idx.status()["total"], json!(1), "the other path is a clip of its own: read");
    let mut keys: Vec<String> = idx.day("v1", day).into_iter().map(|x| x.0).collect();
    keys.sort();
    assert_eq!(keys, vec!["RecentClips/a-front.mp4", "TeslaCam/RecentClips/a-front.mp4"]);

    set_files(&car, vec![entry("RecentClips/b-front.mp4", day, 1000, 5000.0)]);
    run(&idx);
    set_files(&car, vec![entry("TeslaCam/RecentClips/b-front.mp4", day, 1000, 5000.0)]);
    run(&idx);
    assert_eq!(idx.status()["total"], json!(0), "found under the old path, not read again");
    assert_eq!(idx.day("v1", day).into_iter().map(|x| x.0).collect::<Vec<_>>(), vec!["TeslaCam/RecentClips/b-front.mp4"]);
}

#[test]
fn a_clip_that_is_there_but_cannot_be_read_is_read_again_once_it_can_be() {
    use std::os::unix::fs::PermissionsExt;
    let car = Car::new("si-shut");
    let day = "2026-10-11";
    let rel = "RecentClips/2026-10-11_10-00-11-front.mp4";
    let shut = car.root.join("RecentClips");
    std::fs::create_dir_all(&shut).unwrap();
    std::fs::write(car.root.join(rel), b"no telemetry here").unwrap();
    let mode = |m: u32| std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if std::fs::read_dir(&shut).is_ok() {
        // (permissions do not stop root)
        mode(0o755);
        return;
    }
    set_files(&car, vec![entry(rel, day, 17, 5000.0)]);
    let idx = index(&car);
    run(&idx);
    mode(0o755);
    assert!(idx.day("v1", day).is_empty(), "not noted as a clip without speeds while it could not be read");
    run(&idx);
    assert!(idx.day("v1", day).is_empty(), "not read again within the hour");
    // (an hour later)
    idx.failed.lock().unwrap().clear();
    run(&idx);
    assert_eq!(idx.day("v1", day).into_iter().map(|x| x.0).collect::<Vec<_>>(), vec![rel.to_string()], "read once it can be");
}

#[test]
fn a_clip_shorter_than_the_scan_saw_or_gone_is_not_noted_and_is_read_once_it_is_there() {
    let car = Car::new("si-short");
    let day = "2026-10-12";
    let short = "RecentClips/2026-10-12_10-00-12-front.mp4";
    let gone = "RecentClips/2026-10-12_10-01-12-front.mp4";
    std::fs::create_dir_all(car.root.join("RecentClips")).unwrap();
    std::fs::write(car.root.join(short), b"no telemetry here").unwrap();
    // (the scan saw 1000 bytes of the one, and the other is not there)
    set_files(&car, vec![entry(short, day, 1000, 5000.0), entry(gone, day, 17, 5000.0)]);
    let idx = index(&car);
    run(&idx);
    assert!(idx.day("v1", day).is_empty(), "neither noted as a clip without speeds");
    assert!(idx.clip(Some("v1"), Some(gone), &car.root.join(gone), 17, 5000.0).is_null());
    assert!(idx.day("v1", day).is_empty(), "nor when the Viewer asks for it");
    std::fs::write(car.root.join(short), vec![0u8; 1000]).unwrap();
    std::fs::write(car.root.join(gone), b"no telemetry here").unwrap();
    idx.failed.lock().unwrap().clear();
    run(&idx);
    let mut got: Vec<String> = idx.day("v1", day).into_iter().map(|x| x.0).collect();
    got.sort();
    assert_eq!(got, vec![short.to_string(), gone.to_string()], "both read once they are there: neither has speeds");
}

#[test]
fn a_clip_shorter_than_the_scan_saw_is_not_noted_even_when_it_reads() {
    let car = Car::new("si-trunc");
    let day = "2026-10-11";
    let rel = "RecentClips/2026-10-11_10-00-11-front.mp4";
    let recs: Vec<Option<Rec>> = (0..24).map(|_| Some(Rec { v: 20.0, lat: None, lon: None, ax: None, ay: None })).collect();
    let path = car.root.join(rel);
    testkit::clip(&path, 12, &recs, 12);
    let size = std::fs::metadata(&path).unwrap().len();
    // (the scan saw it 1000 bytes longer: it was cut since)
    set_files(&car, vec![entry(rel, day, size + 1000, 5000.0)]);
    let idx = index(&car);
    run(&idx);
    assert!(idx.day("v1", day).is_empty(), "what it read is not that clip's");
    set_files(&car, vec![entry(rel, day, size, 5000.0)]);
    run(&idx);
    assert_eq!(idx.day("v1", day)[0].1, json!([20, 20]));
}

#[test]
fn a_clip_that_could_not_be_read_is_forgotten_once_it_is_not_listed_or_the_viewer_read_it() {
    let car = Car::new("si-forget");
    let day = "2026-10-13";
    let rel = "RecentClips/2026-10-13_10-00-13-front.mp4";
    set_files(&car, vec![entry(rel, day, 17, 5000.0)]);
    let idx = index(&car);
    run(&idx);
    assert_eq!(idx.failed.lock().unwrap().len(), 1, "not there: could not be read");
    set_files(&car, vec![]);
    run(&idx);
    assert!(idx.failed.lock().unwrap().is_empty(), "not listed: forgotten");
    set_files(&car, vec![entry(rel, day, 17, 5000.0)]);
    run(&idx);
    assert_eq!(idx.failed.lock().unwrap().len(), 1);
    std::fs::create_dir_all(car.root.join("RecentClips")).unwrap();
    std::fs::write(car.root.join(rel), b"no telemetry here").unwrap();
    idx.clip(Some("v1"), Some(rel), &car.root.join(rel), 17, 5000.0);
    assert!(idx.failed.lock().unwrap().is_empty(), "the Viewer read it");
}

#[test]
fn each_clip_keeps_braking_sideways_top_speed_and_where_it_was() {
    let car = Car::new("si-sum");
    let speeds = [20.0f32, 20.0, 12.0, 11.0];
    let recs: Vec<Option<Rec>> = (0..48)
        .map(|n| {
            let sec = n / 12;
            Some(Rec { v: speeds[sec], lat: Some(37.7749 + sec as f64 * 0.001), lon: Some(-122.4194), ax: Some(-1.0), ay: Some(if sec == 1 { -3.0 } else { 0.5 }) })
        })
        .collect();
    testkit::clip(&car.root.join("RecentClips/2026-10-11_10-00-11-front.mp4"), 12, &recs, 12);
    car.scan();
    let idx = index(&car);
    run(&idx);
    assert_eq!(idx.day("v1", "2026-10-11")[0].1, json!([20, 20, 12, 11]));
    assert_eq!(idx.summaries("v1", "2026-10-11")[0].1, json!({ "b": [1, 8], "t": [1, 3], "v": [0, 20], "g": [[0, 37.7749, -122.4194]], "k": 2 }));

    // an entry from before summaries existed is read again
    let mut data = day_file(&car, "2026-10-11");
    let e = data.get_mut("RecentClips/2026-10-11_10-00-11-front.mp4").unwrap().as_array_mut().unwrap();
    e.truncate(3);
    write_day(&car, "2026-10-11", Value::Object(data));
    let again = index(&car);
    assert!(again.summaries("v1", "2026-10-11").is_empty());
    run(&again);
    assert_eq!(again.summaries("v1", "2026-10-11").len(), 1);

    // and one from an older summary
    let mut data = day_file(&car, "2026-10-11");
    let e = &mut data["RecentClips/2026-10-11_10-00-11-front.mp4"][3];
    e.as_object_mut().unwrap().remove("k");
    e["b"] = Value::Null;
    write_day(&car, "2026-10-11", Value::Object(data));
    let third = index(&car);
    run(&third);
    assert_eq!(third.summaries("v1", "2026-10-11")[0].1["b"], json!([1, 8]));
}

#[test]
fn moments_and_places_near() {
    let car = Car::new("si-moments");
    let clip = |n: u32| format!("RecentClips/2026-10-11_10-0{n}-00-front.mp4");
    set_files(&car, (1..=5).map(|n| entry(&clip(n), "2026-10-11", 100 + n as u64, 1000.0)).collect());
    let sum = |b: Value, t: Value, v: Value, g: Value| json!({ "b": b, "t": t, "v": v, "g": g });
    write_day(&car, "2026-10-11", json!({
        clip(1): [101, 1000, [], sum(json!([12, 3.0]), json!([3, 2]), json!([0, 20]), json!([]))],
        clip(2): [102, 1000, [], sum(json!([30, 7.2]), json!([5, 1]), json!([10, 25]), json!([[0, 37.7749, -122.4194], [5, 37.7760, -122.4194]]))],
        clip(3): [103, 1000, [], sum(json!([2, 4.5]), json!([40, 5.1]), json!([20, 31]), json!([]))],
        clip(4): [104, 1000, [], sum(Value::Null, Value::Null, json!([1, 33]), json!([]))],
        clip(5): [999, 1000, [], sum(json!([1, 9]), Value::Null, json!([1, 40]), json!([]))],
    }));
    let idx = index(&car);
    let got: Vec<(&str, String, Value, f64)> = idx.moments("v1", "2026-10-11").into_iter().map(|m| (m.kind, m.rel[23..31].to_string(), m.second, m.value)).collect();
    let want = vec![("brake", "10-02-00", 30, 7.2), ("swerve", "10-03-00", 40, 5.1), ("brake", "10-03-00", 2, 4.5), ("speed", "10-04-00", 1, 33.0), ("speed", "10-03-00", 20, 31.0), ("speed", "10-02-00", 10, 25.0)];
    assert_eq!(got, want.into_iter().map(|(k, r, s, v)| (k, r.to_string(), json!(s), v)).collect::<Vec<_>>());
    let near = idx.near(&["v1".into()], 37.7759, -122.4194, 150.0, 300);
    assert_eq!(near.iter().map(|h| (h.rel[23..31].to_string(), h.second, h.metres)).collect::<Vec<_>>(), vec![("10-02-00".to_string(), 5.0, 11.0)]);
    assert!(idx.near(&["v1".into()], 40.0, -100.0, 150.0, 300).is_empty());
}

#[test]
fn copies_of_a_minute_are_one() {
    // the copy with more read, then the one in RecentClips; a second apart in one folder is two clips
    let keep = |list: &[(&str, usize)]| {
        let mut k: Vec<usize> = one_a_minute(list).into_iter().collect();
        k.sort();
        k
    };
    let saved = "SavedClips/2026-10-11_10-05-00/2026-10-11_10-00-00-front.mp4";
    let sentry = "SentryClips/2026-10-11_10-06-00/2026-10-11_10-00-01-front.mp4";
    let recent = "RecentClips/2026-10-11_10-00-00-front.mp4";
    assert_eq!(keep(&[(saved, 60), (recent, 60), (sentry, 60)]), vec![1]);
    assert_eq!(keep(&[(recent, 0), (saved, 60)]), vec![1]);
    assert_eq!(keep(&[(recent, 60), ("RecentClips/2026-10-11_10-00-01-front.mp4", 60), ("a-front.mp4", 1), ("b-front.mp4", 1)]), vec![0, 1, 2, 3]);
}

#[test]
fn the_place_search_lists_a_minute_once_and_no_deleted_clip_and_looks_back_for_each_car() {
    let car = Car::new("si-near");
    let sum = json!({ "b": null, "t": null, "v": [0, 10], "g": [[0, 37.7749, -122.4194]], "k": 2 });
    let e = |n: u64| json!([n, 1000, [10], sum]);
    let near = |idx: &SpeedIndex, vids: &[&str]| idx.near(&vids.iter().map(|v| v.to_string()).collect::<Vec<_>>(), 37.7749, -122.4194, 150.0, 5);
    let rels = |hits: &[Hit]| hits.iter().map(|h| h.rel.clone()).collect::<Vec<_>>();

    // a minute in Recent and in an event is one hit, the event's once the Recent copy is deleted
    let recent = "RecentClips/2026-10-11_10-00-00-front.mp4";
    let saved = "SavedClips/2026-10-11_10-05-00/2026-10-11_10-00-00-front.mp4";
    write_day(&car, "2026-10-11", json!({ saved: e(1), recent: e(1) }));
    set_files(&car, vec![entry(saved, "2026-10-11", 1, 1000.0), entry(recent, "2026-10-11", 1, 1000.0)]);
    let idx = index(&car);
    assert_eq!(rels(&near(&idx, &["v1"])), vec![recent.to_string()]);
    set_files(&car, vec![entry(saved, "2026-10-11", 1, 1000.0)]);
    assert_eq!(rels(&near(&idx, &["v1"])), vec![saved.to_string()]);

    // newer clips that are deleted take no place in the limit
    let gone: Map<String, Value> = (0..20).map(|n| (format!("RecentClips/2026-10-12_10-{n:02}-00-front.mp4"), e(1))).collect();
    write_day(&car, "2026-10-12", Value::Object(gone));
    assert_eq!(rels(&near(&index(&car), &["v1"])), vec![saved.to_string()]);

    // another car with many older hits does not end the search of this one
    let dir = car.data.join("speeds/v2");
    std::fs::create_dir_all(&dir).unwrap();
    let many: Map<String, Value> = (0..20).map(|n| (format!("RecentClips/2026-01-01_10-{n:02}-00-front.mp4"), e(1))).collect();
    std::fs::write(dir.join("2026-01-01.json"), Value::Object(many).to_string()).unwrap();
    let mut files = Vec::new();
    for d in 1..=5 {
        let day = format!("2026-11-0{d}");
        let rel = format!("RecentClips/{day}_10-00-00-front.mp4");
        write_day(&car, &day, json!({ rel.as_str(): e(1) }));
        files.push(entry(&rel, &day, 1, 1000.0));
    }
    set_files(&car, files);
    let idx = index(&car);
    let want: Vec<String> = (1..=5).rev().map(|d| format!("RecentClips/2026-11-0{d}_10-00-00-front.mp4")).collect();
    assert_eq!(rels(&near(&idx, &["v2", "v1"])), want);
    assert_eq!(rels(&near(&idx, &["v1", "v2"])), want);
}

#[test]
fn the_place_search_cache_is_filled_ahead() {
    let car = Car::new("si-warm");
    for day in ["2026-11-01", "2026-11-02"] {
        let dir = car.data.join("speeds/car");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{day}.json")), json!({ format!("TeslaCam/RecentClips/{day}_10-00-00-front.mp4"): [1, 1, [10], { "b": null, "t": null, "v": [0, 10], "g": [[0, 37.788, -122.4193], [5, 37.8, -122.5]] }] }).to_string()).unwrap();
    }
    let idx = index(&car);
    idx.warm(&["car".into()], 0);
    assert_eq!(idx.inner.lock().unwrap().geo.len(), 2, "both days in the cache");
    let hits = idx.near(&["car".into()], 37.788, -122.4193, 100.0, 300);
    assert_eq!(hits.iter().map(|h| (h.day.clone(), h.second, h.metres)).collect::<Vec<_>>(), vec![("2026-11-02".to_string(), 0.0, 0.0), ("2026-11-01".to_string(), 0.0, 0.0)]);
}

#[test]
fn an_older_summary_without_a_slowing_second_is_upgraded_in_place() {
    let car = Car::new("si-upgrade");
    let rel = |n: u32| format!("RecentClips/2026-10-11_10-0{n}-00-front.mp4");
    set_files(&car, (1..=2).map(|n| entry(&rel(n), "2026-10-11", 100 + n as u64, 1000.0)).collect());
    let parked = json!({ "b": null, "t": [3, 0.2], "v": [0, 0], "g": [] });
    write_day(&car, "2026-10-11", json!({
        rel(1): [101, 1000, [0, 0, 0, 0.1, 0.2], parked],
        rel(2): [102, 1000, [20, 18, 16], { "b": [0, 2], "t": null, "v": [0, 20], "g": [] }],
    }));
    let idx = index(&car);
    run(&idx);
    assert_eq!(idx.status()["total"], json!(1), "only the one that slows is read again");
    let saved = day_file(&car, "2026-10-11");
    assert_eq!(saved[&rel(1)], json!([101, 1000, [0, 0, 0, 0.1, 0.2], { "b": null, "t": [3, 0.2], "v": [0, 0], "g": [], "k": 2 }]));
}

#[test]
fn several_clips_at_once_each_from_another_day_all_kept_and_both_modes_read_the_same() {
    let car = Car::new("si-many");
    for d in 1..=4 {
        let recs: Vec<Option<Rec>> = (0..8).map(|n| Some(Rec { v: d as f32 + n as f32, lat: Some(30.0), lon: Some(-97.0), ..Rec::default() })).collect();
        testkit::clip(&car.root.join(format!("RecentClips/2026-10-0{d}_10-00-00-front.mp4")), 4, &recs, 4);
    }
    car.scan();
    let pace = Arc::new(Pace::new(|| 4, || false, crate::scanner::now_ms, crate::viewer::pace::SleepLag::start()));
    let idx = SpeedIndex::new(car.data.join("speeds"), car.ctx.clone(), pace, 0, Limiter::new(|| 2));
    run(&idx);
    for d in 1..=4 {
        assert_eq!(idx.day("v1", &format!("2026-10-0{d}"))[0].1, json!([d, d + 4]));
    }
    let p = car.root.join("RecentClips/2026-10-01_10-00-00-front.mp4");
    let a = speed_reader::read_records(&p, Mode::Short).unwrap();
    let b = speed_reader::read_records(&p, Mode::Straight).unwrap();
    assert_eq!(a, b);
    // the status says which read was faster once both were tried
    assert!(idx.status()["readMode"].is_string());
}

#[test]
fn stats_of_a_clip() {
    let s = stats_of(&json!([0, 1, 2, null, 0.4, 3]), &json!({ "b": [1, 4], "t": [0, 1], "g": [[0, 1, 2], [5, 3, 4]] })).unwrap();
    assert_eq!(s, Stats { n: 5, d: 6.4, m: 3, v: 3.0, f: 1, l: 5, a: Some((1.0, 2.0)), z: Some((3.0, 4.0)), b: 1, t: 0 });
    assert!(stats_of(&json!([null]), &Value::Null).is_none());
    assert!(stats_of(&Value::Null, &Value::Null).is_none());
}

#[test]
fn the_rest_between_clips_is_shared_by_the_reads_at_once() {
    // one at a time: the rest it always had; more at once: each reader rests as long between its clips
    assert_eq!(start_gap(100, 1), Duration::from_millis(100));
    assert_eq!(start_gap(100, 0), Duration::from_millis(100));
    assert_eq!(start_gap(100, 4), Duration::from_millis(25));
    assert_eq!(start_gap(100, 8), Duration::from_millis(12));
    assert_eq!(start_gap(0, 4), Duration::ZERO);
}

#[test]
fn a_pause_is_seen_before_the_next_clip_however_fast_the_reads() {
    use std::sync::atomic::AtomicBool;
    let car = Car::new("si-pause");
    let recs: Vec<Option<Rec>> = (0..4).map(|n| Some(Rec { v: n as f32, ..Rec::default() })).collect();
    for n in 0..40 {
        testkit::clip(&car.root.join(format!("RecentClips/2026-10-01_10-{n:02}-00-front.mp4")), 4, &recs, 4);
    }
    car.scan();
    let busy = Arc::new(AtomicBool::new(false));
    let b = busy.clone();
    // reads far quicker than the rest between clips (as with clips in the page cache)
    let idx = SpeedIndex::new(car.data.join("speeds"), car.ctx.clone(), Arc::new(Pace::fixed(move || b.load(Ordering::SeqCst))), 30, Limiter::new(|| 2));
    let done = |i: &SpeedIndex| i.status()["done"].as_u64().unwrap();
    idx.kick();
    while done(&idx) < 3 {
        std::thread::sleep(Duration::from_millis(5));
    }
    // a conversion starts: no more clips are started until it ends
    busy.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(100));
    let at = done(&idx);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(done(&idx), at, "nothing read while paused");
    assert!(at < 40);
    busy.store(false, Ordering::SeqCst);
    idx.settled();
    assert_eq!(done(&idx), 40);
}

/// An index paced as the server's is, a clip at a time while a conversion runs.
fn while_converting(car: &Car) -> Arc<SpeedIndex> {
    let ctx = car.ctx.clone();
    let pace = Arc::new(Pace::new(|| 4, move || ctx.busy(), crate::scanner::now_ms, crate::viewer::pace::SleepLag::start()));
    SpeedIndex::new(car.data.join("speeds"), car.ctx.clone(), pace, 0, Limiter::new(|| 2))
}

#[test]
fn while_a_conversion_runs_the_newest_days_are_indexed_and_the_rest_after_it() {
    let car = Car::new("si-busy");
    let rel = |d: u32, min: u32| format!("RecentClips/2026-10-{d:02}_10-{min:02}-00-front.mp4");
    let film = |rel: &str| testkit::drive(&car.root.join(rel), &[5.0], 37.0, -122.0);
    for d in 1..=10 {
        film(&rel(d, 0));
    }
    car.scan();
    car.ctx.converting.store(true, Ordering::SeqCst);
    // the conversion works on this one: its file is left alone
    car.ctx.in_hand.lock().unwrap().push(rel(9, 0));
    let idx = while_converting(&car);
    let read = || (1..=10).filter(|d| !idx.day("v1", &format!("2026-10-{d:02}")).is_empty()).collect::<Vec<u32>>();
    run(&idx);
    assert_eq!(read(), [4, 5, 6, 7, 8, 10], "the newest seven days, and the pass ends");
    let s = idx.status();
    assert_eq!((s["running"].clone(), s["total"].clone(), s["done"].clone(), s["last"].clone(), s.get("failed")), (json!(false), json!(7), json!(7), json!(6), None), "{s}");
    assert!(idx.unfinished(), "the older days are still to come");
    assert_eq!(s["later"], json!(true), "and the page is told so");
    // a clip of a later scan, the conversion still at it
    film(&rel(10, 1));
    car.scan();
    idx.scanned("v1");
    idx.settled();
    assert_eq!(idx.day("v1", "2026-10-10").len(), 2);
    assert_eq!(read(), [4, 5, 6, 7, 8, 10]);
    // it ended: all the others
    car.ctx.converting.store(false, Ordering::SeqCst);
    run(&idx);
    assert_eq!(read(), (1..=10).collect::<Vec<u32>>());
    assert!(!idx.unfinished());
    assert_eq!(idx.status().get("later"), None);
}

#[test]
fn a_conversion_that_starts_during_a_pass_holds_the_older_days_back() {
    let car = Car::new("si-busy-later");
    for d in 1..=10 {
        for min in 0..4 {
            testkit::drive(&car.root.join(format!("RecentClips/2026-10-{d:02}_10-{min:02}-00-front.mp4")), &[5.0], 37.0, -122.0);
        }
    }
    car.scan();
    let ctx = car.ctx.clone();
    let pace = Arc::new(Pace::new(|| 1, move || ctx.busy(), crate::scanner::now_ms, crate::viewer::pace::SleepLag::start()));
    let idx = SpeedIndex::new(car.data.join("speeds"), car.ctx.clone(), pace, 30, Limiter::new(|| 2));
    idx.kick();
    while idx.status()["done"].as_u64().unwrap() < 2 {
        std::thread::sleep(Duration::from_millis(2));
    }
    car.ctx.converting.store(true, Ordering::SeqCst);
    idx.settled();
    let s = idx.status();
    assert_eq!((s["done"].clone(), s["total"].clone(), s["later"].clone()), (json!(28), json!(28), json!(true)), "seven days of four clips: {s}");
    assert!(idx.day("v1", "2026-10-03").is_empty() && idx.day("v1", "2026-10-04").len() == 4);
}

#[test]
fn a_reader_resting_after_its_clip_is_in_use() {
    let mut s = Started::new(Duration::from_millis(150));
    assert_eq!(s.in_use(0), 0);
    s.one();
    s.one();
    // both read already: resting, still in use
    assert_eq!(s.in_use(0), 2);
    assert_eq!(s.in_use(3), 3);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.in_use(0), 0, "rested");
    // no rest: only what is reading
    let mut s = Started::new(Duration::ZERO);
    s.one();
    assert_eq!(s.in_use(0), 0);
    assert_eq!(s.in_use(1), 1);
}

#[test]
fn driving_in_reverse_counts_as_driving() {
    for (speeds, d, m, f, v) in [([vec![-1.5; 20], vec![5.0; 10]].concat(), 80.0, 30, 0, 5.0), ([vec![-2.0; 10], vec![1.0; 10]].concat(), 30.0, 20, 0, 2.0), (vec![-3.0; 5], 15.0, 5, 0, 3.0)] {
        let speeds = Value::Array(speeds.into_iter().map(num).collect());
        let s = stats_of(&speeds, &Value::Null).unwrap();
        assert_eq!((s.d, s.m, s.f, s.v), (d, m, f, v), "{speeds}");
        assert_eq!(Entry::from_value(json!([1, 2, speeds, null])).stats(), Some(s), "{speeds}");
    }
}

#[test]
fn a_place_passed_between_two_positions_is_found() {
    let car = Car::new("si-pass");
    let day = "2026-10-11";
    // 139 m apart (100 km/h), and the same with no position for a long while between them
    let sum = |later: u32| json!({ "b": null, "t": null, "v": [0, 28], "g": [[0, 37.7749, -122.4194], [later, 37.77615, -122.4194]], "k": 2 });
    let (passed, unsure) = ("RecentClips/2026-10-11_10-00-00-front.mp4", "RecentClips/2026-10-11_11-00-00-front.mp4");
    write_day(&car, day, json!({ passed: [1, 1000, [28], sum(5)], unsure: [1, 1000, [28], sum(40)] }));
    set_files(&car, vec![entry(passed, day, 1, 1000.0), entry(unsure, day, 1, 1000.0)]);
    let idx = index(&car);
    let near = |lat: f64, lon: f64| idx.near(&["v1".into()], lat, lon, 50.0, 300).into_iter().map(|h| (h.rel, h.second, h.metres)).collect::<Vec<_>>();
    assert_eq!(near(37.77555, -122.4194), vec![(passed.to_string(), 5.0, 0.0)]);
    // 80 m beside the road
    assert!(near(37.77555, -122.41849).is_empty());
    // past the end of the line
    assert!(near(37.7768, -122.4194).is_empty());
}

#[test]
fn clips_that_could_not_be_read_are_not_counted_as_indexed() {
    let car = Car::new("si-failed");
    let day = "2026-10-14";
    let (good, bad) = ("RecentClips/2026-10-14_10-00-00-front.mp4", "RecentClips/2026-10-14_10-01-00-front.mp4");
    testkit::clip(&car.root.join(good), 4, &(0..4).map(|n| Some(Rec { v: n as f32, ..Rec::default() })).collect::<Vec<_>>(), 4);
    car.scan();
    let mut files: Vec<(String, FileEntry)> = car.ctx.files.lock().unwrap()["v1"].values().map(|f| (f.rel.to_string(), f.clone())).collect();
    files.push(entry(bad, day, 17, 5000.0));
    set_files(&car, files);
    let idx = index(&car);
    run(&idx);
    let s = idx.status();
    assert_eq!((s["done"].clone(), s["last"].clone(), s["failed"].clone()), (json!(2), json!(1), json!(1)), "{s}");
    // skipped for an hour by a scan, and still told
    run(&idx);
    let s = idx.status();
    assert_eq!((s["total"].clone(), s["last"].clone(), s["failed"].clone()), (json!(0), json!(0), json!(1)), "{s}");
    // the button tries it again at once
    std::fs::write(car.root.join(bad), b"no telemetry here").unwrap();
    idx.retry();
    idx.settled();
    let s = idx.status();
    assert_eq!((s["total"].clone(), s["last"].clone(), s.get("failed")), (json!(1), json!(1), None), "{s}");
}

#[test]
fn a_clip_converted_in_place_keeps_what_was_read_while_the_conversion_runs() {
    let car = Car::new("si-replaced");
    let day = "2026-10-11";
    let rel = |min: u32| format!("RecentClips/2026-10-11_10-0{min}-00-front.mp4");
    let sum = json!({ "b": null, "t": null, "v": [1, 2], "g": [[0, 37, -122]], "k": 2 });
    let at = |size: u32| json!([size, 5000, [1, 2], sum]);
    write_day(&car, day, json!({ rel(0): at(1000), rel(1): at(1000), rel(2): at(999), rel(3): at(1000) }));
    let list = |sizes: [u64; 5], mtime: f64| (0..5u32).map(|i| entry(&rel(i), day, sizes[i as usize], if sizes[i as usize] == 1000 { 5000.4 } else { mtime })).collect::<Vec<_>>();
    set_files(&car, list([1000; 5], 0.0));
    // a conversion runs all along; a pass waits for its end with clips 2 and 4 to read
    let idx = SpeedIndex::new(car.data.join("speeds"), car.ctx.clone(), Arc::new(Pace::fixed(|| true)), 0, Limiter::new(|| 2));
    idx.kick();
    while idx.status()["total"] != json!(2) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let shown = || idx.day("v1", day).into_iter().map(|x| x.0).collect::<Vec<_>>();
    // 0 and 3 are converted and told; 1 is converted and not told; 2's entry is not of its original
    for i in [0, 2, 3] {
        idx.clip_replaced("v1", &rel(i), (1000, 5000.4), (600, 9000.6));
    }
    assert_eq!(shown(), [rel(0), rel(1), rel(3)], "nothing changes before the scan");
    // clip 3 is another file again by the time of the scan
    set_files(&car, list([600, 600, 600, 700, 1000], 9000.6));
    assert_eq!(shown(), [rel(0)], "found as soon as the scan lists it");
    assert_eq!(idx.summaries("v1", day), [(rel(0), sum.clone())]);
    assert_eq!(idx.minutes("v1", &[day.to_string()], &|_| true).len(), 1);
    assert_eq!(idx.clip_stats("v1", day).into_keys().collect::<Vec<_>>(), [rel(0)]);
    assert_eq!(idx.progress("v1", &[day.to_string()])[day], (5, 1));
    assert!(idx.replaced.lock().unwrap().is_empty());
    idx.scanned("v1");
    assert_eq!(day_file(&car, day)[&rel(0)], json!([600, 9001, [1, 2], sum]), "written while the pass still waits");
    assert_eq!(day_file(&car, day)[&rel(1)], at(1000));
    let s = idx.status();
    assert_eq!((s["done"].clone(), s.get("failed")), (json!(0), None), "no clip was read: {s}");
    idx.stop();
}

#[test]
fn a_clip_converted_and_not_scanned_yet_stays_noted_until_a_scan_has_it() {
    let car = Car::new("si-replaced-late");
    let day = "2026-10-11";
    let rel = "RecentClips/2026-10-11_10-00-00-front.mp4";
    write_day(&car, day, json!({ rel: [1000, 5000, [1, 2], null] }));
    set_files(&car, vec![entry(rel, day, 1000, 5000.0)]);
    let idx = index(&car);
    idx.clip_replaced("v1", rel, (1000, 5000.0), (600, 9000.0));
    // a scan that began before the conversion, one that met it half done, and one that lists it
    set_files(&car, vec![entry(rel, day, 1000, 5000.0)]);
    assert_eq!(idx.day("v1", day).len(), 1);
    set_files(&car, vec![]);
    assert!(idx.day("v1", day).is_empty());
    set_files(&car, vec![entry(rel, day, 600, 9000.0)]);
    assert_eq!(idx.day("v1", day), vec![(rel.to_string(), json!([1, 2]))]);
    // told only after the scan listed it
    set_files(&car, vec![entry(rel, day, 500, 9500.0)]);
    assert!(idx.day("v1", day).is_empty());
    idx.clip_replaced("v1", rel, (600, 9000.0), (500, 9500.0));
    assert_eq!(idx.day("v1", day).len(), 1);
    // only front clips are indexed
    set_files(&car, vec![entry("RecentClips/2026-10-11_10-00-00-back.mp4", day, 1000, 5000.0)]);
    idx.clip_replaced("v1", "RecentClips/2026-10-11_10-00-00-back.mp4", (1000, 5000.0), (600, 9000.0));
    assert!(idx.replaced.lock().unwrap().is_empty());
}

#[test]
fn speeds_kept_over_a_conversion_are_those_of_the_converted_clip() {
    let car = Car::new("si-replaced-same");
    let day = "2026-10-11";
    let rel = "RecentClips/2026-10-11_10-00-00-front.mp4";
    let path = car.root.join(rel);
    let recs: Vec<Option<Rec>> = (0..24).map(|n| Some(Rec { v: 20.0 - n as f32 / 2.0, lat: Some(37.0 + n as f64 * 1e-4), lon: Some(-122.0), ax: Some(-1.0), ay: Some(0.5) })).collect();
    testkit::clip(&path, 4, &recs, 4);
    car.scan();
    let idx = index(&car);
    run(&idx);
    let was = car.ctx.files.lock().unwrap()["v1"].get(rel).cloned().unwrap();
    testkit::clip_hevc(&path, 4, &recs, 8, None);
    car.scan();
    let now = car.ctx.files.lock().unwrap()["v1"].get(rel).cloned().unwrap();
    idx.clip_replaced("v1", rel, (was.size, was.mtime_ms), (now.size, now.mtime_ms));
    let (kept, sums) = (idx.day("v1", day), idx.summaries("v1", day));
    assert_eq!((kept.len(), sums.len()), (1, 1));
    for mode in [Mode::Short, Mode::Straight] {
        let fresh = speeds_read(&path, now.size, mode, &Limiter::new(|| 1), true).unwrap();
        assert_eq!(fresh, (kept[0].1.clone(), sums[0].1.clone()));
    }
    run(&idx);
    assert_eq!(idx.status()["total"], json!(0), "nothing to read again");
}
