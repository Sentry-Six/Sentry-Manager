//! Generated media, real permissions and a fresh converter across restart.
use super::{generate, tempdir};
use crate::converter::{contracts, jobstore, runtime::{Converter, RuntimeOptions}};
use serde_json::{json, Value};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, sync::{Arc, atomic::{AtomicBool, Ordering}}};

fn chmod(dir: &Path, mode: u32) {
    assert_ne!(unsafe { libc::geteuid() }, 0, "permission tests require an unprivileged process");
    fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
}

fn open(base: &Path, cheap: Arc<AtomicBool>) -> Converter {
    open_with_limit(base, cheap, crate::converter::service::DEFAULT_JOB_CLIP_LIMIT)
}

fn open_with_limit(base: &Path, cheap: Arc<AtomicBool>, limit: usize) -> Converter {
    fs::create_dir_all(base.join("temp")).unwrap();
    let mut options = RuntimeOptions::new(base.join("data"), base.join("temp"), "ffmpeg", "ffprobe");
    options.auto_timer = false;
    options.tune = Some(Box::new(move |service| service.job_clip_limit = limit));
    options.is_cheap_now = Some(Arc::new(move |_| Some(cheap.load(Ordering::SeqCst))));
    Converter::open(options).unwrap()
}

fn config(base: &Path, separate: bool) -> Value {
    json!({"sourceRoot":base.join("footage"), "destinationRoot":separate.then(|| base.join("copies")),
        "outputMode":if separate {"separate"} else {"replace"}, "replacementConfirmed":!separate,
        "codec":"h265", "profileId":"balanced", "includedGroups":["RecentClips"], "networkMode":"direct",
        "verifyMode":"quick", "concurrency":2})
}

const NAME: &str = "2020-01-01_12-00-00-front.mp4";

#[test]
fn folder_scope_keep_window_skips_young_sidecars_and_retains_old_replace_assets_read_only() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let young = base.join("footage/SentryClips/2099-01-01_12-00-00");
    let old = base.join("footage/SentryClips/2020-01-01_12-00-00");
    for event in [&old, &young] {
        fs::create_dir_all(event).unwrap();
        fs::write(event.join("event.json"), b"{}").unwrap();
        fs::write(event.join("thumb.png"), b"generated thumbnail fixture").unwrap();
    }
    generate(&young.join("2099-01-01_12-00-00-front.mp4"), &[400; 4]);
    chmod(&young, 0o555);
    chmod(&old, 0o555);
    let mut setup = config(base, false);
    setup["includedGroups"] = json!(["SentryClips"]);
    setup["keepRecent"] = json!({"days":30,"zone":"America/New_York"});
    let converter = open(base, Arc::new(AtomicBool::new(true)));
    converter.start().unwrap();
    converter.auto.configure(&json!({"enabled":true, "config":setup})).unwrap();
    converter.auto.check_now();
    let id = converter.auto.get_state()["status"]["lastJobId"].as_str().expect("old assets can be retained in place").to_owned();
    let done = converter.service.when_idle(&id).unwrap();
    assert_eq!(done["state"], "completed", "{done}");
    let items = done["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|i| i["eventId"] == "2020-01-01_12-00-00" && i["resultCode"] == "asset-retained"));
    assert!(done["folderWarning"].is_null());
    for event in [&old, &young] {
        assert_eq!(fs::read(event.join("event.json")).unwrap(), b"{}");
        chmod(event, 0o755);
    }
    converter.shutdown();
}

#[test]
fn folder_scope_blocked_full_batch_cannot_starve_later_writable_clips_or_lose_waits() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let group = base.join("footage/RecentClips");
    let locked = group.join("2020-01-01");
    let writable = group.join("2020-01-02");
    fs::create_dir_all(&locked).unwrap();
    fs::create_dir(&writable).unwrap();
    generate(&locked.join(NAME), &[400; 48]);
    let original = fs::read(locked.join(NAME)).unwrap();
    let second = "2020-01-01_12-01-00-front.mp4";
    fs::write(locked.join(second), &original).unwrap();
    fs::write(writable.join(NAME), &original).unwrap();
    chmod(&locked, 0o555);
    let converter = open_with_limit(base, Arc::new(AtomicBool::new(true)), 2);
    converter.start().unwrap();
    let mut setup = config(base, false);
    setup["keepRecent"] = json!({"days":30,"zone":"America/New_York"});
    converter.auto.configure(&json!({"enabled":true,"config":setup,"catchUp":true})).unwrap();
    converter.auto.check_now();
    let run_part = || {
        let status = converter.auto.get_state()["status"].clone();
        if let Some(id) = status["activeJobId"].as_str() { converter.service.when_idle(id).unwrap(); }
        converter.auto.tick();
    };
    for _ in 0..4 { run_part(); }
    assert!(fs::metadata(writable.join(NAME)).unwrap().len() < original.len() as u64, "writable footage after a full page of waits must publish");
    assert_eq!(fs::read(locked.join(NAME)).unwrap(), original);
    let before_repair = converter.service.list().unwrap();
    assert!(before_repair.iter().any(|j| j["items"].as_array().is_some_and(|items| items.iter().any(|i| i["resultCode"] == "folder-not-writable"))));
    chmod(&locked, 0o755);
    for _ in 0..5 { run_part(); }
    for name in [NAME, second] {
        assert!(fs::metadata(locked.join(name)).unwrap().len() < original.len() as u64, "the original wait must retry after repair");
    }
    converter.shutdown();
}

#[test]
fn a_clip_in_a_folder_its_share_refuses_waits_unconverted_and_goes_on_after_the_repair() {
    // the last folder is tried at the start, one in the middle only before its own clip
    for refused in ["2020-01-03", "2020-01-02"] {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let days = ["2020-01-01", "2020-01-02", "2020-01-03"].map(|day| base.join("footage/RecentClips").join(day));
        for day in &days { fs::create_dir_all(day).unwrap(); }
        generate(&days[0].join(NAME), &[400; 48]);
        let original = fs::read(days[0].join(NAME)).unwrap();
        for day in &days[1..] { fs::write(day.join(NAME), &original).unwrap(); }
        let locked = days.iter().find(|day| day.ends_with(refused)).unwrap();
        let share = crate::converter::testutil::RefusingShare::new(&base.join("footage"));
        share.refuse(&[locked]);
        let converter = open(base, Arc::new(AtomicBool::new(true)));
        let id = converter.service.start(&config(base, false)).unwrap();
        let job = converter.service.when_idle(&id).unwrap();
        assert_eq!(job["state"], "paused", "{refused}: {job}");
        assert_eq!(job["permissionBlock"]["readOnlyCount"], 1, "{refused}: {job}");
        assert_eq!(job["permissionBlock"]["roots"][0]["folders"][0]["refusedByServer"], true, "{refused}: {job}");
        for item in job["items"].as_array().unwrap() {
            if item["relativePath"].as_str().unwrap().contains(refused) {
                assert_eq!((&item["state"], &item["resultCode"]), (&json!("skipped"), &json!("folder-not-writable")));
                assert!(item["encoder"].is_null() && item["timings"].is_null(), "nothing is converted that cannot be saved: {item}");
            } else { assert_eq!(item["state"], "completed", "{refused}: {item}"); }
        }
        assert_eq!(fs::read(locked.join(NAME)).unwrap(), original);
        share.refuse(&[]);
        converter.service.resume(&id).unwrap();
        let done = converter.service.when_idle(&id).unwrap();
        assert_eq!(done["state"], "completed", "{refused}: {done}");
        assert!(fs::metadata(locked.join(NAME)).unwrap().len() < original.len() as u64);
        converter.shutdown();
    }
}

#[test]
fn a_healthy_share_is_tried_by_the_start_and_before_each_clip_only() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let days = ["2020-01-01", "2020-01-02", "2020-01-03"].map(|day| base.join("footage/RecentClips").join(day));
    for day in &days { fs::create_dir_all(day).unwrap(); }
    generate(&days[0].join(NAME), &[400; 48]);
    for day in &days[1..] { fs::copy(days[0].join(NAME), day.join(NAME)).unwrap(); }
    let share = crate::converter::testutil::RefusingShare::new(&base.join("footage"));
    let converter = open(base, Arc::new(AtomicBool::new(true)));
    let id = converter.service.start(&config(base, false)).unwrap();
    let job = converter.service.when_idle(&id).unwrap();
    assert_eq!(job["state"], "completed", "{job}");
    assert_eq!(job["folderWarning"]["storage"]["blocked"], false, "a passed storage check is not a folder warning: {job}");
    assert_eq!(share.tried().iter().filter(|dir| **dir == days[1]).count(), 2);
    converter.shutdown();
}

#[test]
fn a_paused_job_names_the_folder_its_share_refuses_again_after_a_restart() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let days = ["2020-01-01", "2020-01-02", "2020-01-03"].map(|day| base.join("footage/RecentClips").join(day));
    for day in &days { fs::create_dir_all(day).unwrap(); }
    generate(&days[0].join(NAME), &[400; 48]);
    for day in &days[1..] { fs::copy(days[0].join(NAME), day.join(NAME)).unwrap(); }
    let footage = base.join("footage");
    let share = crate::converter::testutil::RefusingShare::new(&footage);
    share.refuse(&[&days[1]]);
    let mut setup = config(base, false);
    setup["keepRecent"] = json!({"days":30,"zone":"America/New_York"});
    let converter = open(base, Arc::new(AtomicBool::new(true)));
    converter.start().unwrap();
    converter.auto.configure(&json!({"enabled":true,"config":setup,"catchUp":true})).unwrap();
    converter.auto.check_now();
    let id = converter.auto.get_state()["status"]["lastJobId"].as_str().unwrap().to_owned();
    assert_eq!(converter.service.when_idle(&id).unwrap()["permissionBlock"]["readOnlyCount"], 1);
    converter.shutdown();
    drop(converter);
    // a new process has not been refused anything yet
    crate::converter::folder_access::forget_refused(&footage);
    let converter = open(base, Arc::new(AtomicBool::new(true)));
    converter.start().unwrap();
    let job = converter.service.get(&id).unwrap();
    assert_eq!((&job["state"], &job["permissionBlock"]["readOnlyCount"]), (&json!("paused"), &json!(1)), "{job}");
    crate::converter::folder_access::forget_refused(&footage);
    let refusal = converter.service.resume(&id).unwrap_err();
    assert!(refusal.is("FOLDERS_NOT_WRITABLE") && refusal.detail.as_ref().unwrap().contains("2020-01-02"), "{refusal:?}");
    converter.shutdown();
}

#[test]
fn folder_scope_build44_resume_finds_writable_video_after_the_saved_cursor() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let group = base.join("footage/RecentClips");
    let locked = group.join("2020-01-01");
    let writable = group.join("2020-01-02");
    fs::create_dir_all(&locked).unwrap();
    fs::create_dir(&writable).unwrap();
    generate(&locked.join(NAME), &[400; 48]);
    let original = fs::read(locked.join(NAME)).unwrap();
    fs::write(writable.join(NAME), &original).unwrap();
    chmod(&locked, 0o555);
    let mut setup = config(base, false);
    setup["autoConvert"] = json!(true);
    setup["keepRecent"] = json!({"days":30,"zone":"America/New_York"});
    let before = open(base, Arc::new(AtomicBool::new(true)));
    let path = locked.join(NAME);
    let meta = fs::metadata(&path).unwrap();
    let rel = format!("RecentClips/2020-01-01/{NAME}");
    let job = before.store.create(json!({"state":"paused","config":setup,"discoveryComplete":true,"moreAfter":rel,
        "permissionBlock":crate::converter::folder_access::scan(&setup),"counters":contracts::create_empty_counters(),
        "items":[{"id":"item-000001","state":"skipped","kind":"video","group":"RecentClips","eventId":null,
            "timestampKey":"2020-01-01_12-00-00","camera":"front","sourcePath":path,"relativePath":rel,
            "sourceBytes":meta.len(),"mtimeMs":jobstore::mtime_ms(&meta),"resultCode":"folder-not-writable",
            "failure":{"code":"folder-not-writable","retryable":true}}]}).as_object().unwrap()).unwrap();
    before.shutdown();
    drop(before);
    let converter = open(base, Arc::new(AtomicBool::new(false)));
    converter.start().unwrap();
    converter.service.when_idle(job.id()).unwrap();
    converter.service.pause(job.id()).unwrap();
    assert!(converter.service.resume_folder_wait(job.id()).unwrap_err().is("JOB_NOT_PAUSED"), "an explicit user pause owns Resume");
    converter.service.resume(job.id()).expect("the Build 44 permission pause has a writable continuation");
    converter.service.when_idle(job.id()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    chmod(&locked, 0o755);
    converter.shutdown();
}

#[test]
fn folder_scope_manual_parts_retry_the_repaired_page_while_another_page_is_still_locked() {
    use std::time::{Duration, Instant};
    let dir = tempdir().unwrap();
    let base = dir.path();
    let group = base.join("footage/RecentClips");
    let folders = ["a", "b", "c"].map(|name| group.join(name));
    for folder in &folders { fs::create_dir_all(folder).unwrap(); }
    generate(&folders[2].join(NAME), &[400; 48]);
    let original = fs::read(folders[2].join(NAME)).unwrap();
    for folder in &folders[..2] {
        fs::write(folder.join(NAME), &original).unwrap();
        chmod(folder, 0o555);
    }
    let converter = open_with_limit(base, Arc::new(AtomicBool::new(true)), 1);
    converter.start().unwrap();
    converter.service.start(&config(base, false)).unwrap();
    let wait_for_pause = || {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(job) = converter.service.list().unwrap().into_iter().find(|j| j["state"] == "paused" && j["permissionBlock"].is_object()) {
                return job;
            }
            assert!(Instant::now() < until, "waiting for the manual run to drain");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let paused = wait_for_pause();
    assert!(fs::metadata(folders[2].join(NAME)).unwrap().len() < original.len() as u64);
    let blocked = Path::new(paused["items"][0]["sourcePath"].as_str().unwrap()).parent().unwrap();
    let other = folders[..2].iter().find(|f| f.as_path() != blocked).unwrap();
    chmod(other, 0o755);
    let id = paused["id"].as_str().unwrap();
    converter.service.resume(id).unwrap();
    converter.service.when_idle(id).unwrap();
    let again = wait_for_pause();
    assert!(fs::metadata(other.join(NAME)).unwrap().len() < original.len() as u64);
    assert_eq!(fs::read(blocked.join(NAME)).unwrap(), original);
    chmod(blocked, 0o755);
    let id = again["id"].as_str().unwrap();
    converter.service.resume(id).unwrap();
    assert_eq!(converter.service.when_idle(id).unwrap()["state"], "completed");
    assert!(fs::metadata(blocked.join(NAME)).unwrap().len() < original.len() as u64);
    converter.shutdown();
}

#[test]
fn folder_scope_build44_young_asset_pause_resumes_on_schedule_and_publishes_the_next_part() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempdir().unwrap();
    let base = dir.path();
    let supplied = std::env::var_os("LEAN_KEEP_FOLDER_FIXTURE").map(std::path::PathBuf::from);
    let root = supplied.clone().unwrap_or_else(|| base.join("footage"));
    let stamp = "2099-12-01_12-00-00";
    let event = root.join("SentryClips").join(stamp);
    let recent = root.join("RecentClips");
    fs::create_dir_all(&recent).unwrap();
    if supplied.is_some() {
        let meta = fs::metadata(&event).unwrap();
        assert_eq!((meta.uid(), meta.gid(), meta.mode() & 0o777), (0, 0, 0o755));
    } else {
        fs::create_dir_all(&event).unwrap();
        fs::write(event.join("event.json"), b"{}").unwrap();
        chmod(&event, 0o555);
    }
    let clip = recent.join(NAME);
    generate(&clip, &[400; 48]);
    let original = fs::read(&clip).unwrap();
    let mut setup = config(base, false);
    setup["sourceRoot"] = json!(root);
    setup["autoConvert"] = json!(true);
    setup["includedGroups"] = json!(["SentryClips","RecentClips"]);
    setup["keepRecent"] = json!({"days":30,"zone":"America/New_York"});
    let cheap = Arc::new(AtomicBool::new(false));
    let before = open(base, cheap.clone());
    before.start().unwrap();
    before.auto.configure(&json!({"enabled":true,"config":setup,"window":{"follow":"off-peak"},"catchUp":false})).unwrap();
    let sidecar = event.join("event.json");
    let meta = fs::metadata(&sidecar).unwrap();
    let rel = format!("SentryClips/{stamp}/event.json");
    let legacy = before.store.create(json!({"state":"paused","config":setup,"discoveryComplete":true,"moreAfter":rel,
        "permissionBlock":{"roots":[],"readOnlyCount":1,"processUid":99,"processGid":100,"hint":"Check folder permissions"},
        "counters":contracts::create_empty_counters(),"items":[{"id":"item-000001","state":"skipped","kind":"asset",
        "group":"SentryClips","eventId":stamp,"assetType":"event-json","sourcePath":sidecar,"relativePath":rel,
        "sourceBytes":meta.len(),"mtimeMs":jobstore::mtime_ms(&meta),"resultCode":"folder-not-writable",
        "failure":{"code":"folder-not-writable","retryable":true}}]}).as_object().unwrap()).unwrap();
    before.shutdown();
    drop(before);
    let converter = open(base, cheap.clone());
    converter.start().unwrap();
    converter.service.when_idle(legacy.id()).unwrap();
    let outside = converter.service.get(legacy.id()).unwrap();
    assert_eq!(outside["state"], "paused");
    assert!(outside["permissionBlock"].is_null(), "the electricity window owns this delay; the young folder needs no repair");
    assert_eq!(outside["folderWarning"]["readOnlyCount"].as_u64().unwrap_or(0), 0);
    converter.shutdown();
    drop(converter);
    let converter = open(base, cheap.clone());
    converter.start().unwrap();
    let outside = converter.service.when_idle(legacy.id()).unwrap();
    assert_eq!(outside["state"], "paused");
    assert!(outside["permissionBlock"].is_null());
    cheap.store(true, Ordering::SeqCst);
    converter.auto.tick();
    let released = converter.service.when_idle(legacy.id()).unwrap();
    assert_eq!(released["items"][0]["resultCode"], "auto-deferred", "{released}");
    assert!(released["permissionBlock"].is_null());
    assert_eq!(released["folderWarning"]["readOnlyCount"].as_u64().unwrap_or(0), 0);
    converter.auto.tick();
    let id = converter.auto.get_state()["status"]["lastJobId"].as_str().unwrap().to_owned();
    assert_ne!(id, legacy.id());
    let next = converter.service.when_idle(&id).unwrap();
    assert_eq!(next["items"].as_array().unwrap().len(), 1);
    assert_eq!(next["items"][0]["resultCode"], "converted");
    assert!(fs::metadata(clip).unwrap().len() < original.len() as u64);
    assert_eq!(fs::read(sidecar).unwrap(), b"{}");
    if supplied.is_none() { chmod(&event, 0o755); }
    converter.shutdown();
}

#[test]
fn writable_clips_publish_and_partial_repairs_resume_the_same_job() {
    for separate in [false, true] {
        let dir = tempdir().unwrap();
        let base = dir.path();
        let source = base.join("footage/RecentClips");
        let destination = if separate { base.join("copies/RecentClips") } else { source.clone() };
        for day in ["a", "b", "c"] {
            fs::create_dir_all(source.join(day)).unwrap();
            fs::create_dir_all(destination.join(day)).unwrap();
        }
        generate(&source.join("a").join(NAME), &[400; 48]);
        let original = fs::read(source.join("a").join(NAME)).unwrap();
        for day in ["b", "c"] { fs::write(source.join(day).join(NAME), &original).unwrap(); }
        // Two separate output folders, or the two actual source folders in replace mode.
        for day in ["a", "b"] { chmod(&destination.join(day), 0o555); }
        let converter = open(base, Arc::new(AtomicBool::new(true)));
        converter.start().unwrap();
        let setup = config(base, separate);
        converter.auto.configure(&json!({"enabled":true, "config":setup, "catchUp":true})).unwrap();
        converter.auto.check_now();
        let state = converter.auto.get_state();
        let id = state["status"]["active"][setup["sourceRoot"].as_str().unwrap()]["jobId"]
            .as_str().expect("mixed permissions must allow an automatic start");
        converter.service.when_idle(id).unwrap();
        let paused = converter.service.get(id).unwrap();
        assert_eq!(paused["state"], "paused", "{paused}");
        assert_eq!(paused["permissionBlock"]["readOnlyCount"], 2);
        let items = paused["items"].as_array().unwrap();
        assert_eq!(items.iter().filter(|i| i["state"] == "completed" && i["resultCode"] == "converted").count(), 1);
        assert_eq!(items.iter().filter(|i| i["state"] == "skipped" && i["resultCode"] == "folder-not-writable" && i["failure"]["retryable"] == true).count(), 2);
        for day in ["a", "b"] {
            assert_eq!(fs::read(source.join(day).join(NAME)).unwrap(), original);
            assert_eq!(fs::read_dir(destination.join(day)).unwrap().count(), usize::from(!separate));
        }
        assert!(fs::metadata(destination.join("c").join(NAME)).unwrap().len() < original.len() as u64);
        assert!(converter.service.resume(id).unwrap_err().is("FOLDERS_NOT_WRITABLE"));
        chmod(&destination.join("a"), 0o755);
        converter.auto.tick();
        converter.service.when_idle(id).unwrap();
        let partial = converter.service.get(id).unwrap();
        assert_eq!(partial["state"], "paused", "{partial}");
        assert_eq!(partial["counters"]["files"], 2);
        assert_eq!(partial["permissionBlock"]["readOnlyCount"], 1);
        converter.auto.tick();
        let source_status = || converter.auto.get_state()["status"]["sources"][setup["sourceRoot"].as_str().unwrap()].clone();
        assert_eq!(source_status()["blocked"], true);
        // The owner can take over a permission pause. The next tick must respect it.
        converter.service.pause(id).unwrap();
        chmod(&destination.join("b"), 0o755);
        converter.auto.tick();
        assert_eq!(converter.service.get(id).unwrap()["state"], "paused");
        assert_ne!(source_status()["blocked"], true, "the remaining pause belongs to the owner");
        converter.service.resume(id).unwrap();
        converter.service.when_idle(id).unwrap();
        let done = converter.service.get(id).unwrap();
        assert_eq!(done["state"], "completed", "{done}");
        assert_eq!(done["counters"]["files"], 3);
        assert!(done["permissionBlock"].is_null() && done["folderWarning"].is_null());
        for item in done["items"].as_array().unwrap() {
            assert_eq!(item["resultCode"], "converted");
            assert_eq!(item["attempts"], 1);
            let output = Path::new(item["outputPath"].as_str().unwrap());
            assert_eq!(fs::read_dir(output.parent().unwrap()).unwrap().count(), 1);
            assert!(fs::metadata(output).unwrap().len() < original.len() as u64);
            if separate { assert_eq!(fs::read(item["sourcePath"].as_str().unwrap()).unwrap(), original); }
        }
        converter.shutdown();
    }
}

#[test]
fn build30_pause_restarts_inside_the_electricity_window_with_newer_folder_still_locked() {
    let dir = tempdir().unwrap();
    let base = dir.path();
    let group = base.join("footage/RecentClips");
    let locked = group.join("2026-11-27");
    fs::create_dir_all(&locked).unwrap();
    generate(&group.join(NAME), &[400; 48]);
    let cheap = Arc::new(AtomicBool::new(false));
    let mut setup = config(base, false);
    setup["autoConvert"] = json!(true);
    let before = open(base, cheap.clone());
    before.start().unwrap();
    before.auto.configure(&json!({"enabled":true, "config":setup, "window":{"follow":"off-peak"}, "catchUp":false})).unwrap();
    chmod(&locked, 0o555);
    let meta = fs::metadata(group.join(NAME)).unwrap();
    // The old manifest has no warning field. Its only queued clip is outside the reported folder.
    let old = before.store.create(json!({"config":setup, "state":"paused", "discoveryComplete":true,
        "counters":contracts::create_empty_counters(),
        "permissionBlock":{"roots":[{"root":base.join("footage"),"role":"Source","readOnlyCount":1,
            "examples":[{"folder":locked,"mode":"0555","ownerUid":1000,"ownerGid":1000}],"unreadable":{"count":0,"examples":[]}}],
            "readOnlyCount":1,"processUid":1000,"processGid":1000,"hint":"Check folder permissions"},
        "items":[{"id":"item-000001","state":"queued","kind":"video","group":"RecentClips","eventId":null,
            "camera":"front","timestampKey":"2020-01-01_12-00-00","attempts":0,"relativePath":format!("RecentClips/{NAME}"),
            "sourcePath":group.join(NAME),"sourceBytes":meta.len(),"mtimeMs":jobstore::mtime_ms(&meta)}]}).as_object().unwrap()).unwrap();
    before.shutdown();
    drop(before);

    let after = open(base, cheap.clone());
    after.start().unwrap();
    after.service.when_idle(old.id()).unwrap();
    assert_eq!(after.service.get(old.id()).unwrap()["state"], "paused", "outside electricity hours");
    cheap.store(true, Ordering::SeqCst);
    after.auto.tick(); // the ordinary timer path, with no owner action
    after.service.when_idle(old.id()).unwrap();
    let done = after.service.get(old.id()).unwrap();
    assert_eq!(done["state"], "completed", "{done}");
    assert_eq!(done["items"][0]["resultCode"], "converted");
    assert!(done["permissionBlock"].is_null());
    assert_eq!(done["folderWarning"]["readOnlyCount"], 1);
    assert_eq!(done["folderWarning"]["roots"][0]["examples"][0]["folder"], json!(locked));
    assert_eq!(fs::read_dir(&locked).unwrap().count(), 0);
    chmod(&locked, 0o755);
    after.shutdown();
}
