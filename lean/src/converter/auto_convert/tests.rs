//! test/autoGiveUp.test.js, test/autoPerVehicle.test.js and the automatic
//! parts of test/lanes.test.js, over a stand-in job service and scanner.

use super::*;
use crate::converter::service::{Fail, SResult};
use crate::converter::testutil::tempdir;
use std::collections::HashMap;

#[derive(Default)]
struct FakeService {
    jobs: Mutex<IndexMap<String, Value>>,
    started: Mutex<Vec<Value>>,
    paused: Mutex<Vec<String>>,
    resumed: Mutex<Vec<String>>,
    lanes: Mutex<Vec<(String, Value)>>,
    fixed_id: Option<String>,
    /// how many resumes fail first (the job's file could not be written)
    failing_resumes: Mutex<usize>,
}

impl AutoService for FakeService {
    fn start(&self, c: &Value) -> SResult<String> {
        let mut st = self.started.lock().unwrap();
        let id = self.fixed_id.clone().unwrap_or_else(|| format!("job-{}", st.len() + 1));
        st.push(json!({ "id": id, "sourceRoot": c["sourceRoot"], "codec": c["codec"], "auto": c["autoConvert"], "lanes": c.get("lanes") }));
        self.jobs.lock().unwrap().insert(id.clone(), json!({ "id": id, "state": "encoding", "config": c, "items": [] }));
        Ok(id)
    }
    fn get(&self, id: &str) -> SResult<Value> {
        Ok(self.jobs.lock().unwrap().get(id).cloned().unwrap_or(Value::Null))
    }
    fn list(&self) -> SResult<Vec<Value>> {
        Ok(self.jobs.lock().unwrap().values().cloned().collect())
    }
    fn pause(&self, id: &str) -> SResult<Value> {
        self.paused.lock().unwrap().push(id.into());
        Ok(json!({}))
    }
    fn resume(&self, id: &str) -> SResult<Value> {
        {
            let mut left = self.failing_resumes.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                return Err(Fail::code("ENOSPC"));
            }
        }
        self.resumed.lock().unwrap().push(id.into());
        Ok(json!({}))
    }
    fn set_lanes(&self, id: &str, l: &Value) -> SResult<Value> {
        self.lanes.lock().unwrap().push((id.into(), l.clone()));
        Ok(json!({}))
    }
}

impl FakeService {
    fn set(&self, id: &str, f: impl FnOnce(&mut Value)) {
        f(self.jobs.lock().unwrap().get_mut(id).unwrap())
    }
    fn started(&self) -> Vec<Value> {
        self.started.lock().unwrap().clone()
    }
}

fn scanner_of(clips: Arc<Mutex<HashMap<String, usize>>>, down: Arc<Mutex<Vec<String>>>) -> Arc<Scanner> {
    Arc::new(move |c: &Value, _a: &AtomicBool, out: &mut dyn FnMut(Value) -> bool| {
        let root = c["sourceRoot"].as_str().unwrap_or("").to_string();
        if down.lock().unwrap().contains(&root) {
            return Err("SOURCE_UNAVAILABLE".into());
        }
        let n = clips.lock().unwrap().get(&root).copied().unwrap_or(0);
        for i in 0..n {
            if !out(json!({ "relativePath": format!("RecentClips/{i}.mp4"), "sourceBytes": 100, "mtimeMs": 1 })) {
                break;
            }
        }
        Ok(())
    })
}

fn opts(service: Arc<FakeService>, scanner: Arc<Scanner>, dir: &Path) -> AutoOptions {
    let mut o = AutoOptions::new(service, scanner, dir.to_path_buf());
    o.timer = false;
    o
}

fn clip(rel: &str, size: i64) -> Value {
    json!({ "relativePath": rel, "sourceBytes": size, "mtimeMs": 5 })
}

fn give_up_config(dir: &Path) -> Value {
    json!({ "sourceRoot": dir.join("src"), "destinationRoot": null, "codec": "h265", "profileId": "balanced", "networkMode": "direct", "outputMode": "replace",
      "includedGroups": ["RecentClips"], "groupOrder": ["SavedClips", "SentryClips", "RecentClips"], "replacementConfirmed": true, "concurrency": 2, "verifyMode": "quick", "autoConvert": true })
}

fn give_up_setup(dir: &Path, job: Value) -> (Arc<Auto>, Arc<FakeService>) {
    let s = Arc::new(FakeService { fixed_id: Some("new".into()), ..Default::default() });
    s.jobs.lock().unwrap().insert(job["id"].as_str().unwrap().to_string(), job);
    let none: Arc<Scanner> = Arc::new(|_c: &Value, _a: &AtomicBool, _o: &mut dyn FnMut(Value) -> bool| Ok(()));
    let mut o = opts(s.clone(), none, dir);
    o.now = Arc::new(|| 0);
    o.is_busy = Arc::new(|| true);
    let a = Auto::new(o);
    a.start();
    a.tick();
    (a, s)
}

#[test]
fn given_up_clips_wait_for_a_converter_change_and_converted_ones_stay_skipped() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    let (auto, s) = give_up_setup(d.path(), json!({ "id": "a1", "state": "encoding", "config": c, "items": [] }));
    s.set("a1", |j| {
        j["state"] = json!("completed");
        j["items"] = json!([
            { "state": "completed", "relativePath": "RecentClips/ok.mp4", "sourcePath": d.path().join("missing.mp4"), "sourceBytes": 100, "mtimeMs": 5 },
            { "state": "skipped", "resultCode": "already-converted", "relativePath": "RecentClips/h265.mp4", "sourceBytes": 100, "mtimeMs": 5 },
            { "state": "skipped", "resultCode": "no-savings", "relativePath": "RecentClips/big.mp4", "sourceBytes": 100, "mtimeMs": 5 }
        ]);
    });
    auto.tick();
    assert!(auto.is_known(&c, &clip("RecentClips/h265.mp4", 100)));
    assert!(auto.is_known(&c, &clip("RecentClips/big.mp4", 100)));
    let file = d.path().join(format!("index-{}.json", setup_key(&c)));
    let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["v"], 2);
    assert_eq!(saved["gaveUp"]["RecentClips/big.mp4"], json!([100, 5, CONVERTER_REVISION, "no-savings"]));
    assert!(saved["files"].get("RecentClips/h265.mp4").is_some());
    let mut larger = c.clone();
    larger["keepLarger"] = json!(true);
    assert!(!auto.is_known(&larger, &clip("RecentClips/big.mp4", 100)));
    assert!(auto.is_known(&larger, &clip("RecentClips/h265.mp4", 100)));
    saved["gaveUp"]["RecentClips/big.mp4"][2] = json!(CONVERTER_REVISION - 1);
    std::fs::write(&file, saved.to_string()).unwrap();
    let (later, _) = give_up_setup(d.path(), json!({ "id": "a2", "state": "encoding", "config": c, "items": [] }));
    assert!(!later.is_known(&c, &clip("RecentClips/big.mp4", 100)));
    assert!(later.is_known(&c, &clip("RecentClips/h265.mp4", 100)));
}

#[test]
fn three_failed_runs_give_up_and_a_version_1_index_starts_over() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    let file = d.path().join(format!("index-{}.json", setup_key(&c)));
    std::fs::write(&file, json!({ "v": 1, "files": { "RecentClips/repeater.mp4": [100, 5] }, "failures": {} }).to_string()).unwrap();
    let (mut auto, mut s) = give_up_setup(d.path(), json!({ "id": "r0", "state": "encoding", "config": c, "items": [] }));
    assert!(!auto.is_known(&c, &clip("RecentClips/repeater.mp4", 100)));
    for i in 1..=3 {
        let id = format!("r{}", i - 1);
        s.set(&id, |j| {
            j["state"] = json!("completed");
            j["items"] = json!([{ "state": "failed", "relativePath": "RecentClips/repeater.mp4", "sourceBytes": 100, "mtimeMs": 5 }]);
        });
        auto.tick();
        assert_eq!(auto.is_known(&c, &clip("RecentClips/repeater.mp4", 100)), i == 3, "after {i} failed run(s)");
        if i < 3 {
            (auto, s) = give_up_setup(d.path(), json!({ "id": format!("r{i}"), "state": "encoding", "config": c, "items": [] }));
        }
    }
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["gaveUp"]["RecentClips/repeater.mp4"], json!([100, 5, CONVERTER_REVISION]));
    assert!(saved["files"].get("RecentClips/repeater.mp4").is_none());
    assert!(!auto.is_known(&c, &clip("RecentClips/repeater.mp4", 101)));
}

#[test]
fn clips_given_up_before_write_refusals_were_told_apart_are_tried_again() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    let file = d.path().join(format!("index-{}.json", setup_key(&c)));
    let index = |extra: Value| {
        let mut v = json!({ "v": 2, "files": { "RecentClips/ok.mp4": [100, 5] }, "gaveUp": { "RecentClips/a.mp4": [100, 5, CONVERTER_REVISION], "RecentClips/big.mp4": [100, 5, CONVERTER_REVISION, "no-savings"] }, "failures": {} });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        std::fs::write(&file, v.to_string()).unwrap();
        give_up_setup(d.path(), json!({ "id": "n", "state": "encoding", "config": c, "items": [] })).0
    };
    let auto = index(json!({}));
    assert!(!auto.is_known(&c, &clip("RecentClips/a.mp4", 100)), "it may only have met a read-only folder");
    assert!(auto.is_known(&c, &clip("RecentClips/ok.mp4", 100)) && auto.is_known(&c, &clip("RecentClips/big.mp4", 100)));
    let auto = index(json!({ "refusals": 1 }));
    assert!(!auto.is_known(&c, &clip("RecentClips/a.mp4", 100)), "it may only have met a full folder");
    let auto = index(json!({ "refusals": 2 }));
    assert!(auto.is_known(&c, &clip("RecentClips/a.mp4", 100)), "once only");
    // given up for a folder that could not be written: known only while it still cannot
    let auto = index(json!({ "refusals": 2, "gaveUp": { "RecentClips/ro.mp4": [100, 5, CONVERTER_REVISION, "source-read-only"] } }));
    let mut ro = clip("RecentClips/ro.mp4", 100);
    ro["sourcePath"] = json!(d.path().join("ro.mp4"));
    assert!(!auto.is_known(&c, &ro));
}

#[test]
fn a_clip_whose_folder_was_full_is_never_given_up() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    for i in 0..4 {
        let id = format!("r{i}");
        let (auto, s) = give_up_setup(d.path(), json!({ "id": id, "state": "encoding", "config": c, "items": [] }));
        s.set(&id, |j| {
            j["state"] = json!("completed");
            j["items"] = json!([{ "state": "failed", "failure": { "code": "insufficient-replacement-space" }, "relativePath": "RecentClips/a.mp4", "sourceBytes": 100, "mtimeMs": 5 }]);
        });
        auto.tick();
        assert!(!auto.is_known(&c, &clip("RecentClips/a.mp4", 100)), "after {} job(s)", i + 1);
    }
}

#[test]
fn a_separate_folder_gets_the_h265_clips_an_earlier_version_skipped_once() {
    let d = tempdir().unwrap();
    let mut c = give_up_config(d.path());
    c["outputMode"] = json!("separate");
    c["destinationRoot"] = json!(d.path().join("out"));
    let out = d.path().join("out/RecentClips");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("h264.mp4"), "converted").unwrap();
    let names = ["RecentClips/h265.mp4", "RecentClips/h264.mp4", "RecentClips/moved.mp4"];
    let files: serde_json::Map<String, Value> = names.iter().map(|n| (n.to_string(), json!([100, 5]))).collect();
    let file = d.path().join(format!("index-{}.json", setup_key(&c)));
    std::fs::write(&file, json!({ "v": 2, "refusals": 1, "files": files, "gaveUp": {}, "failures": {} }).to_string()).unwrap();
    let found: Vec<Value> = names
        .iter()
        .map(|n| {
            let mut v = clip(n, 100);
            v["kind"] = json!("video");
            v
        })
        .collect();
    let (auto, s) = in_place(d.path(), found.clone(), Default::default(), |o| o.already_converted = Arc::new(|d: &Value| Some(d["relativePath"] == "RecentClips/h265.mp4")));
    auto.configure(&shared(json!({ "enabled": true, "config": c }))).unwrap();
    let root = c["sourceRoot"].as_str().unwrap().to_string();
    assert_eq!(auto.get_state()["status"]["sources"][&root]["lastNewFiles"], 1);
    assert_eq!(s.started().len(), 1);
    assert!(!auto.is_known(&c, &found[0]), "the job copies it");
    assert!(auto.is_known(&c, &found[1]) && auto.is_known(&c, &found[2]), "a converted copy the owner moved away is not made again");
    s.set("job-1", |j| {
        j["state"] = json!("completed");
        j["items"] = json!([{ "state": "completed", "resultCode": "copied", "relativePath": names[0], "sourceBytes": 100, "mtimeMs": 5 }]);
    });
    assert_eq!(auto.check_now()["status"]["sources"][&root]["lastNewFiles"], 0);
    assert_eq!(s.started().len(), 1, "once");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["copies"], 1);
}

#[test]
fn an_automatic_job_the_owner_cancelled_stays_cancelled_until_they_start_it_again() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let clips = Arc::new(Mutex::new(HashMap::from([("/cars/a".to_string(), 2)])));
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000_000));
    let make = || {
        let mut o = opts(s.clone(), scanner_of(clips.clone(), Default::default()), d.path());
        let t = clock.clone();
        o.now = Arc::new(move || t.load(Ordering::SeqCst));
        Auto::new(o)
    };
    let later = |a: &Auto| {
        clock.fetch_add(2 * 3_600_000, Ordering::SeqCst);
        a.tick();
    };
    let auto = make();
    auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/a", "h265") }))).unwrap();
    assert_eq!(s.started().len(), 1);
    assert!(auto.owner_cancels("job-1"));
    s.set("job-1", |j| j["state"] = json!("cancelled"));
    auto.tick();
    assert_eq!(auto.get_state()["status"]["sources"]["/cars/a"]["stoppedByOwner"], true);
    later(&auto);
    assert_eq!(s.started().len(), 1, "not again by itself");
    // also after a restart
    let auto = make();
    auto.start();
    later(&auto);
    assert_eq!(s.started().len(), 1);
    assert_eq!(auto.get_state()["status"]["sources"]["/cars/a"]["stoppedByOwner"], true);
    // a clip that comes later converts, without the ones from before
    clips.lock().unwrap().insert("/cars/a".into(), 3);
    later(&auto);
    assert_eq!(s.started().len(), 2);
    let mut c = car("/cars/a", "h265");
    c["autoConvert"] = json!(true);
    let at = |i: usize| json!({ "relativePath": format!("RecentClips/{i}.mp4"), "sourceBytes": 100, "mtimeMs": 1 });
    assert!(auto.is_known(&c, &at(0)) && auto.is_known(&c, &at(1)) && !auto.is_known(&c, &at(2)));
    // a job that ended cancelled without the owner is checked again
    s.set("job-2", |j| j["state"] = json!("cancelled"));
    later(&auto);
    assert_eq!(s.started().len(), 3);
    // a Cancel that did not work leaves nothing behind
    assert!(auto.owner_cancels("job-3"));
    auto.cancel_refused("job-3");
    s.set("job-3", |j| j["state"] = json!("completed"));
    auto.tick();
    // the owner's Check now starts the cancelled ones again
    let st = auto.check_now();
    assert_eq!(s.started().len(), 4);
    assert_eq!(st["status"]["sources"]["/cars/a"].get("stoppedByOwner"), None);
    assert!(!auto.is_known(&c, &at(0)));
}

#[test]
fn turning_a_vehicle_off_lets_its_job_finish_and_the_next_one_gets_the_devices() {
    let gpu = || json!([{ "device": GPU, "concurrency": 1 }]);
    let make = |dir: &Path, s: &Arc<FakeService>, clips: &Arc<Mutex<HashMap<String, usize>>>| {
        let mut o = opts(s.clone(), scanner_of(clips.clone(), Default::default()), dir);
        o.devices = Some(Arc::new(|| Ok(vec![json!({ "id": GPU, "kind": "gpu" })])));
        Auto::new(o)
    };
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let clips = Arc::new(Mutex::new(HashMap::from([("/cars/a".to_string(), 2)])));
    let auto = make(d.path(), &s, &clips);
    for name in ["a", "b"] {
        auto.configure(&shared(json!({ "enabled": true, "config": pcar(name, gpu()) }))).unwrap();
    }
    assert_eq!(s.started().len(), 1);
    clips.lock().unwrap().insert("/cars/b".into(), 2);
    auto.configure(&shared(json!({ "enabled": true, "removeSource": "/cars/a" }))).unwrap();
    auto.check_now();
    assert!(s.paused.lock().unwrap().is_empty() && s.lanes.lock().unwrap().is_empty(), "its job goes on as it is");
    assert_eq!(s.started().len(), 1, "the other waits for the device");
    s.set("job-1", |j| j["state"] = json!("completed"));
    auto.tick();
    assert_eq!(s.started().len(), 2);
    assert_eq!((&s.started()[1]["sourceRoot"], &s.started()[1]["lanes"]), (&json!("/cars/b"), &gpu()));
    // one an earlier version left paused goes on, also with no vehicle left on automatic
    for configs in [json!([pcar("b", gpu())]), json!([])] {
        let d = tempdir().unwrap();
        let s = Arc::new(FakeService::default());
        std::fs::write(d.path().join(SETTINGS_FILE), shared(json!({ "configs": configs })).to_string()).unwrap();
        std::fs::write(d.path().join(STATE_FILE), json!({ "pausedForDevicesJobIds": ["old"] }).to_string()).unwrap();
        let mut c = pcar("a", gpu());
        c["autoConvert"] = json!(true);
        add_job(&s, "old", "paused", c);
        let auto = make(d.path(), &s, &Default::default());
        auto.start();
        auto.tick();
        assert_eq!(*s.resumed.lock().unwrap(), vec!["old"], "{configs}");
    }
}

struct Cars {
    _d: crate::converter::testutil::TempDir,
    auto: Arc<Auto>,
    s: Arc<FakeService>,
    clips: Arc<Mutex<HashMap<String, usize>>>,
    down: Arc<Mutex<Vec<String>>>,
}

fn cars() -> Cars {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let clips = Arc::new(Mutex::new(HashMap::from([("/cars/a".to_string(), 2), ("/cars/b".to_string(), 0), ("/cars/c".to_string(), 3)])));
    let down = Arc::new(Mutex::new(vec![]));
    let auto = Auto::new(opts(s.clone(), scanner_of(clips.clone(), down.clone()), d.path()));
    Cars { _d: d, auto, s, clips, down }
}

fn car(root: &str, codec: &str) -> Value {
    json!({ "sourceRoot": root, "destinationRoot": null, "codec": codec, "profileId": "balanced", "networkMode": "direct", "outputMode": "replace",
      "includedGroups": ["RecentClips"], "replacementConfirmed": true, "concurrency": 2, "verifyMode": "quick" })
}

fn shared(extra: Value) -> Value {
    let mut v = json!({ "intervalMinutes": 60, "window": null, "holdManual": false, "keepRunning": false, "openAtLogin": false });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn wait_ticks(a: &Auto) {
    // configure ticks on a thread of its own: wait for it
    drop(a.ticking.lock());
}

#[test]
fn a_read_only_vehicle_is_not_converted_to_replace_its_originals() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let clips = Arc::new(Mutex::new(HashMap::from([("/cars/a".to_string(), 2)])));
    let mut o = opts(s.clone(), scanner_of(clips, Default::default()), d.path());
    let read_only = Arc::new(AtomicBool::new(true));
    let r = read_only.clone();
    o.read_only = Some(Arc::new(move |_| r.load(Ordering::SeqCst)));
    let auto = Auto::new(o);
    auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&auto);
    assert!(s.started().is_empty());
    assert_eq!(auto.get_state()["status"]["sources"]["/cars/a"]["error"], "SOURCE_READ_ONLY");
    read_only.store(false, Ordering::SeqCst);
    auto.check_now();
    assert_eq!(s.started().len(), 1, "once it can be written");
}

#[test]
fn a_vehicles_settings_go_with_its_new_folder() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let clips = Arc::new(Mutex::new(HashMap::from([("/cars/new".to_string(), 1)])));
    let mut o = opts(s.clone(), scanner_of(clips, Default::default()), d.path());
    let moves: Arc<Mutex<Vec<(String, String)>>> = Default::default();
    let m = moves.clone();
    o.moved_folders = Some(Arc::new(move |go: &dyn Fn(&str, &str) -> bool| m.lock().unwrap().retain(|(a, b)| !go(a, b))));
    let auto = Auto::new(o);
    auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/old", "av1") }))).unwrap();
    auto.save_vehicle(&car("/cars/two", "h265")).unwrap();
    wait_ticks(&auto);
    moves.lock().unwrap().extend([("/cars/old".to_string(), "/cars/new".to_string()), ("/cars/two".to_string(), "/cars/three".to_string()), ("/cars/none".to_string(), "/cars/new".to_string())]);
    auto.check_now();
    assert!(moves.lock().unwrap().is_empty());
    let st = auto.get_state();
    assert_eq!((st["settings"]["configs"].as_array().unwrap().len(), &st["settings"]["configs"][0]["sourceRoot"], &st["settings"]["configs"][0]["codec"]), (1, &json!("/cars/new"), &json!("av1")));
    assert_eq!(st["saved"][0]["sourceRoot"], "/cars/three");
    assert_eq!(s.started()[0]["sourceRoot"], "/cars/new", "the next check reads the new folder");
    // a folder with a job on it, and one whose new folder has its own settings
    moves.lock().unwrap().push(("/cars/new".into(), "/cars/later".into()));
    auto.check_now();
    assert_eq!(moves.lock().unwrap().len(), 1, "later, once its job has ended");
    *moves.lock().unwrap() = vec![("/cars/three".into(), "/cars/new".into())];
    auto.check_now();
    assert_eq!(auto.get_state()["saved"][0]["sourceRoot"], "/cars/three", "never over the new folder's own");
}

#[test]
fn each_vehicle_keeps_its_settings_and_one_round_converts_them_one_after_another() {
    let t = cars();
    for (r, c) in [("/cars/a", "h265"), ("/cars/b", "av1"), ("/cars/c", "av1")] {
        t.auto.configure(&shared(json!({ "enabled": true, "config": car(r, c) }))).unwrap();
        wait_ticks(&t.auto);
    }
    let st = t.auto.get_state();
    assert_eq!(st["settings"]["configs"].as_array().unwrap().iter().map(|c| json!([c["sourceRoot"], c["codec"]])).collect::<Vec<_>>(), vec![json!(["/cars/a", "h265"]), json!(["/cars/b", "av1"]), json!(["/cars/c", "av1"])]);
    t.auto.tick();
    let roots = |s: &FakeService| s.started().iter().map(|j| j["sourceRoot"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(roots(&t.s), vec!["/cars/a"]);
    assert_eq!(t.s.started()[0]["auto"], true);
    assert_eq!(t.auto.get_state()["status"]["activeSource"], "/cars/a");
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1);
    t.s.set("job-1", |j| j["state"] = json!("completed"));
    t.auto.tick();
    assert_eq!(roots(&t.s), vec!["/cars/a", "/cars/c"]);
    assert_eq!(t.s.started()[1]["codec"], "av1");
    assert_eq!(t.auto.get_state()["status"]["sources"]["/cars/b"]["lastNewFiles"], 0);
    t.s.set("job-2", |j| j["state"] = json!("completed"));
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2);
    assert!(t.auto.get_state()["status"]["nextCheckAt"].as_i64().unwrap() > crate::converter::jobstore::now_ms() as i64);
}

#[test]
fn a_share_that_is_down_does_not_stop_the_others_and_turning_one_off_keeps_the_rest() {
    let t = cars();
    t.down.lock().unwrap().push("/cars/a".into());
    t.auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    t.auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/c", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    t.auto.tick();
    assert_eq!(t.s.started().iter().map(|j| j["sourceRoot"].clone()).collect::<Vec<_>>(), vec![json!("/cars/c")]);
    assert_eq!(t.auto.get_state()["status"]["sources"]["/cars/a"]["error"], "SOURCE_UNAVAILABLE");
    t.auto.configure(&shared(json!({ "enabled": false, "removeSource": "/cars/a" }))).unwrap();
    wait_ticks(&t.auto);
    let st = t.auto.get_state();
    assert_eq!(st["settings"]["configs"].as_array().unwrap().iter().map(|c| c["sourceRoot"].clone()).collect::<Vec<_>>(), vec![json!("/cars/c")]);
    assert_eq!(st["settings"]["enabled"], true);
    t.auto.configure(&shared(json!({ "intervalMinutes": 180, "enabled": false }))).unwrap();
    wait_ticks(&t.auto);
    let st = t.auto.get_state();
    assert_eq!(st["settings"]["configs"].as_array().unwrap().len(), 1);
    assert_eq!(st["settings"]["intervalMinutes"], 180);
    t.auto.configure(&shared(json!({ "enabled": false, "removeSource": "/cars/c" }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.auto.get_state()["settings"]["enabled"], false);
    // the folder turned off keeps its settings as saved-only
    assert_eq!(t.auto.get_state()["saved"].as_array().unwrap().len(), 2);
}

#[test]
fn settings_from_before_one_per_vehicle_become_that_vehicles() {
    let d = tempdir().unwrap();
    std::fs::write(d.path().join("settings.json"), shared(json!({ "enabled": true, "config": car("/cars/a", "h265") })).to_string()).unwrap();
    let s = Arc::new(FakeService::default());
    let auto = Auto::new(opts(s, scanner_of(Default::default(), Default::default()), d.path()));
    auto.start();
    auto.stop();
    wait_ticks(&auto);
    let st = auto.get_state();
    assert_eq!(st["settings"]["configs"][0]["sourceRoot"], "/cars/a");
    assert_eq!(st["settings"]["enabled"], true);
}

#[test]
fn a_job_stopped_at_its_clip_limit_is_checked_again_at_once() {
    let t = cars();
    t.clips.lock().unwrap().insert("/cars/a".into(), 5);
    t.auto.configure(&shared(json!({ "intervalMinutes": 720, "enabled": true, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1);
    t.s.set("job-1", |j| {
        j["state"] = json!("completed");
        j["moreAfter"] = json!("RecentClips/2.mp4");
        j["items"] = json!((0..3).map(|n| json!({ "state": "completed", "relativePath": format!("RecentClips/{n}.mp4"), "sourceBytes": 100, "mtimeMs": 1 })).collect::<Vec<_>>());
    });
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2, "the next part on the next tick");
    t.s.set("job-2", |j| {
        j["state"] = json!("completed");
        j["items"] = json!((3..5).map(|n| json!({ "state": "completed", "relativePath": format!("RecentClips/{n}.mp4"), "sourceBytes": 100, "mtimeMs": 1 })).collect::<Vec<_>>());
    });
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2);
}

#[test]
fn a_job_stopped_at_its_clip_limit_on_a_full_share_waits_for_the_next_check() {
    let t = cars();
    t.clips.lock().unwrap().insert("/cars/a".into(), 5);
    t.auto.configure(&shared(json!({ "intervalMinutes": 720, "enabled": true, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1);
    t.s.set("job-1", |j| {
        j["state"] = json!("completed");
        j["moreAfter"] = json!("RecentClips/2.mp4");
        j["items"] = json!((0..3).map(|n| json!({ "state": "failed", "failure": { "code": "insufficient-replacement-space" }, "relativePath": format!("RecentClips/{n}.mp4"), "sourceBytes": 100, "mtimeMs": 1 })).collect::<Vec<_>>());
    });
    for _ in 0..3 {
        t.auto.tick();
    }
    assert_eq!(t.s.started().len(), 1, "the same clips are not started again at once");
}

#[test]
fn set_lanes_saves_the_lanes_and_their_total_and_a_bad_saved_value_is_left_out() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let auto = Auto::new(opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path()));
    let mut config = car(d.path().to_str().unwrap(), "h265");
    config["destinationRoot"] = json!(d.path().join("out"));
    config["outputMode"] = json!("separate");
    config["concurrency"] = json!(5);
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": config })).unwrap();
    wait_ticks(&auto);
    let lanes = json!([{ "device": "pci:0000:03:00.0", "concurrency": 3 }, { "device": "pci:0000:00:02.0", "concurrency": 1 }]);
    auto.set_lanes(&lanes, None).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["configs"][0]["lanes"], lanes);
    assert_eq!(saved["configs"][0]["concurrency"], 4);
    auto.set_concurrency(&json!(2), None).unwrap();
    let st = auto.get_state();
    assert!(st["settings"]["configs"][0].get("lanes").is_none());
    assert_eq!(st["settings"]["configs"][0]["concurrency"], 2);
    let mut bad = config.clone();
    bad["lanes"] = json!([{ "device": "renderD128", "concurrency": 2 }]);
    std::fs::write(d.path().join("settings.json"), json!({ "enabled": true, "intervalMinutes": 60, "config": bad }).to_string()).unwrap();
    let re = Auto::new(opts(s, scanner_of(Default::default(), Default::default()), d.path()));
    re.start();
    re.stop();
    wait_ticks(&re);
    let st = re.get_state();
    assert!(st["settings"]["configs"][0].get("lanes").is_none());
    assert_eq!(st["settings"]["configs"][0]["concurrency"], 5);
}

/// Nodes > Benchmark, "Use N at once": the next automatic job went back to the saved number.
#[test]
fn a_nodes_number_set_by_the_owner_is_every_vehicles_and_stays_until_they_change_it() {
    let t = cars();
    let dir = t._d.path();
    let gpu = format!("{NODE_KEY}@pci:0000:01:00.0");
    let with = |root: &str, lanes: Value| {
        let mut c = car(root, "h265");
        c["lanes"] = lanes;
        c
    };
    let auto = |root: &str, lanes: Value| {
        t.auto.configure(&shared(json!({ "enabled": true, "config": with(root, lanes) }))).unwrap();
        wait_ticks(&t.auto);
    };
    auto("/cars/x", json!([{ "device": GPU, "concurrency": 1 }, { "device": gpu, "concurrency": 2 }]));
    auto("/cars/y", json!([{ "device": NODE_KEY, "concurrency": 3 }]));
    auto("/cars/z", json!([{ "device": GPU, "concurrency": 2 }]));
    t.auto.save_vehicle(&with("/cars/w", json!([{ "device": gpu, "concurrency": 2 }]))).unwrap();
    let before = t.auto.get_state();
    let ids = [gpu.clone(), NODE_KEY.to_string()];
    t.auto.set_node_count(&ids, 6).unwrap();
    let check = |a: &Auto| {
        let st = a.get_state();
        let c = &st["settings"]["configs"];
        assert_eq!((&c[0]["lanes"], &c[0]["concurrency"]), (&json!([{ "device": GPU, "concurrency": 1 }, { "device": gpu, "concurrency": 6 }]), &json!(7)));
        assert_eq!((&c[1]["lanes"], &c[1]["concurrency"]), (&json!([{ "device": NODE_KEY, "concurrency": 6 }]), &json!(6)));
        assert_eq!(c[2], before["settings"]["configs"][2], "a vehicle without the node is left as it is");
        assert_eq!((&st["saved"][0]["lanes"], &st["saved"][0]["concurrency"]), (&json!([{ "device": gpu, "concurrency": 6 }]), &json!(6)));
    };
    check(&t.auto);
    // after a restart too
    let again = Auto::new(opts(Arc::new(FakeService::default()), scanner_of(Default::default(), Default::default()), dir));
    again.start();
    again.stop();
    wait_ticks(&again);
    check(&again);
    // a number the owner sets by hand afterwards wins
    let mine = json!([{ "device": gpu, "concurrency": 4 }]);
    again.set_lanes(&mine, Some("/cars/x")).unwrap();
    assert_eq!(again.get_state()["settings"]["configs"][0]["lanes"], mine);
}

#[test]
fn a_nodes_number_never_makes_the_lanes_more_than_fit() {
    let lanes = json!([{ "device": GPU, "concurrency": 62 }, { "device": NODE_KEY, "concurrency": 1 }]);
    let ids = [NODE_KEY.to_string()];
    let more = lanes_with_count(&lanes, &ids, 8).unwrap();
    assert_eq!(more, json!([{ "device": GPU, "concurrency": 62 }, { "device": NODE_KEY, "concurrency": 2 }]));
    assert!(normalize_lanes(&more).is_ok());
    assert!(lanes_with_count(&lanes, &ids, 1).is_none(), "nothing to change");
    assert!(lanes_with_count(&Value::Null, &ids, 1).is_none());
}

#[test]
fn plan_lanes_gives_own_devices_to_the_local_holder_and_nodes_by_priority() {
    let cars = vec![
        json!({ "sourceRoot": "/a", "lanes": [{ "device": "pci:0000:03:00.0", "concurrency": 2 }, { "device": "node:abcdefabcdef@cpu", "concurrency": 3 }] }),
        json!({ "sourceRoot": "/b", "lanes": [{ "device": "pci:0000:03:00.0", "concurrency": 1 }] }),
    ];
    let devices = vec![json!({ "id": "pci:0000:03:00.0", "kind": "dri" }), json!({ "id": "node:abcdefabcdef@cpu", "kind": "node", "slots": 4, "isDefault": true })];
    let plan = plan_lanes(&cars, &["/a".into(), "/b".into()], Some("/b"), &devices, &json!({}));
    assert_eq!(plan["/b"], vec![json!({ "device": "pci:0000:03:00.0", "concurrency": 1 })]);
    assert_eq!(plan["/a"], vec![json!({ "device": "node:abcdefabcdef@cpu", "concurrency": 3 })]);
    // the node's list puts /b first: /b gets its default device at what it converts now
    let plan = plan_lanes(&cars, &["/a".into(), "/b".into()], Some("/b"), &devices, &json!({ "node:abcdefabcdef": ["/b"] }));
    assert_eq!(plan["/b"], vec![json!({ "device": "pci:0000:03:00.0", "concurrency": 1 }), json!({ "device": "node:abcdefabcdef@cpu", "concurrency": 4 })]);
    assert!(plan["/a"].is_empty());
    let _ = Fail::default();
}

// ---- test/nodePriority.test.js (planning)

const GPU: &str = "pci:0000:03:00.0";
const N2: &str = "node:aaaaaaaaaaaa";
const N3: &str = "node:bbbbbbbbbbbb";
const NODE_KEY: &str = "node:cccccccccccc";

fn pcar(name: &str, lanes: Value) -> Value {
    json!({ "sourceRoot": format!("/cars/{name}"), "destinationRoot": null, "codec": "h265", "profileId": "balanced", "networkMode": "direct", "outputMode": "replace",
        "includedGroups": ["RecentClips"], "replacementConfirmed": true, "concurrency": 2, "verifyMode": "quick", "lanes": lanes })
}

fn roots(r: &[&str]) -> Vec<String> {
    r.iter().map(|x| format!("/cars/{x}")).collect()
}

#[test]
fn planning_a_node_serves_its_first_vehicle_else_helps_and_never_one_that_set_it_off() {
    let devices = vec![json!({ "id": GPU, "kind": "gpu" }), json!({ "id": N2, "kind": "node", "online": true, "slots": 2 }), json!({ "id": N3, "kind": "node", "online": true, "slots": 3 })];
    let a = pcar("a", json!([{ "device": GPU, "concurrency": 2 }, { "device": N2, "concurrency": 2 }]));
    let b = pcar("b", json!([{ "device": GPU, "concurrency": 1 }]));
    let cars = vec![a.clone(), b.clone()];
    let pr = json!({ N2: ["/cars/b"] });
    let plan = plan_lanes(&cars, &roots(&["a", "b"]), Some("/cars/a"), &devices, &pr);
    assert_eq!(plan["/cars/a"], vec![json!({ "device": GPU, "concurrency": 2 })]);
    assert_eq!(plan["/cars/b"], vec![json!({ "device": N2, "concurrency": 2 })]);
    let plan = plan_lanes(&cars, &roots(&["a"]), Some("/cars/a"), &devices, &pr);
    assert_eq!(plan["/cars/a"], vec![json!({ "device": GPU, "concurrency": 2 }), json!({ "device": N2, "concurrency": 2 })]);
    assert!(!plan["/cars/a"].iter().any(|l| l["device"] == N3));
    let plan = plan_lanes(&cars, &roots(&["b"]), None, &[json!({ "id": N2, "kind": "node", "online": false })], &pr);
    assert!(plan["/cars/b"].is_empty());
    let mut off = pcar("a", json!([{ "device": GPU, "concurrency": 2 }]));
    off["nodesOff"] = json!([N2]);
    let b1 = pcar("b", json!([{ "device": N2, "concurrency": 1 }]));
    let plan = plan_lanes(&[off, b1], &roots(&["a", "b"]), Some("/cars/a"), &devices, &json!({ N2: ["/cars/a", "/cars/b"] }));
    assert_eq!(plan["/cars/a"], vec![json!({ "device": GPU, "concurrency": 2 })]);
    assert_eq!(plan["/cars/b"], vec![json!({ "device": N2, "concurrency": 1 })]);
}

#[test]
fn planning_with_a_nodes_devices_the_node_goes_to_one_vehicle_as_a_whole() {
    let ngpu = format!("{NODE_KEY}@pci:0000:01:00.0");
    let ncpu = format!("{NODE_KEY}@cpu");
    let node_gpu = json!({ "id": ngpu, "kind": "node", "isDefault": true, "online": true, "slots": 2 });
    let node_cpu = json!({ "id": ncpu, "kind": "node", "isDefault": false, "online": true, "slots": 0 });
    let devices = vec![json!({ "id": GPU, "kind": "gpu" }), node_gpu.clone(), node_cpu.clone()];
    let a = pcar("a", json!([{ "device": GPU, "concurrency": 2 }, { "device": ngpu, "concurrency": 2 }, { "device": ncpu, "concurrency": 1 }]));
    let b = pcar("b", json!([{ "device": GPU, "concurrency": 1 }]));
    let pr = json!({ NODE_KEY: ["/cars/b"] });
    let plan = plan_lanes(&[a.clone(), b.clone()], &roots(&["a", "b"]), Some("/cars/a"), &devices, &pr);
    assert_eq!(plan["/cars/b"], vec![json!({ "device": ngpu, "concurrency": 2 })]);
    assert_eq!(plan["/cars/a"], vec![json!({ "device": GPU, "concurrency": 2 })]);
    let plan = plan_lanes(&[a.clone(), b.clone()], &roots(&["a"]), Some("/cars/a"), &devices, &pr);
    assert_eq!(plan["/cars/a"], vec![json!({ "device": GPU, "concurrency": 2 }), json!({ "device": ngpu, "concurrency": 2 }), json!({ "device": ncpu, "concurrency": 1 })]);
    let mut off = a.clone();
    off["nodesOff"] = json!([NODE_KEY]);
    let plan = plan_lanes(&[off, b.clone()], &roots(&["a"]), Some("/cars/a"), &devices, &json!({ NODE_KEY: ["/cars/a"] }));
    assert_eq!(plan["/cars/a"], vec![json!({ "device": GPU, "concurrency": 2 })]);
    let old = pcar("old", json!([{ "device": GPU, "concurrency": 1 }, { "device": NODE_KEY, "concurrency": 3 }]));
    let plan = plan_lanes(&[old], &roots(&["old"]), Some("/cars/old"), &devices, &json!({}));
    assert_eq!(plan["/cars/old"], vec![json!({ "device": GPU, "concurrency": 1 }), json!({ "device": ngpu, "concurrency": 3 })]);
    let mut g2 = node_gpu.clone();
    g2["online"] = json!(false);
    let mut c2 = node_cpu.clone();
    c2["online"] = json!(false);
    let plan = plan_lanes(&[a], &roots(&["a"]), Some("/cars/a"), &[json!({ "id": GPU, "kind": "gpu" }), g2, c2], &json!({}));
    assert_eq!(plan["/cars/a"], vec![json!({ "device": GPU, "concurrency": 2 })]);
}

#[test]
fn a_job_that_ends_with_more_after_it_starts_the_next_one_without_waiting_for_the_interval() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let clips = Arc::new(Mutex::new(HashMap::from([("/cars/a".to_string(), 3)])));
    let mut o = AutoOptions::new(s.clone(), scanner_of(clips, Arc::new(Mutex::new(vec![]))), d.path().to_path_buf());
    o.tick_ms = 600_000;
    let auto = Auto::new(o);
    auto.start();
    auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/a", "h265") }))).unwrap();
    let until = |n: usize| {
        let t = std::time::Instant::now();
        while s.started().len() < n && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        s.started().len()
    };
    assert_eq!(until(1), 1);
    // a job that is not this one's, and its own job still running: nothing new
    auto.job_ended("someone-else");
    auto.job_ended("job-1");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.started().len(), 1);
    s.set("job-1", |j| {
        j["state"] = json!("completed");
        j["moreAfter"] = json!("RecentClips/1.mp4");
        j["items"] = json!([{ "state": "skipped", "resultCode": "already-converted", "relativePath": "RecentClips/0.mp4", "sourceBytes": 100, "mtimeMs": 1 }]);
    });
    auto.job_ended("job-1");
    assert_eq!(until(2), 2, "the next job started long before the 10-minute tick");
    let st = auto.get_state();
    assert_eq!(st["status"]["activeJobId"], "job-2");
    assert_eq!(st["status"]["lastNewFiles"], 2, "the folder was checked again before it");
    assert!(auto.is_known(&car("/cars/a", "h265").as_object().map(|m| { let mut m = m.clone(); m.insert("autoConvert".into(), json!(true)); Value::Object(m) }).unwrap(), &json!({ "relativePath": "RecentClips/0.mp4", "sourceBytes": 100, "mtimeMs": 1 })), "the ended job was recorded first");
    auto.stop();
}

#[test]
fn settings_that_cannot_be_saved_are_refused_and_never_used() {
    let t = cars();
    let dir = t._d.path();
    // a vehicle's saved settings: the write fails (its temporary file's name is a folder)
    std::fs::create_dir(dir.join(format!("{SAVED_FILE}.tmp"))).unwrap();
    assert!(t.auto.save_vehicle(&car("/cars/a", "av1")).is_err(), "not answered as saved");
    assert!(t.auto.get_state()["saved"].as_array().unwrap().is_empty(), "nothing kept in memory either");
    std::fs::remove_dir(dir.join(format!("{SAVED_FILE}.tmp"))).unwrap();
    t.auto.save_vehicle(&car("/cars/a", "av1")).unwrap();
    std::fs::create_dir(dir.join(format!("{SAVED_FILE}.tmp"))).unwrap();
    assert!(t.auto.forget_vehicle("/cars/a").is_err());
    assert_eq!(t.auto.get_state()["saved"].as_array().unwrap().len(), 1, "still saved");
    std::fs::remove_dir(dir.join(format!("{SAVED_FILE}.tmp"))).unwrap();
    // the automatic settings: refused, and the converter goes on with the ones it had
    std::fs::create_dir(dir.join(format!("{SETTINGS_FILE}.tmp"))).unwrap();
    assert!(t.auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/c", "h265") }))).is_err());
    let st = t.auto.get_state();
    assert_eq!(st["settings"]["enabled"], false);
    assert!(st["settings"]["configs"].as_array().unwrap().is_empty());
    std::fs::remove_dir(dir.join(format!("{SETTINGS_FILE}.tmp"))).unwrap();
    t.auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/c", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    std::fs::create_dir(dir.join(format!("{SETTINGS_FILE}.tmp"))).unwrap();
    assert!(t.auto.set_concurrency(&json!(5), Some("/cars/c")).is_err());
    assert_eq!(t.auto.get_state()["settings"]["configs"][0]["concurrency"], 2, "the change not saved is not used");
}

/// One vehicle converted in place, over a list of clips and a list of held ones.
fn in_place(dir: &Path, found: Vec<Value>, held: Arc<Mutex<Vec<String>>>, edit: impl FnOnce(&mut AutoOptions)) -> (Arc<Auto>, Arc<FakeService>) {
    let s = Arc::new(FakeService::default());
    let scan: Arc<Scanner> = Arc::new(move |_c: &Value, _a: &AtomicBool, out: &mut dyn FnMut(Value) -> bool| {
        found.iter().all(|d| out(d.clone()));
        Ok(())
    });
    let mut o = opts(s.clone(), scan, dir);
    o.hold_discovered = Some(Arc::new(move |_c: &Value, d: &Value| held.lock().unwrap().iter().any(|h| d["relativePath"] == h.as_str())));
    edit(&mut o);
    (Auto::new(o), s)
}

#[test]
fn held_clips_are_counted_and_convert_once_let_go_and_event_files_alone_start_no_job() {
    let d = tempdir().unwrap();
    let mut c = give_up_config(d.path());
    c.as_object_mut().unwrap().shift_remove("autoConvert");
    let root = c["sourceRoot"].as_str().unwrap().to_string();
    let mut thumb = clip("SentryClips/e/thumb.png", 9);
    thumb["kind"] = json!("asset");
    let held = Arc::new(Mutex::new(vec!["RecentClips/a.mp4".to_string(), "RecentClips/b.mp4".to_string()]));
    let (auto, s) = in_place(d.path(), vec![clip("RecentClips/a.mp4", 1), clip("RecentClips/b.mp4", 1), thumb], held.clone(), |_| {});
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": c })).unwrap();
    let st = auto.check_now();
    assert_eq!(s.started().len(), 0, "{st}");
    assert_eq!(st["status"]["sources"][&root]["heldFiles"], 2);
    assert_eq!(st["status"]["sources"][&root]["lastNewFiles"], 0);
    assert_eq!(st["status"].get("blocked"), None);
    held.lock().unwrap().clear();
    let st = auto.check_now();
    assert_eq!(s.started().len(), 1);
    assert_eq!(st["status"]["sources"][&root]["lastNewFiles"], 2);
    assert_eq!(st["status"]["sources"][&root].get("heldFiles"), None);
}

#[test]
fn a_check_that_cannot_run_says_what_is_in_the_way() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    let (busy, cheap) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
    let (b, ch) = (busy.clone(), cheap.clone());
    let (auto, s) = in_place(d.path(), vec![clip("RecentClips/a.mp4", 1)], Default::default(), |o| {
        o.is_busy = Arc::new(move || b.load(Ordering::SeqCst));
        o.busy_with = Some(Arc::new(|| json!({ "why": "busy", "sourceRoot": "/cars/x", "state": "paused" })));
        o.is_cheap_now = Some(Arc::new(move |_| Some(ch.load(Ordering::SeqCst))));
    });
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": { "follow": "off-peak" }, "config": c })).unwrap();
    assert_eq!(auto.check_now()["status"]["blocked"], json!({ "why": "off-peak" }));
    cheap.store(true, Ordering::SeqCst);
    assert_eq!(auto.check_now()["status"]["blocked"], json!({ "why": "busy", "sourceRoot": "/cars/x", "state": "paused" }));
    assert_eq!(s.started().len(), 0);
    busy.store(false, Ordering::SeqCst);
    assert_eq!(auto.check_now()["status"].get("blocked"), None);
    assert_eq!(s.started().len(), 1);
}

#[test]
fn a_saved_file_is_replaced_whole_and_not_written_again_unchanged() {
    use std::os::unix::fs::MetadataExt;
    let d = tempdir().unwrap();
    let auto = Auto::new(opts(Arc::new(FakeService::default()), Arc::new(|_: &Value, _: &AtomicBool, _: &mut dyn FnMut(Value) -> bool| Ok(())), &d.path().join("new")));
    let dir = d.path().join("new");
    let inode = |name: &str| std::fs::metadata(dir.join(name)).unwrap().ino();
    auto.write_json(STATE_FILE, &json!({ "heldManual": ["a"] })).unwrap();
    let first = inode(STATE_FILE);
    auto.write_json(STATE_FILE, &json!({ "heldManual": ["a"] })).unwrap();
    assert_eq!(inode(STATE_FILE), first, "the same text is not written again");
    auto.write_json(STATE_FILE, &json!({ "heldManual": ["b"] })).unwrap();
    assert_eq!(auto.read_json(STATE_FILE), Some(json!({ "heldManual": ["b"] })));
    std::fs::remove_file(dir.join(STATE_FILE)).unwrap();
    auto.write_json(STATE_FILE, &json!({ "heldManual": ["b"] })).unwrap();
    assert!(dir.join(STATE_FILE).exists(), "a file that went missing is written again");
    // a name that is taken by a folder: the save fails and leaves no temporary file
    std::fs::create_dir_all(dir.join(SETTINGS_FILE).join("taken")).unwrap();
    assert!(auto.write_json(SETTINGS_FILE, &json!({})).is_err());
    assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
}

#[test]
fn damaged_saved_files_are_put_aside_and_the_start_goes_on() {
    let d = tempdir().unwrap();
    std::fs::write(d.path().join(SETTINGS_FILE), "").unwrap();
    std::fs::write(d.path().join(STATE_FILE), "{\"heldMan").unwrap();
    let auto = Auto::new(opts(Arc::new(FakeService::default()), Arc::new(|_: &Value, _: &AtomicBool, _: &mut dyn FnMut(Value) -> bool| Ok(())), d.path()));
    assert_eq!(auto.start()["settings"]["enabled"], json!(false));
    assert_eq!(std::fs::read(d.path().join(format!("{SETTINGS_FILE}.damaged"))).unwrap(), b"");
    assert_eq!(std::fs::read(d.path().join(format!("{STATE_FILE}.damaged"))).unwrap(), b"{\"heldMan");
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": give_up_config(d.path()) })).unwrap();
    assert_eq!(auto.read_json(SETTINGS_FILE).unwrap()["enabled"], json!(true), "saved again as usual");
}

/// Automatic conversion with an hour window (22 to 6), and the hour it is now.
fn with_hours(dir: &Path) -> (Arc<Auto>, Arc<FakeService>, Arc<std::sync::atomic::AtomicI64>) {
    let hour = Arc::new(std::sync::atomic::AtomicI64::new(12));
    let h = hour.clone();
    let (auto, s) = in_place(dir, vec![], Default::default(), |o| o.hour_of = Arc::new(move |_| h.load(Ordering::SeqCst)));
    (auto, s, hour)
}

fn hours(extra: Value) -> Value {
    let mut v = shared(extra);
    v["window"] = json!({ "startHour": 22, "endHour": 6 });
    v["holdManual"] = json!(true);
    v
}

fn add_job(s: &FakeService, id: &str, state: &str, config: Value) {
    s.jobs.lock().unwrap().insert(id.into(), json!({ "id": id, "state": state, "config": config, "items": [] }));
}

#[test]
fn a_job_of_the_owners_held_outside_the_hours_resumes_however_long_its_pause_takes() {
    let d = tempdir().unwrap();
    let (auto, s, hour) = with_hours(d.path());
    add_job(&s, "m1", "encoding", json!({ "sourceRoot": "/manual" }));
    auto.configure(&hours(json!({ "enabled": false }))).unwrap();
    wait_ticks(&auto);
    // its clips in hand take longer than a tick: still encoding, the pause pending
    auto.tick();
    assert_eq!(auto.get_state()["status"]["heldManual"], json!(["m1"]));
    s.set("m1", |j| j["state"] = json!("paused"));
    auto.tick();
    assert_eq!(*s.paused.lock().unwrap(), vec!["m1"]);
    assert!(s.resumed.lock().unwrap().is_empty());
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    auto.tick();
    assert_eq!(*s.resumed.lock().unwrap(), vec!["m1"]);
    // one the owner resumes meanwhile is neither paused again nor resumed
    hour.store(12, Ordering::SeqCst);
    add_job(&s, "m2", "encoding", json!({ "sourceRoot": "/manual" }));
    auto.tick();
    auto.owner_resumed("m2");
    auto.tick();
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    assert_eq!(*s.paused.lock().unwrap(), vec!["m1", "m2"]);
    assert_eq!(*s.resumed.lock().unwrap(), vec!["m1"]);
}

#[test]
fn a_held_job_an_earlier_version_lost_is_held_again_at_the_start() {
    let d = tempdir().unwrap();
    let (auto, s, hour) = with_hours(d.path());
    std::fs::write(d.path().join(SETTINGS_FILE), hours(json!({ "configs": [] })).to_string()).unwrap();
    std::fs::write(d.path().join(STATE_FILE), json!({ "heldManual": [], "handledManual": ["m1", "m2", "m3"], "ownerResumedJobIds": ["m2"] }).to_string()).unwrap();
    for (id, state) in [("m1", "paused"), ("m2", "paused"), ("m3", "encoding")] {
        add_job(&s, id, state, json!({ "sourceRoot": "/manual" }));
    }
    auto.start();
    assert_eq!(auto.get_state()["status"]["heldManual"], json!(["m1"]), "not the one the owner resumed and then paused");
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    assert_eq!(*s.resumed.lock().unwrap(), vec!["m1"]);
    assert!(s.paused.lock().unwrap().is_empty());
}

#[test]
fn a_pause_for_the_hours_lost_to_a_power_cut_is_asked_again_and_the_owners_resume_stands() {
    let d = tempdir().unwrap();
    let (auto, s, hour) = with_hours(d.path());
    let c = give_up_config(d.path());
    std::fs::write(d.path().join(SETTINGS_FILE), hours(json!({ "configs": [c] })).to_string()).unwrap();
    std::fs::write(d.path().join(STATE_FILE), json!({ "pausedForWindowJobIds": ["job-1"] }).to_string()).unwrap();
    add_job(&s, "job-1", "paused", c);
    s.set("job-1", |j| j["recovery"] = json!({ "fromState": "encoding", "action": "retry" }));
    auto.start();
    assert!(s.paused.lock().unwrap().is_empty());
    // recovery went on with the job
    s.set("job-1", |j| j["state"] = json!("encoding"));
    auto.tick();
    assert_eq!(s.paused.lock().unwrap().len(), 1);
    assert_eq!(auto.get_state()["status"]["pausedForWindow"], true);
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    auto.tick();
    assert_eq!(s.resumed.lock().unwrap().len(), 1);
    // the hours end again, and the owner resumes it: it runs until the hours start
    hour.store(12, Ordering::SeqCst);
    auto.tick();
    assert_eq!(s.paused.lock().unwrap().len(), 2);
    auto.owner_resumed("job-1");
    auto.tick();
    assert_eq!(s.paused.lock().unwrap().len(), 2, "not paused again");
    assert_eq!(auto.get_state()["status"]["pausedForWindow"], false);
    assert_eq!(auto.read_json(STATE_FILE).unwrap()["ownerResumedJobIds"], json!(["job-1"]));
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    assert_eq!(auto.read_json(STATE_FILE).unwrap().get("ownerResumedJobIds"), None);
    hour.store(12, Ordering::SeqCst);
    auto.tick();
    assert_eq!(s.paused.lock().unwrap().len(), 3, "paused as usual the next time the hours end");
}

#[test]
fn an_automatic_job_the_owner_paused_stays_paused_when_its_devices_come_back() {
    const NODE: &str = "node:abcdefabcdef@cpu";
    for by_owner in [true, false] {
        let d = tempdir().unwrap();
        let s = Arc::new(FakeService::default());
        let clips = Arc::new(Mutex::new(HashMap::from([("/cars/a".to_string(), 2)])));
        let online = Arc::new(AtomicBool::new(true));
        let on = online.clone();
        let mut o = opts(s.clone(), scanner_of(clips, Default::default()), d.path());
        o.devices = Some(Arc::new(move || Ok(vec![json!({ "id": NODE, "kind": "node", "online": on.load(Ordering::SeqCst), "slots": 3, "isDefault": true })])));
        let auto = Auto::new(o);
        auto.configure(&shared(json!({ "enabled": true, "config": pcar("a", json!([{ "device": NODE, "concurrency": 2 }])) }))).unwrap();
        wait_ticks(&auto);
        auto.tick();
        assert_eq!(s.started().len(), 1);
        if by_owner {
            auto.owner_paused("job-1");
            s.set("job-1", |j| j["state"] = json!("paused"));
        }
        online.store(false, Ordering::SeqCst);
        auto.tick();
        online.store(true, Ordering::SeqCst);
        auto.tick();
        let want: Vec<String> = if by_owner { vec![] } else { vec!["job-1".into()] };
        assert_eq!(*s.paused.lock().unwrap(), want);
        assert_eq!(*s.resumed.lock().unwrap(), want);
    }
}

#[test]
fn an_owners_pause_still_pending_or_pressed_while_the_devices_are_away_is_kept() {
    const NODE: &str = "node:abcdefabcdef@cpu";
    for while_away in [false, true] {
        let d = tempdir().unwrap();
        let s = Arc::new(FakeService::default());
        let clips = Arc::new(Mutex::new(HashMap::from([("/cars/a".to_string(), 2)])));
        let online = Arc::new(AtomicBool::new(true));
        let on = online.clone();
        let mut o = opts(s.clone(), scanner_of(clips, Default::default()), d.path());
        o.devices = Some(Arc::new(move || Ok(vec![json!({ "id": NODE, "kind": "node", "online": on.load(Ordering::SeqCst), "slots": 3, "isDefault": true })])));
        let auto = Auto::new(o);
        auto.configure(&shared(json!({ "enabled": true, "config": pcar("a", json!([{ "device": NODE, "concurrency": 2 }])) }))).unwrap();
        wait_ticks(&auto);
        auto.tick();
        assert_eq!(s.started().len(), 1);
        // (the clips in hand go on: the job never says "paused" here)
        if !while_away {
            auto.owner_paused("job-1");
        }
        online.store(false, Ordering::SeqCst);
        auto.tick();
        if while_away {
            auto.owner_paused("job-1");
            assert_eq!(auto.read_json(STATE_FILE).unwrap()["pausedForDevicesJobIds"], json!([]));
            auto.tick();
        }
        online.store(true, Ordering::SeqCst);
        auto.tick();
        assert_eq!(s.paused.lock().unwrap().len(), usize::from(while_away));
        assert!(s.resumed.lock().unwrap().is_empty(), "only the owner resumes it");
        // once the owner resumed it, its devices going away pause it, and coming back resume it
        auto.owner_resumed("job-1");
        online.store(false, Ordering::SeqCst);
        auto.tick();
        online.store(true, Ordering::SeqCst);
        auto.tick();
        assert_eq!(*s.resumed.lock().unwrap(), vec!["job-1"]);
    }
}

#[test]
fn an_owners_pause_still_pending_when_the_hours_end_is_not_resumed_when_they_start() {
    let d = tempdir().unwrap();
    let (auto, s, hour) = with_hours(d.path());
    let c = give_up_config(d.path());
    std::fs::write(d.path().join(SETTINGS_FILE), hours(json!({ "configs": [c] })).to_string()).unwrap();
    add_job(&s, "job-1", "encoding", c);
    hour.store(23, Ordering::SeqCst);
    auto.start();
    auto.owner_paused("job-1");
    hour.store(12, Ordering::SeqCst);
    auto.tick();
    s.set("job-1", |j| j["state"] = json!("paused"));
    auto.tick();
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    assert!(s.paused.lock().unwrap().is_empty() && s.resumed.lock().unwrap().is_empty());
}

#[test]
fn an_owners_pause_counts_last_also_for_jobs_held_for_the_hours_and_after_a_restart() {
    let d = tempdir().unwrap();
    let (auto, s, hour) = with_hours(d.path());
    let c = give_up_config(d.path());
    std::fs::write(d.path().join(SETTINGS_FILE), hours(json!({ "configs": [c] })).to_string()).unwrap();
    add_job(&s, "job-1", "encoding", c);
    add_job(&s, "m1", "encoding", json!({ "sourceRoot": "/manual" }));
    auto.start();
    assert_eq!(*s.paused.lock().unwrap(), vec!["m1", "job-1"], "held for the hours");
    for id in ["job-1", "m1"] {
        s.set(id, |j| j["state"] = json!("paused"));
        auto.owner_paused(id);
    }
    let saved = auto.read_json(STATE_FILE).unwrap();
    assert_eq!(saved["ownerPausedJobIds"], json!(["job-1", "m1"]));
    assert_eq!((&saved["heldManual"], &saved["pausedForWindowJobIds"]), (&json!([]), &json!([])));
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    assert!(s.resumed.lock().unwrap().is_empty(), "the hours' start does not resume them");
    // the restart loses a pause that still waited: it is asked again, and the hours leave it alone
    for id in ["job-1", "m1"] {
        s.set(id, |j| j["recovery"] = json!({ "fromState": "encoding", "action": "retry" }));
    }
    s.paused.lock().unwrap().clear();
    let mut o = opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path());
    let h = hour.clone();
    o.hour_of = Arc::new(move |_| h.load(Ordering::SeqCst));
    let again = Auto::new(o);
    again.start();
    let mut asked = s.paused.lock().unwrap().clone();
    asked.sort();
    assert_eq!(asked, vec!["job-1", "m1"]);
    hour.store(12, Ordering::SeqCst);
    again.tick();
    hour.store(23, Ordering::SeqCst);
    again.tick();
    assert!(s.resumed.lock().unwrap().is_empty());
    assert_eq!(s.paused.lock().unwrap().len(), 2);
    // the owner's Resume ends it, also after another restart
    again.owner_resumed("job-1");
    again.owner_resumed("m1");
    assert_eq!(again.read_json(STATE_FILE).unwrap().get("ownerPausedJobIds"), None);
}

#[test]
fn a_pause_from_before_a_job_ended_is_over_once_its_failed_clips_run_again() {
    let d = tempdir().unwrap();
    let (auto, s, _) = with_hours(d.path());
    add_job(&s, "m1", "encoding", json!({ "sourceRoot": "/manual" }));
    auto.owner_paused("m1");
    assert_eq!(auto.read_json(STATE_FILE).unwrap()["ownerPausedJobIds"], json!(["m1"]));
    // it ended with the clips in hand, and the owner pressed Retry failed
    auto.forget_pause("m1");
    assert_eq!(auto.read_json(STATE_FILE).unwrap().get("ownerPausedJobIds"), None);
    // a restart does not pause the new run
    let again = Auto::new(opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path()));
    again.start();
    assert!(s.paused.lock().unwrap().is_empty());
}

#[test]
fn a_pause_for_the_devices_lost_to_a_power_cut_is_asked_again() {
    // (recovered at the start, or not yet: its share was still away)
    lost_device_pause(true);
    lost_device_pause(false);
}

fn lost_device_pause(recovered: bool) {
    const NODE: &str = "node:abcdefabcdef@cpu";
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let online = Arc::new(AtomicBool::new(false));
    let on = online.clone();
    let mut o = opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path());
    o.devices = Some(Arc::new(move || Ok(vec![json!({ "id": NODE, "kind": "node", "online": on.load(Ordering::SeqCst), "slots": 3, "isDefault": true })])));
    let mut c = pcar("a", json!([{ "device": NODE, "concurrency": 2 }]));
    std::fs::write(d.path().join(SETTINGS_FILE), shared(json!({ "enabled": true, "configs": [c.clone()] })).to_string()).unwrap();
    std::fs::write(d.path().join(STATE_FILE), json!({ "pausedForDevicesJobIds": ["job-1"] }).to_string()).unwrap();
    c["autoConvert"] = json!(true);
    add_job(&s, "job-1", if recovered { "paused" } else { "encoding" }, c);
    if recovered {
        s.set("job-1", |j| j["recovery"] = json!({ "fromState": "encoding", "action": "retry" }));
    }
    let auto = Auto::new(o);
    auto.start();
    assert_eq!(*s.paused.lock().unwrap(), vec!["job-1"]);
    auto.tick();
    assert!(s.resumed.lock().unwrap().is_empty());
    assert_eq!(auto.read_json(STATE_FILE).unwrap()["pausedForDevicesJobIds"], json!(["job-1"]));
    online.store(true, Ordering::SeqCst);
    auto.tick();
    assert_eq!(*s.resumed.lock().unwrap(), vec!["job-1"]);
    assert_eq!(s.paused.lock().unwrap().len(), 1);
}

#[test]
fn nothing_starts_or_resumes_by_itself_while_a_benchmark_runs() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    std::fs::write(d.path().join(SETTINGS_FILE), hours(json!({ "configs": [c] })).to_string()).unwrap();
    let hour = Arc::new(std::sync::atomic::AtomicI64::new(12));
    let bench = Arc::new(AtomicBool::new(false));
    let (h, b, b2) = (hour.clone(), bench.clone(), bench.clone());
    let (auto, s) = in_place(d.path(), vec![], Default::default(), |o| {
        o.hour_of = Arc::new(move |_| h.load(Ordering::SeqCst));
        o.benchmarking = Arc::new(move || b.load(Ordering::SeqCst));
        o.is_busy = Arc::new(move || b2.load(Ordering::SeqCst));
    });
    add_job(&s, "job-1", "encoding", c);
    add_job(&s, "m1", "encoding", json!({ "sourceRoot": "/manual" }));
    auto.start();
    assert_eq!(s.paused.lock().unwrap().len(), 2);
    for id in ["job-1", "m1"] {
        s.set(id, |j| j["state"] = json!("paused"));
    }
    bench.store(true, Ordering::SeqCst);
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    assert!(s.resumed.lock().unwrap().is_empty());
    bench.store(false, Ordering::SeqCst);
    auto.tick();
    assert_eq!(*s.resumed.lock().unwrap(), vec!["m1", "job-1"]);
}

#[test]
fn a_conversion_the_owner_paused_and_resumes_outside_the_hours_goes_on() {
    let d = tempdir().unwrap();
    let (auto, s, hour) = with_hours(d.path());
    let c = give_up_config(d.path());
    std::fs::write(d.path().join(SETTINGS_FILE), hours(json!({ "configs": [c] })).to_string()).unwrap();
    add_job(&s, "job-1", "encoding", c);
    add_job(&s, "m1", "encoding", json!({ "sourceRoot": "/manual" }));
    hour.store(23, Ordering::SeqCst);
    auto.start();
    for id in ["job-1", "m1"] {
        auto.owner_paused(id);
        s.set(id, |j| j["state"] = json!("paused"));
    }
    hour.store(12, Ordering::SeqCst);
    auto.tick();
    for id in ["job-1", "m1"] {
        s.set(id, |j| j["state"] = json!("encoding"));
        auto.owner_resumed(id);
    }
    auto.tick();
    auto.tick();
    assert!(s.paused.lock().unwrap().is_empty());
    assert_eq!(auto.read_json(STATE_FILE).unwrap()["ownerResumedJobIds"], json!(["job-1", "m1"]));
    // the next time the hours end both are paused as usual
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    hour.store(12, Ordering::SeqCst);
    auto.tick();
    assert_eq!(*s.paused.lock().unwrap(), vec!["m1", "job-1"]);
}

#[test]
fn a_resume_that_fails_when_the_hours_start_is_tried_again() {
    let d = tempdir().unwrap();
    let (auto, s, hour) = with_hours(d.path());
    let c = give_up_config(d.path());
    std::fs::write(d.path().join(SETTINGS_FILE), hours(json!({ "configs": [c] })).to_string()).unwrap();
    add_job(&s, "job-1", "encoding", c);
    add_job(&s, "m1", "encoding", json!({ "sourceRoot": "/manual" }));
    auto.start();
    assert_eq!(*s.paused.lock().unwrap(), vec!["m1", "job-1"]);
    for id in ["job-1", "m1"] {
        s.set(id, |j| j["state"] = json!("paused"));
    }
    *s.failing_resumes.lock().unwrap() = 2;
    hour.store(23, Ordering::SeqCst);
    auto.tick();
    assert!(s.resumed.lock().unwrap().is_empty());
    assert_eq!(auto.get_state()["status"]["heldManual"], json!(["m1"]));
    auto.tick();
    assert_eq!(*s.resumed.lock().unwrap(), vec!["m1", "job-1"]);
    assert_eq!(auto.get_state()["status"]["heldManual"], json!([]));
    for id in ["job-1", "m1"] {
        s.set(id, |j| j["state"] = json!("encoding"));
    }
    auto.tick();
    assert_eq!(s.resumed.lock().unwrap().len(), 2, "once");
}

// ---- paused jobs without a reason on record, why a job is paused, and the long pauses told

/// The state file as build 186 wrote it: the reason cleared before a resume that then failed.
fn state_of_186() -> Value {
    json!({ "pausedForWindowJobIds": [], "pausedForDevicesJobIds": [], "heldManual": [], "handledManual": [] })
}

/// One vehicle's automatic job at rest, with this state file; the clock, the hour and whether a
/// benchmark runs.
struct Paused {
    d: crate::converter::testutil::TempDir,
    s: Arc<FakeService>,
    hour: Arc<std::sync::atomic::AtomicI64>,
    now: Arc<std::sync::atomic::AtomicI64>,
    bench: Arc<AtomicBool>,
    told: Arc<Mutex<Vec<Value>>>,
}

const PAUSED_AT: i64 = 1_000_000;

impl Paused {
    fn new(settings: impl FnOnce(Value) -> Value, state: &str) -> Paused {
        let d = tempdir().unwrap();
        let c = give_up_config(d.path());
        let s = Arc::new(FakeService::default());
        std::fs::write(d.path().join(SETTINGS_FILE), settings(c.clone()).to_string()).unwrap();
        std::fs::write(d.path().join(STATE_FILE), state).unwrap();
        add_job(&s, "job-1", "paused", c);
        s.set("job-1", |j| j["updatedAt"] = json!(PAUSED_AT));
        Paused { d, s, hour: Arc::new(std::sync::atomic::AtomicI64::new(23)), now: Arc::new(std::sync::atomic::AtomicI64::new(PAUSED_AT + 1000)), bench: Default::default(), told: Default::default() }
    }
    fn open(&self) -> Arc<Auto> {
        let none: Arc<Scanner> = Arc::new(|_c: &Value, _a: &AtomicBool, _o: &mut dyn FnMut(Value) -> bool| Ok(()));
        let mut o = opts(self.s.clone(), none, self.d.path());
        let (h, n, b, t) = (self.hour.clone(), self.now.clone(), self.bench.clone(), self.told.clone());
        o.hour_of = Arc::new(move |_| h.load(Ordering::SeqCst));
        o.now = Arc::new(move || n.load(Ordering::SeqCst));
        o.benchmarking = Arc::new(move || b.load(Ordering::SeqCst));
        o.on_paused = Some(Arc::new(move |p: &[Value]| *t.lock().unwrap() = p.to_vec()));
        Auto::new(o)
    }
    fn job(&self, id: &str) -> Value {
        self.s.jobs.lock().unwrap().get(id).unwrap().clone()
    }
    fn why(&self, a: &Auto, id: &str) -> Value {
        a.pause_reason(&self.job(id)).map_or(Value::Null, |p| p["why"].clone())
    }
    fn resumed(&self) -> Vec<String> {
        self.s.resumed.lock().unwrap().clone()
    }
    fn logged(&self) -> usize {
        let root = self.d.path().join("src").to_string_lossy().to_string();
        crate::converter::service::LOGGED.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|l| l.contains("no reason on record") && l.contains(&root)).count()
    }
    fn due(&self) -> bool {
        self.told.lock().unwrap().iter().any(|p| p["due"] == true)
    }
}

fn always(c: Value) -> Value {
    shared(json!({ "enabled": true, "configs": [c] }))
}

#[test]
fn a_job_build_186_left_paused_without_a_reason_goes_on_by_itself() {
    let t = Paused::new(always, &state_of_186().to_string());
    *t.s.failing_resumes.lock().unwrap() = 1;
    t.bench.store(true, Ordering::SeqCst);
    let a = t.open();
    a.start();
    assert!(t.resumed().is_empty());
    assert_eq!(*t.s.failing_resumes.lock().unwrap(), 1, "not during a benchmark");
    assert_eq!(t.why(&a, "job-1"), "benchmark");
    t.bench.store(false, Ordering::SeqCst);
    a.tick();
    assert!(t.resumed().is_empty());
    assert_eq!(a.pause_reason(&t.job("job-1")), Some(json!({ "why": "resume-failed", "since": PAUSED_AT, "code": "ENOSPC" })));
    a.tick();
    assert_eq!(t.resumed(), ["job-1"], "tried again");
    assert_eq!(t.logged(), 1);
    t.s.set("job-1", |j| j["state"] = json!("encoding"));
    a.tick();
    assert_eq!(t.resumed().len(), 1);
    // it loses its reason while the server runs
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    a.tick();
    assert_eq!(t.resumed().len(), 2);
}

#[test]
fn outside_the_hours_a_job_without_a_reason_waits_as_one_held_for_them() {
    let t = Paused::new(|c| hours(json!({ "enabled": true, "configs": [c] })), &state_of_186().to_string());
    t.hour.store(12, Ordering::SeqCst);
    let a = t.open();
    a.start();
    a.tick();
    assert!(t.resumed().is_empty());
    assert_eq!(a.read_json(STATE_FILE).unwrap()["pausedForWindowJobIds"], json!(["job-1"]));
    assert_eq!(t.why(&a, "job-1"), "window");
    t.hour.store(23, Ordering::SeqCst);
    a.tick();
    assert_eq!(t.resumed(), ["job-1"]);
}

#[test]
fn a_job_without_a_reason_is_left_alone_when_someone_is_needed() {
    // the owner's pause, recorded since build 189
    let mut st = state_of_186();
    st["ownerPausedJobIds"] = json!(["job-1"]);
    let t = Paused::new(always, &st.to_string());
    let a = t.open();
    a.start();
    a.tick();
    assert!(t.resumed().is_empty());
    assert_eq!(t.why(&a, "job-1"), "owner");
    // an interrupted save
    let t = Paused::new(always, &state_of_186().to_string());
    t.s.set("job-1", |j| j["recovery"] = json!({ "fromState": "replacing", "phase": "candidate-written", "action": "manual-intervention" }));
    let a = t.open();
    a.start();
    a.tick();
    assert!(t.resumed().is_empty());
    assert_eq!(t.why(&a, "job-1"), "interrupted");
    // its vehicle's automatic conversion is off
    let t = Paused::new(|_| always(car("/cars/other", "h265")), &state_of_186().to_string());
    let a = t.open();
    a.start();
    a.tick();
    assert!(t.resumed().is_empty());
    assert_eq!(t.why(&a, "job-1"), "auto-off");
}

#[test]
fn a_pause_pressed_while_a_job_without_a_reason_is_resumed_wins() {
    let t = Paused::new(always, &state_of_186().to_string());
    t.bench.store(true, Ordering::SeqCst);
    let a = t.open();
    a.start();
    t.bench.store(false, Ordering::SeqCst);
    // (noted, the job service not asked yet)
    assert!(a.owner_pauses("job-1"));
    a.tick();
    assert!(t.resumed().is_empty());
    a.owner_paused("job-1");
    let again = t.open();
    again.start();
    again.tick();
    assert!(t.resumed().is_empty() && t.logged() == 0);
}

#[test]
fn a_damaged_state_file_resumes_nothing_also_after_the_next_start() {
    for state in ["{\"ownerPaus", "null"] {
        let t = Paused::new(always, state);
        let a = t.open();
        a.start();
        a.tick();
        assert!(t.resumed().is_empty(), "the owner may have paused it");
        assert_eq!(t.why(&a, "job-1"), "unknown");
        let a = t.open();
        a.start();
        a.tick();
        assert!(t.resumed().is_empty(), "nor after a restart");
        assert_eq!(a.read_json(STATE_FILE).unwrap()["pauseUnknownJobIds"], json!(["job-1"]));
        // the owner resumes it: from then on it is as any other
        a.owner_resumed("job-1");
        assert_eq!(a.read_json(STATE_FILE).unwrap().get("pauseUnknownJobIds"), None);
        a.tick();
        assert_eq!(t.resumed(), ["job-1"]);
    }
}

#[test]
fn why_the_owners_own_jobs_are_paused_is_told() {
    let t = Paused::new(|c| hours(json!({ "enabled": true, "configs": [c] })), &state_of_186().to_string());
    add_job(&t.s, "m1", "encoding", json!({ "sourceRoot": "/manual" }));
    add_job(&t.s, "m2", "paused", json!({ "sourceRoot": "/manual2" }));
    add_job(&t.s, "m3", "paused_network", json!({ "sourceRoot": "/manual3" }));
    t.hour.store(12, Ordering::SeqCst);
    let a = t.open();
    a.start();
    assert_eq!(t.why(&a, "m1"), Value::Null, "still converting the clips in hand");
    t.s.set("m1", |j| j["state"] = json!("paused"));
    assert_eq!((t.why(&a, "m1"), t.why(&a, "m2"), t.why(&a, "m3")), (json!("window"), json!("owner"), json!("share")));
    a.owner_paused("m1");
    assert_eq!(t.why(&a, "m1"), "owner");
}

#[test]
fn a_job_paused_for_a_day_is_handed_on_once_its_reason_lasts() {
    const DAY: i64 = 24 * 3_600_000;
    // (it needs Resume, so nothing here ends its pause)
    let t = Paused::new(always, &state_of_186().to_string());
    t.s.set("job-1", |j| j["recovery"] = json!({ "fromState": "replacing", "phase": "candidate-written", "action": "manual-intervention" }));
    let a = t.open();
    a.start();
    assert_eq!(t.told.lock().unwrap().len(), 1);
    assert!(!t.due(), "not a day yet");
    t.now.store(PAUSED_AT + DAY, Ordering::SeqCst);
    a.tick();
    assert!(t.due());
    let told = t.told.lock().unwrap()[0].clone();
    assert_eq!((&told["jobId"], &told["since"], &told["why"]), (&json!("job-1"), &json!(PAUSED_AT), &json!("interrupted")));
    // after a restart: once it was looked at for a while
    let a = t.open();
    a.start();
    assert!(!t.due());
    t.now.fetch_add(PAUSE_GRACE_MS, Ordering::SeqCst);
    a.tick();
    assert!(t.due());
    // paused by the owner: theirs
    a.owner_paused("job-1");
    a.tick();
    assert!(!t.due());
    // for the hours alone: never
    let t = Paused::new(|c| hours(json!({ "enabled": true, "configs": [c] })), &state_of_186().to_string());
    t.hour.store(12, Ordering::SeqCst);
    let a = t.open();
    a.start();
    t.now.store(PAUSED_AT + 3 * DAY, Ordering::SeqCst);
    a.tick();
    t.now.fetch_add(PAUSE_GRACE_MS, Ordering::SeqCst);
    a.tick();
    assert_eq!(t.told.lock().unwrap()[0]["why"], "window");
    assert!(!t.due());
    // it runs: no longer paused
    t.s.set("job-1", |j| j["state"] = json!("encoding"));
    t.hour.store(23, Ordering::SeqCst);
    a.tick();
    assert!(t.told.lock().unwrap().is_empty());
}

#[test]
fn a_pause_for_the_devices_says_whether_another_vehicle_has_them() {
    const NODE: &str = "node:abcdefabcdef@cpu";
    let lanes = json!([{ "device": NODE, "concurrency": 2 }]);
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let clips = Arc::new(Mutex::new(HashMap::from([("/cars/a".to_string(), 2)])));
    let (online, first) = (Arc::new(AtomicBool::new(true)), Arc::new(Mutex::new(json!({}))));
    let (on, f) = (online.clone(), first.clone());
    let mut o = opts(s.clone(), scanner_of(clips.clone(), Default::default()), d.path());
    o.devices = Some(Arc::new(move || Ok(vec![json!({ "id": NODE, "kind": "node", "online": on.load(Ordering::SeqCst), "slots": 3, "isDefault": true })])));
    o.node_priorities = Some(Arc::new(move || f.lock().unwrap().clone()));
    let auto = Auto::new(o);
    for name in ["a", "b"] {
        auto.configure(&shared(json!({ "enabled": true, "config": pcar(name, lanes.clone()) }))).unwrap();
    }
    assert_eq!(s.started().len(), 1);
    let why = || {
        s.set("job-1", |j| j["state"] = json!("paused"));
        let job = s.jobs.lock().unwrap()["job-1"].clone();
        auto.pause_reason(&job).map_or(Value::Null, |p| p["why"].clone())
    };
    online.store(false, Ordering::SeqCst);
    auto.tick();
    assert_eq!(*s.paused.lock().unwrap(), vec!["job-1"]);
    assert_eq!(why(), "devices");
    // the node is back, and converts the other vehicle first
    online.store(true, Ordering::SeqCst);
    *first.lock().unwrap() = json!({ "node:abcdefabcdef": ["/cars/b"] });
    clips.lock().unwrap().insert("/cars/b".into(), 2);
    auto.check_now();
    assert!(s.resumed.lock().unwrap().is_empty());
    assert_eq!(why(), "vehicle");
}

#[test]
fn the_log_says_once_why_a_job_stays_paused_goes_on_or_could_not() {
    let t = Paused::new(|c| hours(json!({ "enabled": true, "configs": [c] })), &json!({ "pausedForWindowJobIds": ["job-1"] }).to_string());
    let root = t.d.path().join("src").to_string_lossy().to_string();
    let lines = || -> Vec<String> {
        crate::converter::service::LOGGED.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|l| l.contains(&root)).map(|l| l.split_once(" (job 1) ").map_or(l.clone(), |(_, what)| what.to_string())).collect()
    };
    t.hour.store(12, Ordering::SeqCst);
    let a = t.open();
    a.start();
    a.tick();
    a.tick();
    let said = lines();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("is still paused since ") && said[0].ends_with(" UTC: outside its hours"), "{said:?}");
    // the hours begin, and the resume fails at first
    *t.s.failing_resumes.lock().unwrap() = 2;
    t.hour.store(23, Ordering::SeqCst);
    for _ in 0..3 {
        a.tick();
    }
    assert_eq!(t.resumed(), ["job-1"]);
    t.s.set("job-1", |j| j["state"] = json!("encoding"));
    a.tick();
    // they end: said once it is at rest
    t.hour.store(12, Ordering::SeqCst);
    a.tick();
    assert_eq!(lines().len(), 3, "asked for, not at rest yet: {:?}", lines());
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    a.tick();
    a.tick();
    a.owner_resumed("job-1");
    assert_eq!(lines()[1..], ["could not be resumed (ENOSPC); it is tried again", "goes on: its hours began", "paused: outside its hours", "goes on: someone resumed it"]);
}

#[test]
fn a_job_paused_for_its_devices_says_so_before_the_record_of_it_is_kept() {
    let t = Paused::new(always, &state_of_186().to_string());
    t.s.set("job-1", |j| j["state"] = json!("encoding"));
    let a = t.open();
    a.start();
    // (the job service pauses it before automatic conversion has noted why)
    a.o.rests.pausing("job-1", Some("devices"));
    let mut job = t.job("job-1");
    job["state"] = json!("paused");
    a.job_moved(&job);
    a.job_moved(&job);
    let root = t.d.path().join("src").to_string_lossy().to_string();
    let said: Vec<String> = crate::converter::service::LOGGED.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|l| l.contains(&root)).cloned().collect();
    assert_eq!(said, [format!("[CONVERTER] The automatic conversion of {root} (job 1) paused: none of its devices is available")]);
}
