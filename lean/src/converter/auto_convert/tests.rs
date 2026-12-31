//! test/autoGiveUp.test.js, test/autoPerVehicle.test.js and the automatic
//! parts of test/lanes.test.js, over a stand-in job service and scanner.

use super::*;
use crate::converter::service::{Fail, SResult};
use crate::converter::testutil::tempdir;
use std::collections::HashMap;
#[path = "speed_tests.rs"]
mod speed_tests;

impl Auto {
    pub(crate) fn start(self: &Arc<Self>) -> Value {
        self.start_standalone()
    }
}

#[test]
fn folder_scope_startup_health_loads_both_active_and_saved_vehicle_selections() {
    let temp = tempdir().unwrap();
    let active = json!({"sourceRoot":"/cars/active","includedGroups":["SentryClips"],"keepRecent":{"days":30,"zone":"UTC"}});
    let saved = json!({"sourceRoot":"/cars/saved","includedGroups":["RecentClips"],"keepRecent":{"days":7,"zone":"America/New_York"}});
    std::fs::write(temp.path().join(SETTINGS_FILE), json!({"enabled":true,"config":active}).to_string()).unwrap();
    std::fs::write(temp.path().join(SAVED_FILE), json!([saved]).to_string()).unwrap();
    assert_eq!(stored_folder_configs(temp.path()), vec![active, saved]);
}

#[derive(Default)]
struct FakeService {
    validate_manifest: bool,
    jobs: Mutex<IndexMap<String, Value>>,
    started: Mutex<Vec<Value>>,
    paused: Mutex<Vec<String>>,
    resumed: Mutex<Vec<String>>,
    lanes: Mutex<Vec<(String, Value)>>,
    fixed_id: Option<String>,
    start_error: Mutex<Option<String>>,
    preview_active: AtomicBool,
    /// resume answers RECOVERY_IN_PROGRESS (the job is still in its startup recovery)
    recovering: AtomicBool,
    start_attempts: std::sync::atomic::AtomicUsize,
    /// the service's live job list, as the real one gives it (folder and flag at the top)
    live: Mutex<Option<Vec<Value>>>,
    /// how many resumes fail first (the job's file could not be written)
    failing_resumes: Mutex<usize>,
    /// how often a job was asked for with its clips
    gets: Mutex<usize>,
    /// how many of those fail first
    failing_gets: Mutex<usize>,
    /// the errors the next reads without the clips fail with, the last first
    failing_heads: Mutex<Vec<&'static str>>,
}

impl AutoService for FakeService {
    fn start(&self, c: &Value) -> SResult<String> {
        self.start_attempts.fetch_add(1, Ordering::SeqCst);
        if let Some(code) = self.start_error.lock().unwrap().as_deref() {
            return Err(Fail::code(code));
        }
        if self.validate_manifest {
            crate::converter::jobstore::normalize_manifest(&json!({"schemaVersion":1,"id":"generated-check","state":"discovering","revision":0,
                "config":c,"items":[],"summary":null,"counters":crate::converter::contracts::create_empty_counters()})).map_err(Fail::from)?;
        }
        let mut st = self.started.lock().unwrap();
        let id = self.fixed_id.clone().unwrap_or_else(|| format!("job-{}", st.len() + 1));
        st.push(json!({ "id": id, "sourceRoot": c["sourceRoot"], "codec": c["codec"], "auto": c["autoConvert"], "lanes": c.get("lanes") }));
        self.jobs.lock().unwrap().insert(id.clone(), json!({ "id": id, "state": "encoding", "config": c, "items": [] }));
        Ok(id)
    }
    fn get(&self, id: &str) -> SResult<Value> {
        *self.gets.lock().unwrap() += 1;
        {
            let mut left = self.failing_gets.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                return Err(Fail::code("MANIFEST_READ_FAILED"));
            }
        }
        Ok(self.jobs.lock().unwrap().get(id).cloned().unwrap_or(Value::Null))
    }
    fn head(&self, id: &str) -> SResult<Value> {
        if let Some(code) = self.failing_heads.lock().unwrap().pop() {
            return Err(Fail::code(code));
        }
        let mut job = self.jobs.lock().unwrap().get(id).cloned().unwrap_or(Value::Null);
        if let Some(m) = job.as_object_mut() {
            m.shift_remove("items");
        }
        Ok(job)
    }
    fn list(&self) -> SResult<Vec<Value>> {
        Ok(self.jobs.lock().unwrap().values().cloned().collect())
    }
    fn live_jobs(&self) -> Option<Vec<Value>> {
        self.live.lock().unwrap().clone()
    }
    fn pause(&self, id: &str) -> SResult<Value> {
        self.paused.lock().unwrap().push(id.into());
        Ok(json!({}))
    }
    fn resume(&self, id: &str) -> SResult<Value> {
        if self.preview_active.load(Ordering::SeqCst) {
            return Err(Fail::code("JOB_ACTIVE"));
        }
        if self.recovering.load(Ordering::SeqCst) {
            return Err(Fail::code("RECOVERY_IN_PROGRESS"));
        }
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

fn tested_config() -> Value {
    json!({"verifyMode":"quick","networkMode":"auto","concurrency":14,"sourceRoot":"/generated/sourceRoot","destinationRoot":null,
        "codec":"h265","profileId":"aggressive","keepOffTarget":true,"outputMode":"replace",
        "includedGroups":["SavedClips","SentryClips","RecentClips"],"groupOrder":["SavedClips","SentryClips","RecentClips"],
        "replacementConfirmed":true,"lanes":[{"device":"pci:0000:0d:00.0","concurrency":8},{"device":"pci:0000:01:00.0","concurrency":6}],
        "keepRecent":{"days":30,"zone":"America/New_York"},"deviceSettingsSource":"test"})
}

fn old_generated_clip(rel: &str) -> Value {
    let mut d=clip(rel,100); d["timestampKey"]=json!("2020-01-01_00-00-00"); d["kind"]=json!("video"); d["group"]=json!("RecentClips"); d
}

fn tested_options(service: Arc<FakeService>, scanner: Arc<Scanner>, dir: &Path) -> AutoOptions {
    let mut o=opts(service,scanner,dir);
    o.devices=Some(Arc::new(||Ok(vec![json!({"id":"pci:0000:0d:00.0"}),json!({"id":"pci:0000:01:00.0"})])));
    o
}

#[test]
fn manifest_tested_settings_migrate_and_dispatch_without_ui_metadata() {
    let d=tempdir().unwrap();
    let c=tested_config();
    let settings=json!({"enabled":true,"intervalMinutes":1440,"window":null,"holdManual":false,"keepRunning":false,"openAtLogin":false,
        "configs":[c],"schedule":{"kind":"daily","hour":6,"zone":"America/New_York"},"catchUp":true});
    std::fs::write(d.path().join(SETTINGS_FILE),settings.to_string()).unwrap();
    std::fs::write(d.path().join(SAVED_FILE),json!([c]).to_string()).unwrap();
    std::fs::write(d.path().join(STATE_FILE),json!({"catchUp":{"/generated/sourceRoot":{"since":1}}}).to_string()).unwrap();
    let service=Arc::new(FakeService{validate_manifest:true,..Default::default()});
    let auto=Auto::new(tested_options(service.clone(),Arc::new(|_,_,out|{out(old_generated_clip("RecentClips/old.mp4"));Ok(())}),d.path()));
    auto.start();
    assert_eq!(service.started().len(),1,"{:?}",auto.get_state());
    let job=service.get("job-1").unwrap();
    assert_eq!(job["config"]["concurrency"],14,"14 is within the 1..64 concurrency range");
    assert!(job["config"].get("deviceSettingsSource").is_none());
    assert_eq!(auto.get_state()["settings"]["configs"][0]["deviceSettingsSource"],"test","UI still identifies tested lanes");
    for file in [SETTINGS_FILE,SAVED_FILE] {
        let disk:Value=serde_json::from_slice(&std::fs::read(d.path().join(file)).unwrap()).unwrap();
        let configs=if file==SETTINGS_FILE {&disk["configs"]} else {&disk};
        assert!(configs[0].get("deviceSettingsSource").is_none(),"{file}");
        assert_eq!(configs[0]["lanes"],c["lanes"]);
    }
    assert_eq!(auto.get_state()["status"]["checking"],false);
}

#[test]
fn manifest_automatic_sweep_stops_at_one_batch_on_a_779239_item_source() {
    let d=tempdir().unwrap();
    let visited=Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen=visited.clone();
    let scanner:Arc<Scanner>=Arc::new(move|_,_,out|{
        for n in 0..779_239 {
            seen.fetch_add(1,Ordering::SeqCst);
            if !out(old_generated_clip(&format!("RecentClips/{n}.mp4"))) {break;}
        }
        Ok(())
    });
    let auto=Auto::new(opts(Arc::new(FakeService::default()),scanner,d.path()));
    assert_eq!(auto.sweep(&tested_config(), false).unwrap().0,40_000);
    assert_eq!(visited.load(Ordering::SeqCst),40_000);

    // A legacy separate-folder index still needs the copy check beyond this batch.
    let mut c = tested_config();
    c["outputMode"] = json!("separate");
    c["destinationRoot"] = json!(d.path().join("out"));
    let key = setup_key(&c);
    let file = d.path().join(format!("index-{key}.json"));
    std::fs::write(&file, json!({"v": INDEX_VERSION, "refusals": REFUSALS, "files": {}}).to_string()).unwrap();
    assert_eq!(auto.sweep(&c, false).unwrap().0, 40_000);
    assert!(auto.lock().indexes[&key].copies_due);
    let stored: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert!(stored.get("copies").is_none());
}

#[test]
fn manifest_rejected_start_clears_checking_logs_reason_and_retries() {
    let d=tempdir().unwrap();
    let service=Arc::new(FakeService{validate_manifest:true,..Default::default()});
    let auto=Auto::new(tested_options(service.clone(),Arc::new(|_,_,out|{out(old_generated_clip("RecentClips/old.mp4"));Ok(())}),d.path()));
    let mut c=tested_config(); c.as_object_mut().unwrap().remove("deviceSettingsSource");
    c["unexpectedGeneratedField"]=json!("never log this value");
    auto.configure(&json!({"enabled":true,"catchUp":true,"config":c})).unwrap();
    assert_eq!(auto.get_state()["status"]["checking"],false);
    assert_eq!(auto.get_state()["status"]["sources"]["/generated/sourceRoot"]["error"],"INVALID_MANIFEST");
    assert!(crate::converter::service::LOGGED.lock().unwrap().iter().any(|l|l.contains("/generated/sourceRoot")&&l.contains("unexpectedGeneratedField")&&l.contains("field is not allowed")&&!l.contains("never log this value")));
    assert!(auto.lock().catch_up_retry.contains_key("/generated/sourceRoot"));
    auto.lock().settings["configs"][0].as_object_mut().unwrap().remove("unexpectedGeneratedField");
    auto.check_now();
    assert_eq!(service.started().len(),1);
    assert_eq!(auto.get_state()["status"]["checking"],false);
}

#[test]
fn speed_test_legacy_manual_lanes_are_user_chosen_and_persist() {
    let d = tempdir().unwrap();
    let service = Arc::new(FakeService::default());
    let scanner: Arc<Scanner> = Arc::new(|_, _, _| Ok(()));
    let auto = Auto::new(opts(service.clone(), scanner.clone(), d.path()));
    let config = json!({"sourceRoot":"/generated", "codec":"h265", "profileId":"aggressive",
        "concurrency":6, "lanes":[{"device":"pci:0000:01:00.0","concurrency":2},{"device":"pci:0000:02:00.0","concurrency":4}]});
    std::fs::write(d.path().join(SAVED_FILE), json!([config]).to_string()).unwrap();
    auto.start();
    assert_eq!(auto.get_state()["status"]["speedTests"]["/generated"]["settingsSource"], "user", "legacy disabled setups have no speed-test metadata yet");
    auto.save_vehicle(&config).unwrap();
    assert_eq!(auto.get_state()["status"]["speedTests"]["/generated"]["settingsSource"], "user");
    let again = Auto::new(opts(service, scanner, d.path()));
    again.start();
    assert_eq!(again.get_state()["status"]["speedTests"]["/generated"]["settingsSource"], "user");
    assert_eq!(again.get_state()["saved"][0]["lanes"], config["lanes"]);
}

fn give_up_config(dir: &Path) -> Value {
    json!({ "sourceRoot": dir.join("src"), "destinationRoot": null, "codec": "h265", "profileId": "balanced", "networkMode": "direct", "outputMode": "replace",
      "includedGroups": ["RecentClips"], "groupOrder": ["SavedClips", "SentryClips", "RecentClips"], "replacementConfirmed": true, "concurrency": 2, "verifyMode": "quick", "autoConvert": true })
}

#[test]
fn split_share_build_36_give_ups_convert_on_the_next_automatic_run() {
    use crate::converter::{contracts, jobstore, runtime::{Converter, RuntimeOptions}};
    use std::{fs, process::Command};

    let base = tempdir().unwrap();
    let root = base.path().join("footage");
    let event = "SentryClips/2020-01-01_00-15-00";
    let dir = root.join(event);
    fs::create_dir_all(&dir).unwrap();
    let fixture = base.path().join("generated.mp4");
    let ff = Command::new("ffmpeg").args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x96:rate=25",
        "-frames:v", "48", "-c:v", "libx264", "-qp", "0", "-bf", "0", "-bsf:v", "filter_units=remove_types=6", "-use_editlist", "0"])
        .arg(&fixture).output().unwrap();
    assert!(ff.status.success(), "{}", String::from_utf8_lossy(&ff.stderr));
    let config = json!({"sourceRoot":root, "destinationRoot":null, "outputMode":"replace", "replacementConfirmed":true, "codec":"h265",
        "profileId":"balanced", "keepOffTarget":true, "verifyMode":"quick", "networkMode":"direct",
        "includedGroups":["SentryClips"], "concurrency":1, "autoConvert":true, "lanes":[{"device":"cpu","concurrency":1}]});
    let mut gave_up = Map::new();
    let mut items = Vec::new();
    let mut readers = Vec::new();
    for minute in 0..11 {
        let name = format!("2020-01-01_00-{minute:02}-00-front.mp4");
        let source = dir.join(&name);
        fs::copy(&fixture, &source).unwrap();
        readers.push(fs::File::open(&source).unwrap());
        let st = fs::metadata(&source).unwrap();
        let rel = format!("{event}/{name}");
        let mtime = jobstore::mtime_ms(&st);
        items.push(json!({"id":format!("item-{:06}", minute + 1), "state":"failed", "kind":"video", "group":"SentryClips",
            "eventId":"2020-01-01_00-15-00", "camera":"front", "relativePath":rel, "sourcePath":source,
            "sourceBytes":st.len(), "mtimeMs":mtime, "timestampKey":format!("2020-01-01_00-{minute:02}-00"),
            "attempts":1, "resultCode":"unsafe-owned-path", "failure":{"code":"unsafe-owned-path","retryable":false}}));
        // Exhausted unsafe-path retries in either older revision have no reason field.
        gave_up.insert(rel, json!([st.len(), mtime, if minute % 2 == 0 { 11 } else { 12 }]));
    }
    let data = base.path().join("data");
    let tmp = base.path().join("tmp");
    fs::create_dir(&tmp).unwrap();
    let open = || {
        let mut opts = RuntimeOptions::new(data.clone(), tmp.clone(), "ffmpeg", "ffprobe");
        opts.auto_timer = false;
        Converter::open(opts).unwrap()
    };
    fs::create_dir_all(&data).unwrap();
    let old = open();
    let counters = contracts::create_empty_counters();
    let previous = old.store.create(json!({"config":config,"state":"completed","discoveryComplete":true,
        "counters":counters,"summary":contracts::serialize_summary(&counters),"items":items}).as_object().unwrap()).unwrap();
    old.shutdown();
    drop(old);
    let auto = data.join("converter-auto");
    fs::create_dir_all(&auto).unwrap();
    let index = auto.join(format!("index-{}.json", setup_key(&config)));
    fs::write(&index, json!({"v":2,"gaveUp":gave_up}).to_string()).unwrap();
    fs::write(auto.join("settings.json"), json!({"enabled":true,"configs":[config],"catchUp":true,"intervalMinutes":60}).to_string()).unwrap();

    let runtime = open();
    runtime.start().unwrap();
    runtime.auto.tick();
    let status = runtime.auto.get_state();
    let id = status["status"]["lastJobId"].as_str().expect("the next sweep must dispatch the Build 36 give-ups");
    assert_ne!(id, previous.id());
    let job = runtime.service.when_idle(id).unwrap();
    assert_eq!(job["items"].as_array().unwrap().len(), 11);
    for item in job["items"].as_array().unwrap() {
        assert_eq!(item["resultCode"], "converted", "{item}");
        assert!(fs::metadata(item["sourcePath"].as_str().unwrap()).unwrap().len() < fs::metadata(&fixture).unwrap().len());
    }
    runtime.auto.tick();
    let saved: Value = serde_json::from_slice(&fs::read(index).unwrap()).unwrap();
    assert_eq!(saved["files"].as_object().unwrap().len(), 11);
    assert!(saved["gaveUp"].as_object().unwrap().is_empty());
    if std::env::var_os("S6_TEST_FUSE_SHARE").is_some_and(|mount| dir.starts_with(mount)) {
        let hidden = fs::read_dir(&dir).unwrap().map(Result::unwrap)
            .filter(|entry| entry.file_name().as_encoded_bytes().starts_with(b".fuse_hidden")).count();
        assert_eq!(hidden, 11, "all eleven old clips still belong to their readers");
    }
    let original = fs::read(&fixture).unwrap();
    for mut reader in readers {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut bytes).unwrap();
        assert_eq!(bytes, original, "a reader of the replaced clip retains the original bytes");
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 11);
    runtime.shutdown();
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
fn a_jobs_clips_are_read_once_at_its_end_not_at_every_tick() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    let (auto, s) = give_up_setup(d.path(), json!({ "id": "a1", "state": "encoding", "config": c, "items": [] }));
    auto.tick();
    s.set("a1", |j| {
        j["state"] = json!("paused");
        j["recovery"] = json!({ "action": "manual-intervention" });
    });
    auto.tick();
    assert_eq!(*s.gets.lock().unwrap(), 0);
    s.set("a1", |j| {
        j["state"] = json!("completed");
        j["items"] = json!([{ "state": "skipped", "resultCode": "already-converted", "relativePath": "RecentClips/a.mp4", "sourceBytes": 100, "mtimeMs": 5 }]);
    });
    // its clips cannot be read: it is recorded at a later tick, not forgotten
    *s.failing_gets.lock().unwrap() = 1;
    auto.tick();
    let active = || auto.get_state()["status"]["active"].as_object().unwrap().len();
    assert_eq!(active(), 1);
    assert!(!auto.is_known(&c, &clip("RecentClips/a.mp4", 100)));
    auto.tick();
    assert_eq!(active(), 0);
    assert!(auto.is_known(&c, &clip("RecentClips/a.mp4", 100)));
    auto.tick();
    assert_eq!(*s.gets.lock().unwrap(), 2);
}

#[test]
fn a_job_that_cannot_be_read_now_stays_and_one_that_is_gone_goes() {
    for (code, stays) in [("MANIFEST_READ_FAILED", 1), ("EIO", 1), ("JOB_NOT_FOUND", 0), ("CORRUPT_MANIFEST", 0)] {
        let d = tempdir().unwrap();
        let c = give_up_config(d.path());
        let (auto, s) = give_up_setup(d.path(), json!({ "id": "a1", "state": "encoding", "config": c, "items": [] }));
        let active = || auto.get_state()["status"]["active"].as_object().unwrap().len();
        assert_eq!(active(), 1);
        s.failing_heads.lock().unwrap().push(code);
        auto.tick();
        assert!(s.failing_heads.lock().unwrap().is_empty(), "{code}: it was asked for");
        assert_eq!(active(), stays, "{code}");
        // (a job held for the hours whose resume failed: kept for another try)
        s.failing_heads.lock().unwrap().push(code);
        assert_eq!(auto.still_paused("a1"), stays == 1, "{code}");
    }
}

#[test]
fn partial_sweep_still_finds_work_and_retries_missing_copies() {
    use std::fs;
    let d = tempdir().unwrap();
    let mut c = give_up_config(d.path());
    c["outputMode"] = json!("separate");
    c["destinationRoot"] = json!(d.path().join("out"));
    let root = d.path().join("src");
    fs::create_dir_all(root.join("RecentClips")).unwrap();
    let first = "RecentClips/2026-10-20_07-44-10-front.mp4";
    let old = "RecentClips/2026-10-20_07-45-10-front.mp4";
    fs::write(root.join(first), b"new").unwrap();
    fs::write(root.join(old), b"old").unwrap();
    let meta = fs::metadata(root.join(old)).unwrap();
    let key = setup_key(&c);
    let index = d.path().join(format!("index-{key}.json"));
    fs::write(&index, json!({"v": INDEX_VERSION, "refusals": REFUSALS,
        "files": {(old): [meta.len(), crate::converter::jobstore::mtime_ms(&meta)]}}).to_string()).unwrap();
    let service = Arc::new(FakeService::default());
    let mut o = opts(service.clone(), real_scanner(), d.path());
    o.light_checks = true;
    o.already_converted = Arc::new(|_| Some(true));
    let dir = root.clone();
    // The directory was already listed. Lose the second stat just this once.
    let once = AtomicBool::new(true);
    o.hold_discovered = Some(Arc::new(move |_, file| {
        if file["relativePath"] == first && once.swap(false, Ordering::SeqCst) {
            fs::rename(dir.join(old), dir.join("away")).unwrap();
        }
        false
    }));
    let auto = Auto::new(o);
    assert_eq!(auto.sweep(&c, false), Ok((1, 0)), "readable clips still go to a job");
    assert!(auto.lock().indexes[&key].copies_due, "a partial scan cannot finish the legacy check");
    assert!(!auto.checked.lock().unwrap().contains_key(&key));
    let stored: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
    assert!(stored.get("copies").is_none());
    let source = c["sourceRoot"].as_str().unwrap();
    let id = service.start(&c).unwrap();
    service.set(&id, |j| j["state"] = json!("completed"));
    {
        let mut s = auto.lock();
        s.settings["configs"] = json!([c]);
        Auto::start_catch_up(&mut s, source, 1_000);
        s.status["active"][source] = json!({"jobId":id});
    }
    auto.follow_active_jobs(true, false).unwrap();
    assert!(auto.lock().catch_up_retry.contains_key(source), "finishing readable work still leaves a delayed retry");
    fs::rename(root.join("away"), root.join(old)).unwrap();
    assert_eq!(auto.sweep(&c, false), Ok((2, 0)), "also copy the older, already encoded clip");
    assert!(!auto.lock().indexes[&key].copies_due);
    assert!(auto.checked.lock().unwrap().contains_key(&key));
}

#[test]
fn partial_sweep_still_retries_an_empty_catch_up_without_spinning() {
    use std::fs;
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    let root = c["sourceRoot"].as_str().unwrap();
    let dir = Path::new(root).join("RecentClips");
    fs::create_dir_all(dir.join("z")).unwrap();
    fs::write(dir.join("2026-10-20_07-44-10-front.mp4"), b"held").unwrap();
    let mut o = opts(Arc::new(FakeService::default()), real_scanner(), d.path());
    o.light_checks = true;
    o.now = Arc::new(|| 1_000);
    o.hold_discovered = Some(Arc::new(move |_, _| {
        fs::rename(dir.join("z"), dir.join("away")).unwrap();
        true
    }));
    let auto = Auto::new(o);
    {
        let mut s = auto.lock();
        s.settings["enabled"] = json!(true);
        s.settings["configs"] = json!([c]);
        s.status["round"] = json!([root]);
        Auto::start_catch_up(&mut s, root, 1_000);
    }
    auto.sweep_round(None);
    assert!(Auto::in_catch_up(&auto.lock(), root));
    assert!(!auto.checked.lock().unwrap().contains_key(&setup_key(&c)));
    auto.retry_stranded(1_001);
    assert_eq!(auto.lock().status["round"], json!([]));
    auto.retry_stranded(1_000 + 15 * MIN);
    assert_eq!(auto.lock().status["round"], json!([root]));
}

#[test]
fn unchanged_folders_are_taken_from_the_index_and_every_sixth_check_looks_at_every_file() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    let root = d.path().join("src/RecentClips");
    std::fs::create_dir_all(&root).unwrap();
    let file = |n: usize| root.join(format!("2026-10-20_07-44-1{n}-front.mp4"));
    let mut o = opts(Arc::new(FakeService::default()), real_scanner(), d.path());
    o.light_checks = true;
    // (every clip is older than two hours)
    o.now = Arc::new(|| 4_000_000_000_000);
    let auto = Auto::new(o);
    let check = || auto.sweep(&c, false).map(|(new, _)| new);
    let converted = |n: usize| {
        let m = std::fs::metadata(file(n)).unwrap();
        let rel = format!("RecentClips/{}", file(n).file_name().unwrap().to_string_lossy());
        Auto::remember(auto.lock().indexes.get_mut(&setup_key(&c)).unwrap(), &rel, json!(m.len()), crate::converter::jobstore::normalize::num(crate::converter::jobstore::mtime_ms(&m)));
    };
    for n in 0..3 {
        std::fs::write(file(n), b"x").unwrap();
    }
    assert_eq!(check(), Ok(3), "the first looks at every file");
    (0..3).for_each(converted);
    assert_eq!(check(), Ok(0));
    std::fs::write(file(3), b"x").unwrap();
    assert_eq!(check(), Ok(1), "a clip that came");
    assert_eq!(check(), Ok(1), "and is still to be converted");
    converted(3);
    assert_eq!(check(), Ok(0));
    // rewritten in place: its folder's time stays
    std::fs::write(file(0), b"longer").unwrap();
    assert_eq!(check(), Ok(0), "the fifth light check");
    assert_eq!(check(), Ok(1), "every sixth looks at every file");
    assert_eq!(check(), Ok(1), "found again until it is converted");
    // the owner asks: every file is looked at
    converted(0);
    assert_eq!(check(), Ok(0));
    std::fs::write(file(1), b"longer").unwrap();
    assert_eq!(check(), Ok(0));
    auto.start_again(&c);
    assert_eq!(check(), Ok(1));
    // a check that fails leaves nothing to go by
    let kept = || auto.checked.lock().unwrap().contains_key(&setup_key(&c));
    assert!(kept());
    std::fs::rename(d.path().join("src"), d.path().join("away")).unwrap();
    assert!(check().is_err());
    assert!(!kept());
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
fn manifest_failed_job_remembers_finished_clips_and_keeps_unfinished_work_eligible() {
    let d=tempdir().unwrap();
    let c=give_up_config(d.path());
    let path=d.path().join("converted.mp4");
    std::fs::write(&path,b"generated converted file").unwrap();
    let (auto,s)=give_up_setup(d.path(),json!({"id":"manifest-job","state":"encoding","config":c,"items":[]}));
    s.set("manifest-job",|j|{
        j["state"]=json!("failed");
        j["failure"]=json!({"code":"invalid-manifest","retryable":false});
        j["moreAfter"]=json!("SentryClips/generated/thumb.png");
        j["items"]=json!([
            {"state":"completed","relativePath":"RecentClips/converted.mp4","sourcePath":path,"sourceBytes":100,"mtimeMs":5},
            {"state":"skipped","resultCode":"already-converted","relativePath":"RecentClips/known.mp4","sourceBytes":100,"mtimeMs":5},
            {"state":"skipped","resultCode":"no-savings","relativePath":"RecentClips/kept.mp4","sourceBytes":100,"mtimeMs":5},
            {"state":"failed","relativePath":"RecentClips/failed.mp4","sourceBytes":100,"mtimeMs":5},
            {"state":"processing","relativePath":"RecentClips/processing.mp4","sourceBytes":100,"mtimeMs":5},
            {"state":"queued","resultCode":"gpu-memory-retry","encoder":"hevc_nvenc","relativePath":"RecentClips/retry.mp4","sourceBytes":100,"mtimeMs":5},
            {"state":"skipped","resultCode":"auto-deferred","relativePath":"RecentClips/young.mp4","sourceBytes":100,"mtimeMs":5}
        ]);
    });
    auto.tick();
    let st=std::fs::metadata(&path).unwrap();
    assert!(auto.is_known(&c,&json!({"relativePath":"RecentClips/converted.mp4","sourceBytes":st.len(),"mtimeMs":crate::converter::jobstore::normalize::num(crate::converter::jobstore::mtime_ms(&st))})));
    for name in ["known","kept"] {assert!(auto.is_known(&c,&clip(&format!("RecentClips/{name}.mp4"),100)));}
    for name in ["failed","processing","retry","young"] {assert!(!auto.is_known(&c,&clip(&format!("RecentClips/{name}.mp4"),100)),"{name}");}
    let saved:Value=serde_json::from_slice(&std::fs::read(d.path().join(format!("index-{}.json",setup_key(&c)))).unwrap()).unwrap();
    assert_eq!(saved["failures"]["RecentClips/failed.mp4"],1);
    assert!(saved["failures"].get("RecentClips/processing.mp4").is_none());
}

#[test]
fn manifest_failed_catch_up_can_check_now_before_the_next_schedule() {
    let t0=utc_ms(2026,11,21,10);
    let (t,_)=sched_off_peak(t0,false);
    t.auto.configure(&shared(json!({"enabled":true,"window":{"follow":"off-peak"},"schedule":nightly(),"catchUp":true,"config":car("/cars/a","h265")}))).unwrap();
    t.s.set("job-1",|j|{j["state"]=json!("failed");j["failure"]=json!({"code":"invalid-manifest","retryable":false});j["moreAfter"]=json!("SentryClips/generated/thumb.png");});
    t.auto.tick();
    assert_eq!(t.s.started().len(),1);
    t.auto.check_now();
    assert_eq!(t.s.started().len(),2);
    assert!(t.s.resumed.lock().unwrap().is_empty(),"a fresh job, not resume of the nonretryable failed one");
    let next=t.s.get("job-2").unwrap();
    assert!(next["config"].get("resumeAfter").is_none(),"failed batches must rescan before moreAfter too");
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
fn turning_a_vehicle_off_pauses_its_job_and_the_next_one_gets_the_devices() {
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
    // Removing the source asks the current job to pause. Its device
    // remains occupied until the clips already in progress have drained.
    assert_eq!(*s.paused.lock().unwrap(), ["job-1"]);
    assert!(s.lanes.lock().unwrap().is_empty());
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

fn young_setup(dir: &Path, key: Option<&str>) -> (Arc<Auto>, Value, Arc<std::sync::atomic::AtomicI64>) {
    let now = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let key = key.map(str::to_string);
    let scanner: Arc<Scanner> = Arc::new(move |_c: &Value, _a: &AtomicBool, out: &mut dyn FnMut(Value) -> bool| {
        let mut d = json!({ "relativePath": "RecentClips/2026-11-20_10-00-00-front.mp4", "sourceBytes": 100, "mtimeMs": 1, "camera": "front" });
        if let Some(k) = &key {
            d["timestampKey"] = json!(k);
        }
        out(d);
        Ok(())
    });
    let mut o = opts(Arc::new(FakeService::default()), scanner, dir);
    let n = now.clone();
    o.now = Arc::new(move || n.load(std::sync::atomic::Ordering::SeqCst));
    let c = json!({ "sourceRoot": dir.join("src"), "autoConvert": true, "keepRecent": { "days": 7, "zone": "UTC" } });
    (Auto::new(o), c, now)
}

fn at_ms(y: i32, mo: u32, d: u32) -> i64 {
    chrono::NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp() * 1000
}

const YOUNG_CLIP: &str = "RecentClips/2026-11-20_10-00-00-front.mp4";

fn young_d() -> Value {
    json!({ "relativePath": YOUNG_CLIP, "sourceBytes": 100, "mtimeMs": 1, "timestampKey": "2026-11-20_10-00-00", "camera": "front" })
}

#[test]
fn young_clip_is_deferred_then_converted_once_old() {
    let d = tempdir().unwrap();
    let (auto, c, now) = young_setup(d.path(), Some("2026-11-20_10-00-00"));
    now.store(at_ms(2026, 11, 21), std::sync::atomic::Ordering::SeqCst);
    assert!(auto.is_known(&c, &young_d()));
    assert_eq!(auto.sweep(&c, false).unwrap().0, 0);
    let s = auto.lock();
    let ix = s.indexes.get(&setup_key(&c)).expect("sweep loaded the index");
    assert!(!ix.files.contains_key(YOUNG_CLIP) && !ix.gave_up.contains_key(YOUNG_CLIP));
    drop(s);
    now.store(at_ms(2026, 11, 28), std::sync::atomic::Ordering::SeqCst);
    assert!(!auto.is_known(&c, &young_d()));
    assert_eq!(auto.sweep(&c, false).unwrap().0, 1);
}

#[test]
fn manual_jobs_ignore_keep_recent() {
    let d = tempdir().unwrap();
    let (auto, mut c, now) = young_setup(d.path(), Some("2026-11-20_10-00-00"));
    c.as_object_mut().unwrap().remove("autoConvert");
    now.store(at_ms(2026, 11, 21), std::sync::atomic::Ordering::SeqCst);
    assert!(!auto.is_known(&c, &young_d()));
}

#[test]
fn unknown_date_is_left_alone() {
    let d = tempdir().unwrap();
    let (auto, c, now) = young_setup(d.path(), None);
    now.store(at_ms(2026, 11, 21), std::sync::atomic::Ordering::SeqCst);
    let no_key = json!({ "relativePath": "RecentClips/x.mp4", "sourceBytes": 100, "mtimeMs": 1 });
    assert!(auto.is_known(&c, &no_key));
    assert_eq!(auto.sweep(&c, false).unwrap().0, 0);
    let mut plain = c.clone();
    plain.as_object_mut().unwrap().remove("keepRecent");
    assert!(!auto.is_known(&plain, &no_key));
}

#[test]
fn configured_young_clip_does_not_become_pending_or_start_a_job() {
    let d = tempdir().unwrap();
    let service = Arc::new(FakeService::default());
    let scanner: Arc<Scanner> = Arc::new(|_, _, out| { out(young_d()); Ok(()) });
    let mut o = opts(service.clone(), scanner, d.path());
    o.now = Arc::new(|| at_ms(2026, 11, 21));
    let auto = Auto::new(o);
    let mut c = car("/cars/a", "h265");
    c["keepRecent"] = json!({ "days": 30, "zone": "UTC" });
    auto.configure(&shared(json!({ "enabled": true, "config": c, "catchUp": true }))).unwrap();
    wait_ticks(&auto);
    auto.tick();
    let state = auto.get_state();
    assert!(state["settings"]["configs"][0].get("autoConvert").is_none());
    assert_eq!(state["status"]["sources"]["/cars/a"]["lastNewFiles"], 0);
    assert!(state["status"]["pending"].get("/cars/a").is_none());
    assert!(state["status"].get("catchUp").is_none());
    assert!(service.started().is_empty());
    let s = auto.lock();
    let ix = s.indexes.get(&setup_key(&c)).unwrap();
    assert!(ix.files.is_empty() && ix.gave_up.is_empty());
}

#[test]
fn discovery_uses_current_vehicle_rules_for_an_older_auto_job() {
    for group_off in [false, true] {
        let t = cars();
        let mut c = car("/cars/a", "h265");
        t.auto.configure(&shared(json!({ "enabled": true, "config": c }))).unwrap();
        wait_ticks(&t.auto);
        let mut old = c.clone();
        old["autoConvert"] = json!(true);
        let mut clip = young_d();
        clip["group"] = json!("RecentClips");
        // An unknown date is protected by any keep window, independent of the wall clock.
        clip.as_object_mut().unwrap().remove("timestampKey");
        assert!(!t.auto.is_known(&old, &clip));
        if group_off { c["includedGroups"] = json!(["SavedClips"]); }
        else { c["keepRecent"] = json!({ "days": 60, "zone": "UTC" }); }
        t.auto.configure(&shared(json!({ "enabled": true, "config": c }))).unwrap();
        wait_ticks(&t.auto);
        assert!(t.auto.is_known(&old, &clip), "current rules must gate discovery; group_off={group_off}");
        old.as_object_mut().unwrap().remove("autoConvert");
        assert!(!t.auto.is_known(&old, &clip), "manual jobs ignore automatic eligibility");
    }
}

#[test]
fn preview_blocked_window_resume_is_retried_next_tick() {
    let t = cars();
    t.auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    t.auto.tick();
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    t.auto.set_entry("/cars/a", "pausedForWindow", true);
    t.s.preview_active.store(true, Ordering::SeqCst);
    t.auto.tick();
    assert_eq!(t.auto.get_state()["status"]["active"]["/cars/a"]["pausedForWindow"], true);
    assert!(t.s.resumed.lock().unwrap().is_empty());
    t.s.preview_active.store(false, Ordering::SeqCst);
    t.auto.tick();
    assert_eq!(t.auto.get_state()["status"]["active"]["/cars/a"]["pausedForWindow"], false);
    assert_eq!(*t.s.resumed.lock().unwrap(), vec!["job-1"]);
}

#[test]
fn preview_blocked_manual_resume_is_retried_next_tick() {
    let t = cars();
    t.s.jobs.lock().unwrap().insert("manual".into(), json!({ "id": "manual", "state": "paused", "config": {} }));
    t.auto.lock().status["heldManual"] = json!(["manual"]);
    t.s.preview_active.store(true, Ordering::SeqCst);
    t.auto.tick();
    assert_eq!(t.auto.get_state()["status"]["heldManual"], json!(["manual"]));
    assert!(t.s.resumed.lock().unwrap().is_empty());
    t.s.preview_active.store(false, Ordering::SeqCst);
    t.auto.tick();
    assert_eq!(t.auto.get_state()["status"]["heldManual"], json!([]));
    assert_eq!(*t.s.resumed.lock().unwrap(), vec!["manual"]);
}

#[test]
fn clips_in_no_clip_folder_wait_unless_the_setup_names_other() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let auto = Auto::new(opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path()));
    let mut config = car(d.path().to_str().unwrap(), "h265");
    config["includedGroups"] = json!(["SavedClips", "SentryClips"]);
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": config })).unwrap();
    wait_ticks(&auto);
    let mut job = config.clone();
    job["autoConvert"] = json!(true);
    let mut imported = clip("Imported/2026-01-02_13-49-16/2026-01-02_13-38-41-back.mp4", 100);
    imported["group"] = Value::Null;
    let mut saved = clip("SavedClips/2026-10-19_10-00-00/2026-10-19_09-59-00-front.mp4", 100);
    saved["group"] = json!("SavedClips");
    assert!(auto.is_known(&job, &imported), "Other is not in the setup: the import waits");
    assert!(!auto.is_known(&job, &saved));
    config["includedGroups"] = json!(["SavedClips", "SentryClips", "OtherClips"]);
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": config })).unwrap();
    assert!(!auto.is_known(&job, &imported));
}

#[test]
fn real_preview_lease_preserves_auto_and_manual_resume_ownership() {
    use crate::converter::runtime::{Converter, RuntimeOptions};
    for automatic in [true, false] {
        let d = tempdir().unwrap();
        let root = d.path().join("footage");
        std::fs::create_dir(&root).unwrap();
        let mut options = RuntimeOptions::new(d.path().into(), d.path().into(), "ffmpeg", "ffprobe");
        options.auto_timer = false;
        let c = Converter::open(options).unwrap();
        let mut cfg = car(root.to_str().unwrap(), "h265");
        if automatic { cfg["autoConvert"] = json!(true); }
        let job = c.store.create(json!({"state":"paused", "items":[], "config":cfg, "discoveryComplete":true}).as_object().unwrap()).unwrap();
        c.service.pause(job.id()).unwrap(); // load the real service's parked runtime
        {
            let mut s = c.auto.lock();
            if automatic {
                s.settings["enabled"] = json!(true);
                s.settings["configs"] = json!([cfg]);
                s.status["active"][root.to_str().unwrap()] = json!({"jobId":job.id(), "pausedForWindow":true});
            } else { s.status["heldManual"] = json!([job.id()]); }
        }
        let lease = c.try_preview().unwrap().expect("a parked job permits a preview");
        c.auto.tick();
        assert_eq!(c.service.get(job.id()).unwrap()["state"], "paused");
        let st = c.auto.get_state()["status"].clone();
        if automatic { assert_eq!(st["active"][root.to_str().unwrap()]["pausedForWindow"], true); }
        else { assert_eq!(st["heldManual"], json!([job.id()])); }
        drop(lease);
        c.auto.tick();
        let st = c.auto.get_state()["status"].clone();
        if automatic { assert_eq!(st["active"][root.to_str().unwrap()]["pausedForWindow"], false); }
        else { assert_eq!(st["heldManual"], json!([])); }
        assert_eq!(c.service.when_idle(job.id()).unwrap()["state"], "completed");
        c.shutdown();
    }
}

fn stored_config(t: &Cars, root: &str) -> Value {
    t.auto.get_state()["settings"]["configs"].as_array().unwrap().iter().find(|c| c["sourceRoot"] == root).cloned().unwrap()
}

#[test]
fn original_save_keeps_keep_recent() {
    let t = cars();
    let mut first = car("/cars/a", "h265");
    first["keepRecent"] = json!({ "days": 30, "zone": "UTC" });
    t.auto.configure(&shared(json!({ "enabled": true, "config": first }))).unwrap();
    wait_ticks(&t.auto);
    t.auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/a", "av1") }))).unwrap();
    wait_ticks(&t.auto);
    let c = stored_config(&t, "/cars/a");
    assert_eq!(c["codec"], "av1");
    assert_eq!(c["keepRecent"]["days"], 30);
}

#[test]
fn null_keep_recent_removes_it() {
    let t = cars();
    let mut first = car("/cars/a", "h265");
    first["keepRecent"] = json!({ "days": 30, "zone": "UTC" });
    t.auto.configure(&shared(json!({ "enabled": true, "config": first }))).unwrap();
    wait_ticks(&t.auto);
    let mut off = car("/cars/a", "h265");
    off["keepRecent"] = Value::Null;
    t.auto.configure(&shared(json!({ "enabled": true, "config": off }))).unwrap();
    wait_ticks(&t.auto);
    assert!(stored_config(&t, "/cars/a").get("keepRecent").is_none());
}

#[test]
fn saved_but_not_automatic_vehicle_keeps_keep_recent_too() {
    let t = cars();
    let mut first = car("/cars/a", "h265");
    first["keepRecent"] = json!({ "days": 7, "zone": "UTC" });
    t.auto.save_vehicle(&first).unwrap();
    t.auto.save_vehicle(&car("/cars/a", "av1")).unwrap();
    let saved = t.auto.lock().saved.clone();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["codec"], "av1");
    assert_eq!(saved[0]["keepRecent"]["days"], 7);
    let mut off = car("/cars/a", "av1");
    off["keepRecent"] = Value::Null;
    t.auto.save_vehicle(&off).unwrap();
    assert!(t.auto.lock().saved[0].get("keepRecent").is_none());
}

// ---- calendar schedules

fn utc_ms(y: i32, mo: u32, d: u32, h: u32) -> i64 {
    chrono::NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(h, 0, 0).unwrap().and_utc().timestamp() * 1000
}

fn nightly() -> Value {
    json!({ "kind": "daily", "hour": 2, "zone": "UTC" })
}

struct Sched {
    d: crate::converter::testutil::TempDir,
    auto: Arc<Auto>,
    s: Arc<FakeService>,
    now: Arc<std::sync::atomic::AtomicI64>,
    scans: Arc<std::sync::atomic::AtomicUsize>,
}

impl Sched {
    fn at(&self, ms: i64) {
        self.now.store(ms, std::sync::atomic::Ordering::SeqCst);
    }
    fn scans(&self) -> usize {
        self.scans.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn status(&self, k: &str) -> Value {
        self.auto.get_state()["status"][k].clone()
    }
    fn settings(&self) -> Value {
        self.auto.get_state()["settings"].clone()
    }
}

/// A store in `d` whose clock reads `now`; each vehicle folder holds 2 new clips, and every scan is counted.
fn sched_in(d: crate::converter::testutil::TempDir, now: i64) -> Sched {
    sched_with(d, now, |_| {})
}

/// sched_in, with the options changed by `tweak` before the store is made.
fn sched_with(d: crate::converter::testutil::TempDir, now: i64, tweak: impl FnOnce(&mut AutoOptions)) -> Sched {
    let s = Arc::new(FakeService::default());
    let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = scans.clone();
    let scanner: Arc<Scanner> = Arc::new(move |_c: &Value, _a: &AtomicBool, out: &mut dyn FnMut(Value) -> bool| {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        for i in 0..2 {
            out(json!({ "relativePath": format!("RecentClips/{i}.mp4"), "sourceBytes": 100, "mtimeMs": 1 }));
        }
        Ok(())
    });
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(now));
    let mut o = opts(s.clone(), scanner, d.path());
    let c = clock.clone();
    o.now = Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst));
    o.hour_of = Arc::new(|ms| (ms / 3_600_000).rem_euclid(24));
    tweak(&mut o);
    let auto = Auto::new(o);
    Sched { d, auto, s, now: clock, scans }
}

fn sched(now: i64) -> Sched {
    sched_in(tempdir().unwrap(), now)
}

fn nightly_without_catch_up(t: &Sched) {
    t.auto.configure(&shared(json!({ "enabled": true, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false }))).unwrap();
    wait_ticks(&t.auto);
}

fn no_schedule(settings: &Value) -> bool {
    settings.get("schedule").is_none_or(Value::is_null)
}

#[test]
fn daily_schedule_sets_next_check() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    assert_eq!(t.status("nextCheckAt"), json!(utc_ms(2026, 11, 22, 2)));
    assert!(t.s.started().is_empty());
    let st = t.settings();
    assert_eq!(st["schedule"], nightly());
    assert_eq!(st["catchUp"], false);
    assert_eq!(st["intervalMinutes"], 1440, "Original's dropdown reads every 24 hours");
    assert_eq!(st["window"], Value::Null);
}

#[test]
fn due_check_runs_then_moves_to_next_slot() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    t.at(utc_ms(2026, 11, 22, 2));
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1);
    assert_eq!(t.status("nextCheckAt"), json!(utc_ms(2026, 11, 23, 2)));
    assert_eq!(t.status("lastCheckAt"), json!(utc_ms(2026, 11, 22, 2)));
}

#[test]
fn one_catch_up_after_downtime() {
    let now = utc_ms(2026, 11, 21, 10);
    let d = tempdir().unwrap();
    let settings = json!({ "enabled": true, "intervalMinutes": 1440, "window": null, "holdManual": false, "keepRunning": false, "openAtLogin": false,
        "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false });
    std::fs::write(d.path().join("settings.json"), settings.to_string()).unwrap();
    std::fs::write(d.path().join("state.json"), json!({ "lastCheckAt": now - 3 * 86_400_000 }).to_string()).unwrap();
    let t = sched_in(d, now);
    t.auto.start();
    t.auto.tick();
    assert_eq!(t.scans(), 1, "one catch-up round, not one per missed night");
    assert_eq!(t.s.started().len(), 1);
    t.s.set("job-1", |j| j["state"] = json!("completed"));
    t.auto.tick();
    t.auto.tick();
    assert_eq!(t.scans(), 1);
    assert_eq!(t.s.started().len(), 1);
    assert_eq!(t.status("nextCheckAt"), json!(utc_ms(2026, 11, 22, 2)));
    t.auto.stop();
}

#[test]
fn no_catch_up_when_nothing_was_missed() {
    let now = utc_ms(2026, 11, 21, 10);
    let d = tempdir().unwrap();
    let settings = json!({ "enabled": true, "intervalMinutes": 1440, "window": null, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false });
    std::fs::write(d.path().join("settings.json"), settings.to_string()).unwrap();
    std::fs::write(d.path().join("state.json"), json!({ "lastCheckAt": utc_ms(2026, 11, 21, 2) }).to_string()).unwrap();
    let t = sched_in(d, now);
    t.auto.start();
    t.auto.tick();
    assert_eq!(t.scans(), 0);
    assert_eq!(t.status("nextCheckAt"), json!(utc_ms(2026, 11, 22, 2)));
    assert_eq!(t.status("lastCheckAt"), json!(utc_ms(2026, 11, 21, 2)));
    t.auto.stop();
}

#[test]
fn a_scheduled_check_is_remembered_across_a_restart() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    t.at(utc_ms(2026, 11, 22, 2));
    t.auto.tick();
    t.s.set("job-1", |j| j["state"] = json!("completed"));
    t.auto.tick();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(t.d.path().join("state.json")).unwrap()).unwrap();
    assert_eq!(saved["lastCheckAt"], json!(utc_ms(2026, 11, 22, 2)));
    // back an hour later: nothing missed, so no check until the next night
    let again = sched_in(t.d, utc_ms(2026, 11, 22, 3));
    again.auto.start();
    again.auto.tick();
    assert_eq!(again.scans(), 0);
    assert_eq!(again.status("nextCheckAt"), json!(utc_ms(2026, 11, 23, 2)));
    again.auto.stop();
}

#[test]
fn original_save_keeps_calendar() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    t.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 1440, "window": null, "config": car("/cars/a", "av1") }))).unwrap();
    wait_ticks(&t.auto);
    let st = t.settings();
    assert_eq!(st["schedule"], nightly());
    assert_eq!(st["catchUp"], false, "Original doesn't send the catch-up switch either");
    assert_eq!(st["configs"][0]["codec"], "av1");
    assert_eq!(t.status("nextCheckAt"), json!(utc_ms(2026, 11, 22, 2)));
    assert!(t.s.started().is_empty());
}

#[test]
fn original_save_keeps_calendar_with_off_peak() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    let off_peak = json!({ "follow": "off-peak" });
    t.auto.configure(&shared(json!({ "enabled": true, "window": off_peak, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.settings()["window"], off_peak);
    assert_eq!(t.settings()["intervalMinutes"], 1440);
    t.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 1440, "window": off_peak, "config": car("/cars/a", "av1") }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.settings()["schedule"], nightly());
    assert_eq!(t.settings()["window"], off_peak);
    // a different window from Original replaces the calendar
    t.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 1440, "window": null, "config": car("/cars/a", "av1") }))).unwrap();
    wait_ticks(&t.auto);
    assert!(no_schedule(&t.settings()));
}

#[test]
fn original_save_vehicle_keeps_calendar() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    t.auto.save_vehicle(&car("/cars/a", "av1")).unwrap();
    wait_ticks(&t.auto);
    let st = t.settings();
    assert_eq!(st["schedule"], nightly());
    assert_eq!(st["configs"][0]["codec"], "av1");
    assert!(t.s.started().is_empty());
}

#[test]
fn original_interval_change_clears_calendar() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    t.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    let st = t.settings();
    assert!(no_schedule(&st));
    assert_eq!(st["intervalMinutes"], 60);
}

#[test]
fn null_schedule_clears_calendar() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    t.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 1440, "window": null, "schedule": null, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    assert!(no_schedule(&t.settings()));
    assert_eq!(t.settings()["intervalMinutes"], 1440);
}

#[test]
fn asap_is_interval_60() {
    let now = utc_ms(2026, 11, 21, 10);
    let t = sched(now);
    t.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 60, "schedule": null, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.s.started().len(), 1, "saving checks at once, as today");
    assert_eq!(t.status("nextCheckAt"), json!(now + 60 * 60_000));
    assert!(no_schedule(&t.settings()));
}

#[test]
fn save_without_catch_up_does_not_tick_now() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    assert!(t.s.started().is_empty());
    assert_eq!(t.scans(), 0);
    // the next timer tick (still before 02:00) doesn't check the new vehicle either
    t.at(utc_ms(2026, 11, 21, 10) + 30_000);
    t.auto.tick();
    assert_eq!(t.scans(), 0);
    assert!(t.s.started().is_empty());
}

#[test]
fn a_bad_schedule_is_refused() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    let bad = json!({ "kind": "monthly", "day": 31, "hour": 2, "zone": "UTC" });
    let e = t.auto.configure(&shared(json!({ "enabled": true, "configs": [car("/cars/a", "h265")], "schedule": bad }))).unwrap_err();
    assert_eq!(e, "INVALID_AUTO_SCHEDULE");
}

fn saved_state(t: &Sched) -> Value {
    serde_json::from_str(&std::fs::read_to_string(t.d.path().join("state.json")).unwrap()).unwrap()
}

fn two_nightly_cars(t: &Sched) {
    t.auto.configure(&shared(json!({ "enabled": true, "configs": [car("/cars/a", "h265"), car("/cars/b", "h265")], "schedule": nightly(), "catchUp": false }))).unwrap();
    wait_ticks(&t.auto);
}

#[test]
fn a_check_now_cut_short_by_a_restart_checks_again() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    two_nightly_cars(&t);
    t.auto.check_now();
    assert_eq!(t.s.started().len(), 1, "one job at a time: /cars/b waits");
    assert!(saved_state(&t)["nextCheckAt"].as_i64().unwrap() <= utc_ms(2026, 11, 21, 10), "saved as due while /cars/b has no job");
    let again = sched_in(t.d, utc_ms(2026, 11, 21, 11));
    again.auto.start();
    assert_eq!(again.scans(), 2, "both vehicles checked again");
    again.auto.stop();
}

#[test]
fn a_round_saves_its_next_time_once_its_jobs_are_done() {
    let t = sched(utc_ms(2026, 11, 22, 2));
    two_nightly_cars(&t);
    t.auto.check_now();
    t.s.set("job-1", |j| j["state"] = json!("completed"));
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2);
    assert_eq!(saved_state(&t)["nextCheckAt"], json!(utc_ms(2026, 11, 22, 2)), "a running job may still have a next part");
    t.s.set("job-2", |j| j["state"] = json!("completed"));
    t.auto.tick();
    let st = saved_state(&t);
    assert_eq!((st["lastCheckAt"].clone(), st["nextCheckAt"].clone()), (json!(utc_ms(2026, 11, 22, 2)), json!(utc_ms(2026, 11, 23, 2))));
    assert_eq!(st["schedule"], nightly());
}

#[test]
fn changing_the_schedule_mid_round_keeps_the_round_due() {
    let t = sched(utc_ms(2026, 11, 22, 2));
    two_nightly_cars(&t);
    t.auto.check_now();
    let weekly = json!({ "kind": "weekly", "weekday": 3, "hour": 2, "zone": "UTC" });
    t.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 1440, "schedule": weekly, "config": car("/cars/a", "h265") }))).unwrap();
    assert!(saved_state(&t)["nextCheckAt"].as_i64().unwrap() <= utc_ms(2026, 11, 22, 2));
    assert_eq!(t.status("nextCheckAt"), json!(utc_ms(2026, 11, 25, 2)));
}

#[test]
fn a_next_part_waiting_outside_the_window_survives_a_restart() {
    let t = sched(utc_ms(2026, 11, 22, 2));
    let window = json!({ "startHour": 1, "endHour": 5 });
    t.auto.configure(&shared(json!({ "enabled": true, "window": window, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false }))).unwrap();
    t.auto.check_now();
    assert_eq!(t.s.started().len(), 1);
    t.at(utc_ms(2026, 11, 22, 6));
    t.s.set("job-1", |j| {
        j["state"] = json!("completed");
        j["moreAfter"] = json!("RecentClips/1.mp4");
    });
    t.auto.tick();
    assert!(saved_state(&t)["nextCheckAt"].as_i64().unwrap() <= utc_ms(2026, 11, 22, 6));
    let again = sched_in(t.d, utc_ms(2026, 11, 22, 7));
    again.auto.start();
    assert_eq!(again.status("nextCheckAt"), json!(utc_ms(2026, 11, 22, 7)), "due: the next part goes once the window opens");
    again.auto.stop();
}

#[test]
fn turned_off_over_a_scheduled_time_then_on_waits_for_the_next() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    nightly_without_catch_up(&t);
    t.auto.configure(&shared(json!({ "enabled": false, "intervalMinutes": 1440, "removeSource": "/cars/a" }))).unwrap();
    let again = sched_in(t.d, utc_ms(2026, 11, 22, 3));
    again.auto.start();
    again.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 1440, "config": car("/cars/a", "h265") }))).unwrap();
    again.auto.tick();
    assert_eq!(again.scans(), 0);
    assert_eq!(again.status("nextCheckAt"), json!(utc_ms(2026, 11, 23, 2)));
    again.auto.stop();
}

#[test]
fn times_saved_for_another_schedule_are_ignored() {
    let now = utc_ms(2026, 11, 21, 10);
    let d = tempdir().unwrap();
    let settings = json!({ "enabled": true, "intervalMinutes": 1440, "window": null, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false });
    std::fs::write(d.path().join("settings.json"), settings.to_string()).unwrap();
    let monthly = json!({ "kind": "monthly", "day": 1, "hour": 2, "zone": "UTC" });
    std::fs::write(d.path().join("state.json"), json!({ "lastCheckAt": now - 3 * 86_400_000, "nextCheckAt": utc_ms(2026, 12, 1, 2), "schedule": monthly }).to_string()).unwrap();
    let t = sched_in(d, now);
    t.auto.start();
    assert_eq!(t.scans(), 0);
    assert_eq!(t.status("nextCheckAt"), json!(utc_ms(2026, 11, 22, 2)));
    t.auto.stop();
}

#[test]
fn a_round_owed_after_a_restart_stays_due_when_the_schedule_changes() {
    let t = sched(utc_ms(2026, 11, 22, 2));
    let window = json!({ "startHour": 1, "endHour": 5 });
    t.auto.configure(&shared(json!({ "enabled": true, "window": window, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false }))).unwrap();
    t.auto.check_now();
    let again = sched_in(t.d, utc_ms(2026, 11, 22, 7));
    again.auto.start();
    let weekly = json!({ "kind": "weekly", "weekday": 3, "hour": 2, "zone": "UTC" });
    again.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 1440, "window": window, "schedule": weekly, "config": car("/cars/a", "h265") }))).unwrap();
    assert_eq!(again.status("nextCheckAt"), json!(utc_ms(2026, 11, 22, 7)), "still owed: it runs once the window opens");
    again.at(utc_ms(2026, 11, 23, 1));
    again.auto.tick();
    assert_eq!(again.scans(), 1);
    assert_eq!(again.status("nextCheckAt"), json!(utc_ms(2026, 11, 25, 2)));
    again.auto.stop();
}

// ---- the catch-up run

fn in_catch_up(t: &Sched, root: &str) -> bool {
    t.status("catchUp").get(root).is_some()
}

/// A store whose off-peak plan reads `cheap` (true: the cheapest rate is in force now).
fn sched_off_peak(now: i64, cheap: bool) -> (Sched, Arc<AtomicBool>) {
    let flag = Arc::new(AtomicBool::new(cheap));
    let f = flag.clone();
    let t = sched_with(tempdir().unwrap(), now, move |o| o.is_cheap_now = Some(Arc::new(move |_t| Some(f.load(Ordering::SeqCst)))));
    (t, flag)
}

/// Each folder holds 2 clips recorded long ago, so a keep window never holds them back.
fn dated_clips(o: &mut AutoOptions) {
    o.scanner = Arc::new(|_c: &Value, _a: &AtomicBool, out: &mut dyn FnMut(Value) -> bool| {
        for i in 0..2 {
            out(json!({ "relativePath": format!("RecentClips/2026-01-01_10-0{i}-00-front.mp4"), "sourceBytes": 100, "mtimeMs": 1, "timestampKey": format!("2026-01-01_10-0{i}-00"), "camera": "front" }));
        }
        Ok(())
    });
}

fn finish(t: &Sched, id: &str, more: bool) {
    t.s.set(id, |j| {
        j["state"] = json!("completed");
        if more {
            j["moreAfter"] = json!("RecentClips/1.mp4");
        }
    });
}

/// A guided save of one vehicle: nightly at 02:00 with the catch-up switch on.
fn save_nightly(t: &Sched, config: Value) {
    t.auto.configure(&shared(json!({ "enabled": true, "schedule": nightly(), "catchUp": true, "config": config }))).unwrap();
    wait_ticks(&t.auto);
}

#[test]
fn new_vehicle_starts_catch_up_now() {
    let now = utc_ms(2026, 11, 21, 10);
    let t = sched(now);
    t.auto.configure(&shared(json!({ "enabled": true, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": true }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.s.started().len(), 1, "the new vehicle's job starts on the save, not at 02:00");
    assert_eq!(t.status("catchUp")["/cars/a"], json!({ "since": now }));
    assert_eq!(t.status("nextCheckAt"), json!(utc_ms(2026, 11, 22, 2)), "the schedule itself stays");
    assert_eq!(saved_state(&t)["catchUp"]["/cars/a"]["since"], json!(now));
}

#[test]
fn catch_up_ignores_off_peak() {
    let now = utc_ms(2026, 11, 21, 10);
    let off_peak = json!({ "follow": "off-peak" });
    let (t, _) = sched_off_peak(now, false);
    t.auto.configure(&shared(json!({ "enabled": true, "window": off_peak, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": true }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.s.started().len(), 1, "starts outside the cheap period");
    t.auto.tick();
    assert!(t.s.paused.lock().unwrap().is_empty(), "not paused for the window");
    assert_eq!(t.status("pausedForWindow"), false);
    // a job outside a catch-up run still pauses when the cheap period ends
    let (u, cheap) = sched_off_peak(now, true);
    u.auto.configure(&shared(json!({ "enabled": true, "window": off_peak, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false }))).unwrap();
    wait_ticks(&u.auto);
    u.auto.check_now();
    assert_eq!(u.s.started().len(), 1);
    cheap.store(false, Ordering::SeqCst);
    u.auto.tick();
    assert_eq!(*u.s.paused.lock().unwrap(), vec!["job-1".to_string()]);
}

#[test]
fn catch_up_ends_when_nothing_left() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    t.auto.configure(&shared(json!({ "enabled": true, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": true }))).unwrap();
    wait_ticks(&t.auto);
    finish(&t, "job-1", true);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2, "the next part goes at once, not at 02:00");
    assert!(in_catch_up(&t, "/cars/a"));
    finish(&t, "job-2", false);
    t.auto.tick();
    assert!(!in_catch_up(&t, "/cars/a"));
    assert!(t.status("catchUp").is_null(), "no key once no vehicle is catching up");
    assert!(saved_state(&t).get("catchUp").is_none());
    assert_eq!(t.s.started().len(), 2);
}

#[test]
fn a_check_that_finds_nothing_ends_catch_up() {
    let t = cars();
    t.auto.configure(&shared(json!({ "enabled": true, "catchUp": true, "config": car("/cars/b", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.auto.get_state()["status"]["sources"]["/cars/b"]["lastNewFiles"], 0);
    assert!(t.auto.get_state()["status"].get("catchUp").is_none());
}

#[test]
fn user_pause_holds() {
    let (t, cheap) = sched_off_peak(utc_ms(2026, 11, 21, 10), true);
    t.auto.configure(&shared(json!({ "enabled": true, "window": { "follow": "off-peak" }, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": true }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.s.started().len(), 1);
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    t.auto.tick();
    cheap.store(false, Ordering::SeqCst);
    t.auto.tick();
    cheap.store(true, Ordering::SeqCst);
    t.auto.tick();
    // nor at the next scheduled check
    t.at(utc_ms(2026, 11, 22, 2));
    t.auto.tick();
    assert!(t.s.resumed.lock().unwrap().is_empty(), "only Resume resumes it");
    assert!(t.s.paused.lock().unwrap().is_empty());
    assert!(in_catch_up(&t, "/cars/a"));
}

#[test]
fn shorter_keep_restarts_catch_up() {
    let t = sched_with(tempdir().unwrap(), utc_ms(2026, 11, 21, 10), dated_clips);
    let keep = |days: i64| {
        let mut c = car("/cars/a", "h265");
        c["keepRecent"] = json!({ "days": days, "zone": "UTC" });
        c
    };
    save_nightly(&t, keep(30));
    assert_eq!(t.s.started().len(), 1);
    finish(&t, "job-1", false);
    t.auto.tick();
    assert!(!in_catch_up(&t, "/cars/a"));
    save_nightly(&t, keep(7));
    assert!(in_catch_up(&t, "/cars/a"), "a shorter keep window makes more footage eligible");
    assert_eq!(t.s.started().len(), 2, "and its job starts now");
    finish(&t, "job-2", false);
    t.auto.tick();
    save_nightly(&t, keep(30));
    assert!(!in_catch_up(&t, "/cars/a"), "a longer one doesn't");
    assert_eq!(t.s.started().len(), 2);
}

#[test]
fn a_group_switched_on_or_a_new_level_restarts_catch_up_and_other_changes_do_not() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    let done = |id: &str| {
        finish(&t, id, false);
        t.auto.tick();
        assert!(!in_catch_up(&t, "/cars/a"));
    };
    let base = car("/cars/a", "h265");
    save_nightly(&t, base.clone());
    done("job-1");
    let mut codec = base.clone();
    codec["codec"] = json!("av1");
    save_nightly(&t, codec.clone());
    assert!(!in_catch_up(&t, "/cars/a"), "a codec change alone doesn't");
    let mut fewer = codec.clone();
    fewer["includedGroups"] = json!([]);
    save_nightly(&t, fewer.clone());
    assert!(!in_catch_up(&t, "/cars/a"), "nor a group switched off");
    let mut groups = codec.clone();
    groups["includedGroups"] = json!(["RecentClips", "SentryClips"]);
    save_nightly(&t, groups.clone());
    assert!(in_catch_up(&t, "/cars/a"), "a group switched on");
    assert_eq!(t.s.started().len(), 2);
    done("job-2");
    let mut level = groups.clone();
    level["profileId"] = json!("aggressive");
    save_nightly(&t, level);
    assert!(in_catch_up(&t, "/cars/a"), "a new space level");
    assert_eq!(t.s.started().len(), 3);
}

#[test]
fn removing_a_vehicle_drops_its_catch_up_and_adding_it_back_starts_another() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    save_nightly(&t, car("/cars/a", "h265"));
    assert!(in_catch_up(&t, "/cars/a"));
    t.auto.configure(&shared(json!({ "enabled": false, "removeSource": "/cars/a" }))).unwrap();
    wait_ticks(&t.auto);
    assert!(!in_catch_up(&t, "/cars/a"));
    assert!(saved_state(&t).get("catchUp").is_none());
    finish(&t, "job-1", false);
    t.auto.tick();
    save_nightly(&t, car("/cars/a", "h265"));
    assert!(in_catch_up(&t, "/cars/a"));
    assert_eq!(t.s.started().len(), 2);
}

#[test]
fn a_catch_up_run_carries_on_after_a_restart() {
    let now = utc_ms(2026, 11, 21, 10);
    let t = sched(now);
    t.auto.configure(&shared(json!({ "enabled": true, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": true }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.s.started().len(), 1);
    let again = sched_in(t.d, utc_ms(2026, 11, 21, 11));
    again.auto.start();
    assert_eq!(again.s.started().len(), 1, "the run goes on at once, not at 02:00");
    assert_eq!(again.status("catchUp")["/cars/a"], json!({ "since": now }));
    again.auto.stop();
}

#[test]
fn turning_the_switch_off_ends_the_runs() {
    let off_peak = json!({ "follow": "off-peak" });
    let (t, _) = sched_off_peak(utc_ms(2026, 11, 21, 10), false);
    let save = |catch_up: bool| {
        t.auto.configure(&shared(json!({ "enabled": true, "window": off_peak, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": catch_up }))).unwrap();
        wait_ticks(&t.auto);
    };
    save(true);
    assert_eq!(t.s.started().len(), 1);
    save(false);
    assert!(t.status("catchUp").is_null());
    t.auto.tick();
    assert_eq!(*t.s.paused.lock().unwrap(), vec!["job-1".to_string()], "the window applies again");
}

#[test]
fn catch_up_means_the_same_in_interval_mode() {
    let window = json!({ "startHour": 1, "endHour": 5 });
    let now = utc_ms(2026, 11, 21, 10);
    let t = sched(now);
    t.auto.configure(&shared(json!({ "enabled": true, "window": window, "catchUp": true, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    assert_eq!(t.settings()["catchUp"], true);
    assert_eq!(t.s.started().len(), 1, "a new vehicle's catch-up ignores the window here too");
    t.auto.tick();
    assert!(t.s.paused.lock().unwrap().is_empty());
    // catchUp:false carried over by an Original save that clears the calendar still means off
    let u = sched(now);
    u.auto.configure(&shared(json!({ "enabled": true, "window": window, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": false }))).unwrap();
    wait_ticks(&u.auto);
    u.auto.configure(&shared(json!({ "enabled": true, "intervalMinutes": 60, "window": window, "config": car("/cars/b", "h265") }))).unwrap();
    wait_ticks(&u.auto);
    let st = u.settings();
    assert!(no_schedule(&st));
    assert_eq!(st["catchUp"], false);
    assert!(u.s.started().is_empty(), "the new vehicle waits for the window");
    assert!(u.status("catchUp").is_null());
}

#[test]
fn a_setup_saved_without_the_switch_keeps_nodes_behaviour() {
    let window = json!({ "startHour": 1, "endHour": 5 });
    let t = sched(utc_ms(2026, 11, 21, 10));
    t.auto.configure(&shared(json!({ "enabled": true, "window": window, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    assert!(t.settings().get("catchUp").is_none());
    assert!(t.s.started().is_empty(), "waits for the window, as Node does");
    assert!(t.status("catchUp").is_null());
}

// ---- catch-up fix round 1

#[test]
fn a_shorter_keep_while_a_job_runs_rechecks_after_it() {
    let t = sched_with(tempdir().unwrap(), utc_ms(2026, 11, 21, 10), dated_clips);
    let keep = |days: i64| {
        let mut c = car("/cars/a", "h265");
        c["keepRecent"] = json!({ "days": days, "zone": "UTC" });
        c
    };
    save_nightly(&t, keep(30));
    finish(&t, "job-1", false);
    t.auto.tick();
    assert!(!in_catch_up(&t, "/cars/a"));
    // the 02:00 check starts an ordinary job, kept at 30 days
    t.at(utc_ms(2026, 11, 22, 2));
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2);
    save_nightly(&t, keep(7));
    assert!(in_catch_up(&t, "/cars/a"));
    assert_eq!(t.s.started().len(), 2, "the running job carries on");
    // it ends with nothing left under 30 days: that says nothing about 7
    finish(&t, "job-2", false);
    t.auto.tick();
    assert!(in_catch_up(&t, "/cars/a"), "the run goes on under the new keep window");
    assert_eq!(t.s.started().len(), 3, "checked again at once");
    assert_eq!(t.s.get("job-3").unwrap()["config"]["keepRecent"]["days"], 7);
    finish(&t, "job-3", false);
    t.auto.tick();
    assert!(!in_catch_up(&t, "/cars/a"));
}

const LANE_GPU: &str = "pci:0000:03:00.0";

#[test]
fn a_group_or_profile_changed_during_catch_up_is_checked_before_it_ends() {
    for (key, next) in [("includedGroups", json!(["RecentClips", "SentryClips"])), ("profileId", json!("aggressive"))] {
        let (t, _) = sched_off_peak(utc_ms(2026, 11, 21, 10), false);
        let mut c = car("/cars/a", "h265");
        c["includedGroups"] = json!(["RecentClips"]);
        let save = |config: &Value| {
            t.auto.configure(&shared(json!({ "enabled": true, "window": { "follow": "off-peak" }, "schedule": nightly(), "catchUp": true, "config": config }))).unwrap();
        };
        save(&c);
        c[key] = next.clone();
        save(&c);
        assert_eq!(t.s.started().len(), 1, "the old job is still running");
        finish(&t, "job-1", false);
        t.auto.tick();
        assert_eq!(t.s.started().len(), 2, "{key}: the new config is checked outside the window");
        assert_eq!(t.s.get("job-2").unwrap()["config"][key], next);
        assert!(in_catch_up(&t, "/cars/a"));
        finish(&t, "job-2", false);
        t.auto.tick();
        assert!(!in_catch_up(&t, "/cars/a"));
    }
}

#[test]
fn a_user_pause_outlives_a_device_going_and_coming_back() {
    let devices = Arc::new(Mutex::new(vec![json!({ "id": LANE_GPU, "kind": "dri" })]));
    let d = devices.clone();
    let t = sched_with(tempdir().unwrap(), utc_ms(2026, 11, 21, 10), move |o| {
        o.devices = Some(Arc::new(move || Ok(d.lock().unwrap().clone())));
        o.is_cheap_now = Some(Arc::new(|_| Some(false)));
    });
    let mut c = car("/cars/a", "h265");
    c["lanes"] = json!([{ "device": LANE_GPU, "concurrency": 1 }]);
    t.auto.configure(&shared(json!({ "enabled": true, "window": { "follow": "off-peak" }, "schedule": nightly(), "catchUp": true, "config": c }))).unwrap();
    assert_eq!(t.s.started().len(), 1);
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    devices.lock().unwrap().clear();
    t.auto.tick();
    devices.lock().unwrap().push(json!({ "id": LANE_GPU, "kind": "dri" }));
    t.auto.tick();
    assert!(t.s.paused.lock().unwrap().is_empty(), "no device hold over the user's pause");
    assert!(t.s.resumed.lock().unwrap().is_empty(), "only Resume resumes it");
    assert_eq!(t.status("active")["/cars/a"]["pausedForDevices"], false);
    // Once the user resumes, a real device hold still resumes automatically on recovery.
    t.s.set("job-1", |j| j["state"] = json!("encoding"));
    devices.lock().unwrap().clear();
    t.auto.tick();
    assert_eq!(t.status("active")["/cars/a"]["pausedForDevices"], true);
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    devices.lock().unwrap().push(json!({ "id": LANE_GPU, "kind": "dri" }));
    // (the job is still in its startup recovery, or the service is busy: the hold stays)
    for busy in [&t.s.recovering, &t.s.preview_active] {
        busy.store(true, Ordering::SeqCst);
        t.auto.tick();
        assert!(t.s.resumed.lock().unwrap().is_empty());
        assert_eq!(t.status("active")["/cars/a"]["pausedForDevices"], true, "kept until the job runs again");
        busy.store(false, Ordering::SeqCst);
    }
    t.auto.tick();
    assert_eq!(*t.s.resumed.lock().unwrap(), vec!["job-1".to_string()]);
    assert_eq!(t.status("active")["/cars/a"]["pausedForDevices"], false);
}

#[test]
fn a_pause_still_finishing_its_clips_is_not_taken_over_by_a_device_hold() {
    let devices = Arc::new(Mutex::new(vec![json!({ "id": LANE_GPU, "kind": "dri" })]));
    let d = devices.clone();
    let t = sched_with(tempdir().unwrap(), utc_ms(2026, 11, 21, 10), move |o| {
        o.devices = Some(Arc::new(move || Ok(d.lock().unwrap().clone())));
        o.is_cheap_now = Some(Arc::new(|_| Some(false)));
    });
    let mut c = car("/cars/a", "h265");
    c["lanes"] = json!([{ "device": LANE_GPU, "concurrency": 1 }]);
    t.auto.configure(&shared(json!({ "enabled": true, "window": { "follow": "off-peak" }, "schedule": nightly(), "catchUp": true, "config": c }))).unwrap();
    assert_eq!(t.s.started().len(), 1);
    // the person pressed Pause: the clips in progress still finish, the job still says encoding
    *t.s.live.lock().unwrap() = Some(vec![json!({ "id": "job-1", "state": "encoding", "autoConvert": true, "sourceRoot": "/cars/a", "pauseRequested": true })]);
    devices.lock().unwrap().clear();
    t.auto.tick();
    assert!(t.s.paused.lock().unwrap().is_empty(), "no device hold over the person's pause");
    assert_eq!(t.status("active")["/cars/a"]["pausedForDevices"], false);
    // it finishes pausing; the device comes back: it stays paused until the person resumes it
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    *t.s.live.lock().unwrap() = Some(vec![json!({ "id": "job-1", "state": "paused", "autoConvert": true, "sourceRoot": "/cars/a" })]);
    devices.lock().unwrap().push(json!({ "id": LANE_GPU, "kind": "dri" }));
    t.auto.tick();
    assert!(t.s.resumed.lock().unwrap().is_empty(), "only Resume resumes it");
}

#[test]
fn a_job_the_person_paused_is_never_resumed_by_an_automatic_hold() {
    let devices = Arc::new(Mutex::new(vec![json!({ "id": LANE_GPU, "kind": "dri" })]));
    let d = devices.clone();
    let dir = tempdir().unwrap();
    let t = sched_with(dir, utc_ms(2026, 11, 21, 10), move |o| {
        o.devices = Some(Arc::new(move || Ok(d.lock().unwrap().clone())));
        o.is_cheap_now = Some(Arc::new(|_| Some(false)));
    });
    let mut c = car("/cars/a", "h265");
    c["lanes"] = json!([{ "device": LANE_GPU, "concurrency": 1 }]);
    t.auto.configure(&shared(json!({ "enabled": true, "window": { "follow": "off-peak" }, "schedule": nightly(), "catchUp": true, "config": c }))).unwrap();
    assert_eq!(t.s.started().len(), 1);
    // a Pause that fails leaves no record, and the automatic holds as they were
    t.auto.set_entry("/cars/a", "pausedForWindow", true);
    let failed: SResult<()> = t.auto.owner_pause("job-1", || Err(Fail::code("JOB_NOT_FOUND")));
    assert!(failed.is_err());
    assert!(!t.auto.is_owner_paused("job-1"));
    assert_eq!(t.status("active")["/cars/a"]["pausedForWindow"], true, "a failed Pause ends no hold");
    t.auto.set_entry("/cars/a", "pausedForWindow", false);
    // the person presses Pause while the clips in progress still finish: recorded first
    let seen = t.auto.owner_pause("job-1", || Ok(t.auto.is_owner_paused("job-1"))).unwrap();
    assert!(seen, "recorded before the pause itself");
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    // holds the automatic side had, or takes, never resume it: window, devices, both
    for (window, devices_hold) in [(true, false), (false, true), (true, true)] {
        t.auto.set_entry("/cars/a", "pausedForWindow", window);
        t.auto.set_entry("/cars/a", "pausedForDevices", devices_hold);
        t.auto.tick();
        assert!(t.s.resumed.lock().unwrap().is_empty(), "window {window}, devices {devices_hold}");
    }
    // a device gap now takes no hold on it either
    devices.lock().unwrap().clear();
    t.auto.tick();
    devices.lock().unwrap().push(json!({ "id": LANE_GPU, "kind": "dri" }));
    t.auto.tick();
    assert!(t.s.resumed.lock().unwrap().is_empty());
    // the record outlives a restart
    let again = Auto::new(opts(t.s.clone(), scanner_of(Default::default(), Default::default()), t.d.path()));
    again.start();
    assert!(again.is_owner_paused("job-1"), "the person's pause outlives a restart");
    // (with its own mark: a retry or resume after the restart clears it)
    let m = again.owner_mark("job-1");
    assert!(m.is_some());
    // once the person resumes it, holds are the automatic side's again
    t.auto.owner_resumed("job-1");
    t.auto.set_entry("/cars/a", "pausedForWindow", true);
    t.auto.set_entry("/cars/a", "pausedForDevices", false);
    t.auto.tick();
    assert_eq!(*t.s.resumed.lock().unwrap(), vec!["job-1".to_string()]);
    // a job the person paused that then ended is forgotten
    t.auto.owner_paused_job("job-1");
    t.s.set("job-1", |j| j["state"] = json!("completed"));
    t.auto.tick();
    assert!(!t.auto.is_owner_paused("job-1"));
}

#[test]
fn a_pause_made_while_a_retry_or_resume_runs_stays_the_persons() {
    let t = sched(utc_ms(2026, 11, 21, 10));
    // no record before a retry, the person pauses while it runs: the newer pause stays
    let before = t.auto.owner_mark("job-1");
    assert_eq!(before, None);
    t.auto.owner_paused_job("job-1");
    t.auto.clear_owner_paused_since("job-1", before);
    assert!(t.auto.is_owner_paused("job-1"), "a Pause made during the retry is kept");
    // a resume read the record, the person paused again meanwhile: still theirs
    let read = t.auto.owner_mark("job-1");
    t.auto.owner_paused_job("job-1");
    t.auto.owner_resumed_since("job-1", read);
    assert!(t.auto.is_owner_paused("job-1"), "a Pause made during the resume is kept");
    // nothing in between: the resume clears it
    let read = t.auto.owner_mark("job-1");
    t.auto.owner_resumed_since("job-1", read);
    assert!(!t.auto.is_owner_paused("job-1"));
}

/// A store with an off-peak window outside its cheap period, whose share is down while `down` holds.
fn flaky_share(now: i64) -> (Sched, Arc<AtomicBool>) {
    let down = Arc::new(AtomicBool::new(true));
    let dn = down.clone();
    let t = sched_with(tempdir().unwrap(), now, move |o| {
        o.is_cheap_now = Some(Arc::new(|_t| Some(false)));
        o.scanner = Arc::new(move |_c: &Value, _a: &AtomicBool, out: &mut dyn FnMut(Value) -> bool| {
            if dn.load(Ordering::SeqCst) {
                return Err("SOURCE_UNAVAILABLE".into());
            }
            for i in 0..2 {
                out(json!({ "relativePath": format!("RecentClips/{i}.mp4"), "sourceBytes": 100, "mtimeMs": 1 }));
            }
            Ok(())
        });
    });
    t.auto.configure(&shared(json!({ "enabled": true, "window": { "follow": "off-peak" }, "schedule": nightly(), "catchUp": true, "config": car("/cars/a", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    (t, down)
}

const MIN: i64 = 60_000;

#[test]
fn a_stranded_catch_up_retries_with_backoff_outside_the_window() {
    let t0 = utc_ms(2026, 11, 21, 10);
    let (t, down) = flaky_share(t0);
    assert_eq!(t.status("sources")["/cars/a"]["error"], "SOURCE_UNAVAILABLE");
    assert!(in_catch_up(&t, "/cars/a"));
    let checks = |t: &Sched| t.status("sources")["/cars/a"]["lastCheckAt"].clone();
    // Retried 15 minutes after failure, then 30, 60 ... up to 6 hours.
    let mut at = t0;
    for gap in [15, 30, 60, 120, 240, 360, 360] {
        t.at(at + gap * MIN - 1);
        t.auto.tick();
        assert_ne!(checks(&t), json!(at + gap * MIN - 1), "not before {gap} minutes");
        at += gap * MIN;
        t.at(at);
        t.auto.tick();
        assert_eq!(checks(&t), json!(at), "retried after {gap} minutes");
    }
    // the share is back: the next retry starts the job, outside the window
    down.store(false, Ordering::SeqCst);
    at += 360 * MIN;
    t.at(at);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1);
    // its job fails: the run waits for the next retry, not for the schedule
    t.s.set("job-1", |j| j["state"] = json!("failed"));
    t.auto.tick();
    t.at(at + 359 * MIN);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1);
    t.at(at + 360 * MIN + 30_000);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2, "retried with the backoff kept");
    // a completed job resets it
    finish(&t, "job-2", false);
    t.auto.tick();
    assert!(!in_catch_up(&t, "/cars/a"));
}

#[test]
fn a_catch_up_start_error_retries_without_a_scheduled_check() {
    let t0 = utc_ms(2026, 11, 21, 10);
    let (t, _) = sched_off_peak(t0, false);
    *t.s.start_error.lock().unwrap() = Some("SOURCE_UNAVAILABLE".into());
    t.auto.configure(&shared(json!({ "enabled": true, "window": { "follow": "off-peak" }, "schedule": nightly(), "catchUp": true, "config": car("/cars/a", "h265") }))).unwrap();
    assert_eq!(t.s.start_attempts.load(Ordering::SeqCst), 1);
    assert!(in_catch_up(&t, "/cars/a"));
    assert_eq!(t.status("sources")["/cars/a"]["error"], "SOURCE_UNAVAILABLE");
    t.at(t0 + 15 * MIN - 1);
    t.auto.tick();
    assert_eq!(t.s.start_attempts.load(Ordering::SeqCst), 1);
    *t.s.start_error.lock().unwrap() = None;
    t.at(t0 + 15 * MIN);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1, "a refused start doesn't strand the run");
    assert_eq!(t.s.start_attempts.load(Ordering::SeqCst), 2);
    assert!(t.s.paused.lock().unwrap().is_empty());
}

#[test]
fn catch_up_job_retries_wait_from_failure_and_reset_after_a_completed_batch() {
    let t0 = utc_ms(2026, 11, 21, 10);
    let (t, _) = sched_off_peak(t0, false);
    t.auto.configure(&shared(json!({ "enabled": true, "window": { "follow": "off-peak" }, "schedule": nightly(), "catchUp": true, "config": car("/cars/a", "h265") }))).unwrap();
    t.s.set("job-1", |j| j["state"] = json!("failed"));
    t.auto.tick();
    t.at(t0 + 15 * MIN - 1);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1);
    t.at(t0 + 15 * MIN);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2);
    // A long-running retry fails after its old timer has expired. Wait from this failure.
    let failed_at = t0 + 120 * MIN;
    t.at(failed_at);
    t.s.set("job-2", |j| j["state"] = json!("failed"));
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2, "no immediate retry after a late failure");
    t.at(failed_at + 30 * MIN - 1);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 2);
    t.at(failed_at + 30 * MIN);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 3);
    finish(&t, "job-3", true);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 4, "the next batch starts immediately after success");
    assert!(in_catch_up(&t, "/cars/a"));
    t.s.set("job-4", |j| j["state"] = json!("failed"));
    t.auto.tick();
    t.at(failed_at + 45 * MIN - 1);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 4);
    t.at(failed_at + 45 * MIN);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 5, "success resets the next wait to 15 minutes");
}

#[test]
fn a_cancelled_or_user_paused_catch_up_is_not_retried() {
    let t0 = utc_ms(2026, 11, 21, 10);
    let (t, down) = flaky_share(t0);
    down.store(false, Ordering::SeqCst);
    t.at(t0 + 16 * MIN);
    t.auto.tick();
    t.at(t0 + 32 * MIN);
    t.auto.tick();
    assert_eq!(t.s.started().len(), 1);
    t.s.set("job-1", |j| j["state"] = json!("paused"));
    for h in 1..=12 {
        t.at(t0 + h * 60 * MIN);
        t.auto.tick();
    }
    assert_eq!(t.s.started().len(), 1, "a paused job holds its vehicle");
    assert!(t.s.resumed.lock().unwrap().is_empty());
    t.s.set("job-1", |j| j["state"] = json!("cancelled"));
    t.auto.tick();
    assert!(!in_catch_up(&t, "/cars/a"));
    for h in 13..=24 {
        t.at(t0 + h * 60 * MIN);
        t.auto.tick();
    }
    assert_eq!(t.s.started().len(), 1, "a cancelled run isn't retried");
}

/// A stored nightly, off-peak setup with /cars/a catching up and its job-1 paused when the server stopped.
fn restart_with_paused_job(paused_for_window: bool) -> Sched {
    let now = utc_ms(2026, 11, 21, 10);
    let d = tempdir().unwrap();
    let settings = json!({ "enabled": true, "intervalMinutes": 1440, "window": { "follow": "off-peak" }, "configs": [car("/cars/a", "h265")], "schedule": nightly(), "catchUp": true });
    std::fs::write(d.path().join("settings.json"), settings.to_string()).unwrap();
    let ids = if paused_for_window { json!(["job-1"]) } else { json!([]) };
    std::fs::write(d.path().join("state.json"), json!({ "pausedForWindowJobIds": ids, "catchUp": { "/cars/a": { "since": now - 86_400_000 } } }).to_string()).unwrap();
    let t = sched_with(d, now, |o| o.is_cheap_now = Some(Arc::new(|_t| Some(false))));
    let mut c = car("/cars/a", "h265");
    c["autoConvert"] = json!(true);
    t.s.jobs.lock().unwrap().insert("job-1".into(), json!({ "id": "job-1", "state": "paused", "config": c, "items": [] }));
    t.auto.start();
    t.auto.tick();
    t
}

#[test]
fn after_a_restart_a_window_paused_catch_up_job_resumes() {
    let t = restart_with_paused_job(true);
    assert_eq!(*t.s.resumed.lock().unwrap(), vec!["job-1".to_string()], "its run ignores the window");
    assert_eq!(t.status("active")["/cars/a"]["pausedForWindow"], false);
    assert!(t.s.started().is_empty());
    t.auto.stop();
}

#[test]
fn after_a_restart_a_user_paused_catch_up_job_stays_paused() {
    let t = restart_with_paused_job(false);
    assert!(t.s.resumed.lock().unwrap().is_empty());
    assert!(t.s.started().is_empty(), "its vehicle has a job: no other starts");
    assert!(in_catch_up(&t, "/cars/a"));
    t.auto.stop();
}


#[test]
fn readonly_automatic_checks_retry_permissions_and_legacy_publication_failures() {
    let d=tempdir().unwrap(); let c=give_up_config(d.path());
    let (auto,_)=give_up_setup(d.path(),json!({"id":"old","state":"encoding","config":c,"items":[]}));
    for (state,code) in [("skipped","folder-not-writable"),("skipped","clip-in-use"),("failed","publication-artifact-changed"),("queued","")] {
        let rel=format!("RecentClips/{code}.mp4");
        for _ in 0..4 {
            auto.record_finished_job(&json!({"config":c,"items":[{"state":state,"resultCode":code,"failure":{"retryable":false},"relativePath":rel,"sourceBytes":100,"mtimeMs":5}]}));
            assert!(!auto.is_known(&c,&clip(&rel,100)),"must retry {state} {code}");
        }
    }
}

#[test]
fn folder_scope_revisiting_a_part_accounts_only_for_its_retried_waits() {
    let d = tempdir().unwrap();
    let c = give_up_config(d.path());
    let (auto, _) = give_up_setup(d.path(), json!({"id":"batch","state":"encoding","config":c,"items":[]}));
    let earlier = json!({"state":"failed","relativePath":"RecentClips/first.mp4","sourceBytes":100,"mtimeMs":5});
    auto.record_finished_job(&json!({"config":c,"items":[earlier]}));
    auto.record_finished_job(&json!({"config":c,"folderRetryPass":10,"items":[earlier,
        {"state":"skipped","resultCode":"already-converted","relativePath":"RecentClips/repaired.mp4","sourceBytes":100,"mtimeMs":5,"folderRetryPass":10}]}));
    assert_eq!(auto.lock().indexes[&setup_key(&c)].failures["RecentClips/first.mp4"], 1);
    assert!(auto.is_known(&c, &clip("RecentClips/repaired.mp4", 100)));
}

#[test]
fn folder_scope_automatic_check_warns_for_unrelated_folder() {
    use std::os::unix::fs::PermissionsExt;
    let d=tempdir().unwrap(); let source=d.path().join("src"); let locked=source.join("SavedClips/locked");
    std::fs::create_dir_all(&locked).unwrap();std::fs::set_permissions(&locked,std::fs::Permissions::from_mode(0o555)).unwrap();
    let service=Arc::new(FakeService::default());
    let scanner:Arc<Scanner>=Arc::new(|_,_,out|{out(clip("SavedClips/generated.mp4",100));Ok(())});
    let mut o=opts(service.clone(),scanner,d.path());o.folder_check=Some(Arc::new(super::super::folder_access::scan));
    let a=Auto::new(o);a.start();let c=give_up_config(d.path());
    a.configure(&json!({"enabled":true,"config":c,"catchUp":true})).unwrap();a.check_now();
    assert_eq!(service.started().len(), 1, "writable work must start in this check");
    let status = a.get_state()["status"]["sources"][source.to_str().unwrap()].clone();
    assert_eq!(status["blocked"], false);
    assert_eq!(status["folderAccess"]["readOnlyCount"], 1);
    assert!(status["error"].is_null());
    std::fs::set_permissions(&locked,std::fs::Permissions::from_mode(0o755)).unwrap();
    a.check_now();assert_eq!(service.started().len(),1);a.stop();
}
#[test]
fn readonly_permission_resume_respects_electricity_window() {
    let (t, cheap) = sched_off_peak(utc_ms(2026, 11, 21, 10), true);
    t.auto.configure(&shared(json!({"enabled":true,"window":{"follow":"off-peak"},"config":car("/cars/a","h265"),"catchUp":false}))).unwrap();
    t.auto.check_now();
    assert_eq!(t.s.started().len(), 1);
    t.s.set("job-1", |j| {j["state"]=json!("paused"); j["permissionBlock"]=json!({"readOnlyCount":1});});
    cheap.store(false, Ordering::SeqCst);
    t.auto.tick();
    assert!(t.s.resumed.lock().unwrap().is_empty(), "a repaired folder must not override the electricity window");
    cheap.store(true, Ordering::SeqCst);
    t.auto.tick();
    assert_eq!(*t.s.resumed.lock().unwrap(), vec!["job-1"]);
    t.auto.stop();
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
    assert!(t.auto.get_state()["status"]["speedTests"]["/cars/a"].is_null(), "a failed save cannot select new device settings");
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
    assert!(st["status"]["speedTests"]["/cars/c"].is_null());
    std::fs::remove_dir(dir.join(format!("{SETTINGS_FILE}.tmp"))).unwrap();
    t.auto.configure(&shared(json!({ "enabled": true, "config": car("/cars/c", "h265") }))).unwrap();
    wait_ticks(&t.auto);
    std::fs::create_dir(dir.join(format!("{SETTINGS_FILE}.tmp"))).unwrap();
    let speed = t.auto.get_state()["status"]["speedTests"]["/cars/c"].clone();
    assert!(t.auto.set_concurrency(&json!(5), Some("/cars/c")).is_err());
    assert_eq!(t.auto.get_state()["status"]["speedTests"]["/cars/c"], speed);
    assert_eq!(t.auto.get_state()["settings"]["configs"][0]["concurrency"], 2, "the change not saved is not used");
}

#[test]
fn taking_a_folder_out_of_automatic_conversion_pauses_its_running_job_only() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let auto = Auto::new(opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path()));
    let config = car(d.path().to_str().unwrap(), "h265");
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": config })).unwrap();
    wait_ticks(&auto);
    let mut job_config = config.clone();
    job_config["autoConvert"] = json!(true);
    let mut manual = job_config.clone();
    manual["autoConvert"] = json!(false);
    s.jobs.lock().unwrap().insert("auto1".into(), json!({ "id": "auto1", "state": "encoding", "config": job_config }));
    s.jobs.lock().unwrap().insert("hand1".into(), json!({ "id": "hand1", "state": "encoding", "config": manual }));
    s.jobs.lock().unwrap().insert("done1".into(), json!({ "id": "done1", "state": "completed", "config": job_config }));
    s.paused.lock().unwrap().clear();
    // an unrelated save pauses nothing
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 120, "window": null, "config": config })).unwrap();
    assert!(s.paused.lock().unwrap().is_empty());
    auto.configure(&json!({ "enabled": false, "intervalMinutes": 60, "window": null, "removeSource": config["sourceRoot"] })).unwrap();
    assert_eq!(*s.paused.lock().unwrap(), vec!["auto1".to_string()]);
}

#[test]
fn taking_a_folder_out_pauses_its_job_from_the_live_list() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let auto = Auto::new(opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path()));
    let root = d.path().to_str().unwrap().to_string();
    let config = car(&root, "h265");
    auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": config })).unwrap();
    wait_ticks(&auto);
    // the live list: no config, folder and flag at the top; a network wait counts as running
    *s.live.lock().unwrap() = Some(vec![
        json!({ "id": "auto1", "state": "paused_network", "autoConvert": true, "sourceRoot": root }),
        json!({ "id": "hand1", "state": "encoding", "autoConvert": false, "sourceRoot": root }),
        json!({ "id": "mine", "state": "paused", "autoConvert": true, "sourceRoot": root }),
        // (still waiting for its startup recovery: listed paused, with its recovery)
        json!({ "id": "recovering", "state": "paused", "autoConvert": true, "sourceRoot": root, "recovery": { "action": "resume-queue" } }),
        json!({ "id": "other", "state": "encoding", "autoConvert": true, "sourceRoot": "/elsewhere" }),
    ]);
    s.paused.lock().unwrap().clear();
    auto.configure(&json!({ "enabled": false, "intervalMinutes": 60, "window": null, "removeSource": root })).unwrap();
    assert_eq!(*s.paused.lock().unwrap(), vec!["auto1".to_string(), "recovering".to_string()]);
}

#[test]
fn after_a_restart_a_job_whose_folder_was_taken_out_is_paused_again() {
    let d = tempdir().unwrap();
    let s = Arc::new(FakeService::default());
    let root = d.path().to_str().unwrap().to_string();
    let job = |id: &str, state: &str, root: &str| json!({ "id": id, "state": state, "config": { "sourceRoot": root, "autoConvert": true }, "items": [] });
    {
        let mut jobs = s.jobs.lock().unwrap();
        // (the pause asked for before the restart never reached the manifest: still a network wait)
        jobs.insert("gone".into(), job("gone", "paused_network", "/taken-out"));
        jobs.insert("already".into(), job("already", "paused", "/taken-out-too"));
        // (interrupted mid-run: recovery lists it paused, and relaunches it)
        let mut recovering = job("recovering", "paused", "/taken-out");
        recovering["recovery"] = json!({ "fromState": "encoding", "action": "resume-queue" });
        jobs.insert("recovering".into(), recovering);
        jobs.insert("kept".into(), job("kept", "encoding", &root));
    }
    let first = Auto::new(opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path()));
    first.configure(&json!({ "enabled": true, "intervalMinutes": 60, "window": null, "config": car(&root, "h265") })).unwrap();
    s.paused.lock().unwrap().clear();
    let again = Auto::new(opts(s.clone(), scanner_of(Default::default(), Default::default()), d.path()));
    again.start();
    assert_eq!(*s.paused.lock().unwrap(), vec!["gone".to_string(), "recovering".to_string()]);
}

#[test]
fn a_pause_is_acknowledged_only_after_it_can_be_restored() {
    let t = sched_with(tempdir().unwrap(), utc_ms(2026, 11, 21, 10), |_| {});
    let dir = &t.auto.o.directory;
    std::fs::create_dir_all(dir.join("state.json.tmp")).unwrap();
    let failed: SResult<()> = t.auto.owner_pause("job-1", || Ok(()));
    assert!(failed.is_err());
    assert!(t.auto.is_owner_paused("job-1"), "the running service still holds the job");
    std::fs::remove_dir(dir.join("state.json.tmp")).unwrap();
    let retried: SResult<()> = t.auto.owner_pause("job-1", || Ok(()));
    retried.unwrap();
    assert_eq!(t.auto.read_json(STATE_FILE).unwrap()["ownerPausedJobIds"], json!(["job-1"]));
}

#[test]
fn a_saved_file_is_replaced_whole_and_a_failed_write_leaves_no_temporary() {
    let d = tempdir().unwrap();
    let scanner: Arc<Scanner> = Arc::new(|_, _, _| Ok(()));
    let auto = Auto::new(opts(Arc::new(FakeService::default()), scanner, d.path()));
    let dir = auto.o.directory.clone();
    auto.write_json(STATE_FILE, &json!({"ownerPausedJobIds": ["job-1"]})).unwrap();
    assert_eq!(read_json_file(&dir, STATE_FILE).unwrap()["ownerPausedJobIds"], json!(["job-1"]));
    assert!(!dir.join(format!("{STATE_FILE}.tmp")).exists());
    auto.write_json(STATE_FILE, &json!({"ownerPausedJobIds": ["job-2"]})).unwrap();
    assert_eq!(read_json_file(&dir, STATE_FILE).unwrap()["ownerPausedJobIds"], json!(["job-2"]));
    assert!(!dir.join(format!("{STATE_FILE}.tmp")).exists());
    std::fs::create_dir_all(dir.join(SETTINGS_FILE).join("taken")).unwrap();
    assert!(auto.write_json(SETTINGS_FILE, &json!({"enabled": true})).is_err());
    assert!(!dir.join(format!("{SETTINGS_FILE}.tmp")).exists(), "a failed write leaves no temporary behind");
    assert!(dir.join(SETTINGS_FILE).join("taken").is_dir());
}

#[test]
fn a_new_folder_whose_parent_cannot_be_opened_to_sync_fails_each_save_until_it_can() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: root reads a folder without read permission");
        return;
    }
    let d = tempdir().unwrap();
    let parent = d.path().join("data");
    std::fs::create_dir(&parent).unwrap();
    let scanner: Arc<Scanner> = Arc::new(|_, _, _| Ok(()));
    let mut o = opts(Arc::new(FakeService::default()), scanner, d.path());
    o.directory = parent.join("converter-auto");
    let auto = Auto::new(o);
    // (write and search, not read: the folder can be made in it, but not opened to sync it)
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o300)).unwrap();
    let failed = auto.write_json(STATE_FILE, &json!({"ownerPausedJobIds": ["job-1"]}));
    let again = auto.write_json(STATE_FILE, &json!({"ownerPausedJobIds": ["job-1"]}));
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_err(), "the new folder's entry could not be synced");
    assert!(again.is_err(), "a failed sync is not counted as done");
    assert!(!parent.join("converter-auto").join(STATE_FILE).exists());
    auto.write_json(STATE_FILE, &json!({"ownerPausedJobIds": ["job-1"]})).unwrap();
    assert_eq!(read_json_file(&parent.join("converter-auto"), STATE_FILE).unwrap()["ownerPausedJobIds"], json!(["job-1"]));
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
fn a_job_that_waits_for_folder_access_says_so_whoever_started_it() {
    let waiting = |make: &dyn Fn(Value) -> Value| {
        let t = Paused::new(make, &state_of_186().to_string());
        t.s.set("job-1", |j| j["permissionBlock"] = json!({ "readOnlyCount": 2 }));
        *t.s.failing_resumes.lock().unwrap() = 9;
        let a = t.open();
        a.start();
        (t, a)
    };
    let (t, a) = waiting(&always);
    assert_eq!(t.why(&a, "job-1"), "folders");
    t.now.store(PAUSED_AT + 3 * LONG_PAUSE_MS, Ordering::SeqCst);
    a.tick();
    t.now.fetch_add(PAUSE_GRACE_MS, Ordering::SeqCst);
    a.tick();
    assert_eq!(t.told.lock().unwrap()[0]["why"], "folders");
    assert!(t.due(), "told of after a day");
    t.s.set("job-1", |j| j["config"]["autoConvert"] = json!(false));
    assert_eq!(t.why(&a, "job-1"), "folders");
    a.owner_paused("job-1");
    assert_eq!(t.why(&a, "job-1"), "owner");
    // (nothing resumes it once its vehicle's automatic conversion is off)
    let (t, a) = waiting(&|_| always(car("/cars/other", "h265")));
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
