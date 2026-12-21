//! The hooks other areas call on `Ops`, /api/stats as index.js builds it,
//! savings from job snapshots and their backfill, the report's diagnostics
//! and heartbeat from the context's parts, crash notes.

use super::*;
use crate::ops::ctx::{ShareStatus, VehicleInfo};
use crate::ops::testing::FakeCtx;

fn ops() -> (Arc<FakeCtx>, Arc<Ops>) {
    ops_with_env(HashMap::new())
}

fn ops_with_env(env: HashMap<String, String>) -> (Arc<FakeCtx>, Arc<Ops>) {
    let ctx = FakeCtx::new();
    *ctx.vehicles.lock().unwrap() = vec![VehicleInfo {
        id: "car".into(),
        name: "Daily Driver".into(),
        roots: vec!["/footage/car".into()],
        source_type: Some("path".into()),
        status: Some(ShareStatus { healthy: true, writable: Some(true), free_bytes: Some(1e9), total_bytes: Some(4e9), ..Default::default() }),
        footage_bytes: Some(3e9),
        recordings: Some(120.0),
        footage_minutes: Some(600.0),
        bin_items: Some(2.0),
        ..Default::default()
    }];
    let o = Ops::new(ctx.clone(), Arc::new(reports::NoNetwork), env);
    (ctx, o)
}

// index.js GET /api/stats: "All servers" with each node's peak, the price, the encoder block
#[test]
fn stats_with_the_nodes_power_and_peaks() {
    let (ctx, o) = ops();
    *ctx.node_powers.lock().unwrap() = vec![node_power::NodeRow { id: "n1".into(), name: "Garage".into(), online: true, power: node_power::clean_report(&json!({ "cpuW": 20, "gpuW": 180, "totalW": 200, "todayWh": 250, "weekWh": 1000 })) }];
    let s = o.stats_answer().unwrap();
    assert_eq!(s["power"]["nodes"][0]["name"], "Garage");
    assert_eq!(s["power"]["nodes"][0]["peakW"], 200);
    assert_eq!(s["power"]["combined"]["servers"], 2);
    assert!(s["power"]["combined"]["peakW"].as_f64().unwrap() >= 200.0);
    assert_eq!(s["price"], Value::Null);
    assert_eq!(s["encoder"], Value::Null);
    // no nodes: the power block as it is
    ctx.node_powers.lock().unwrap().clear();
    assert!(o.stats_answer().unwrap()["power"].get("combined").is_none());
    o.stop();
}

// the sampling timer asks is_busy with the engine locked; a job snapshot holds `converting`
// while it changes the job: is_busy must not wait for it (each would wait for the other)
#[test]
fn is_busy_does_not_wait_for_a_job_change() {
    let (_ctx, o) = ops();
    let held = o.converting.lock().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let o2 = o.clone();
    std::thread::spawn(move || {
        let _ = tx.send(o2.stats.busy_now());
    });
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(true), "busy while a job changes");
    drop(held);
    assert!(!o.stats.busy_now());
    o.stop();
}

// savings.record from the converter's job snapshots; the job's energy counted while it runs
#[test]
fn job_snapshots_record_savings_and_mark_the_job() {
    let (ctx, o) = ops();
    let snap = |running: bool, bytes: f64, clips: f64| JobSnapshot { id: "j1".into(), running, vehicle_id: Some("car".into()), saved_bytes: bytes, clips, ..Default::default() };
    o.job_snapshot(&snap(true, 1000.0, 2.0));
    assert!(o.stats.sampling(), "a running job keeps the monitor sampling");
    o.job_snapshot(&snap(true, 5000.0, 4.0));
    o.job_snapshot(&snap(false, 5000.0, 4.0));
    let v = power::for_vehicle(&ctx.db(), "car").unwrap();
    assert_eq!((v["bytes"].as_f64(), v["clips"].as_f64()), (Some(5000.0), Some(4.0)), "each job adds only what it adds");
    // a job of no vehicle saves nothing anywhere
    o.job_snapshot(&JobSnapshot { id: "j2".into(), vehicle_id: None, saved_bytes: 99.0, ..Default::default() });
    assert_eq!(power::for_vehicle(&ctx.db(), "car").unwrap()["bytes"].as_f64(), Some(5000.0));
    assert_eq!(o.job_energy("nothing"), Value::Null);
    // the benchmark's meter: nothing measured in no time
    let t = o.meter_start();
    assert_eq!(o.meter_stop(t), None);
    o.stop();
}

// two jobs at once: each stays counted whichever reports last
#[test]
fn jobs_that_run_at_the_same_time_are_all_counted() {
    let (_ctx, o) = ops();
    let snap = |id: &str, running: bool| o.job_snapshot(&JobSnapshot { id: id.into(), running, ..Default::default() });
    let jobs = || o.converting.lock().unwrap().jobs.clone();
    for id in ["a", "b", "a", "b"] {
        snap(id, true);
    }
    assert_eq!(jobs(), ["a", "b"]);
    snap("a", false);
    assert_eq!(jobs(), ["b"]);
    snap("b", false);
    assert!(jobs().is_empty());
    o.stop();
}

// a dismissed "disk is nearly full" alert: not raised again by a restart, but once the disk
// had room in between
#[test]
fn a_dismissed_full_disk_alert_stays_away_over_a_restart_until_there_is_room_again() {
    let (ctx, o) = ops();
    let raise = |o: &Ops, n: i64| o.notes.raise(&store::Note::new("server", "warning", format!("Data volume is {n}% full")).key("server:fs-full:Data volume")).unwrap();
    let disk = |used: i64| json!({ "filesystems": [{ "label": "Data volume", "vehicle": false, "totalB": 100, "usedB": used, "freeB": 100 - used, "reachable": true }] });
    let id = raise(&o, 92).unwrap();
    o.notes.dismiss(id as f64).unwrap();
    o.stop();
    let o = Ops::new(ctx.clone(), Arc::new(reports::NoNetwork), HashMap::new());
    assert_eq!(raise(&o, 93), None, "the same full disk after a restart");
    o.forget_full_disks(&disk(93));
    o.forget_full_disks(&json!({ "filesystems": [] }));
    assert_eq!(raise(&o, 93), None);
    o.forget_full_disks(&disk(50));
    assert!(raise(&o, 91).is_some(), "there was room in between: news");
    o.stop();
}

// savings by month: backfilled at the start from the job history
#[test]
fn savings_backfill_at_the_start() {
    let ctx = FakeCtx::new();
    let finished = 1_767_225_600_000i64;
    {
        let db = ctx.db();
        db.execute_batch("CREATE TABLE jobs (id INTEGER PRIMARY KEY AUTOINCREMENT, type TEXT NOT NULL, vehicle_id TEXT, status TEXT NOT NULL, title TEXT NOT NULL, detail TEXT, started_at INTEGER NOT NULL, finished_at INTEGER, result TEXT, external_id TEXT);").unwrap();
        db.execute("INSERT INTO jobs (type, status, title, started_at, finished_at, external_id) VALUES ('conversion', 'done', 't', ?1, ?2, 'converter:old')", [1_767_000_000_000i64, finished]).unwrap();
        store::set(&db, "savings", &json!({ "vehicles": { "car": { "bytes": 10, "clips": 1 } }, "jobs": { "old": { "vehicleId": "car", "bytes": 10, "clips": 1 } } })).unwrap();
        use chrono::Datelike;
        let d = stats::energy::local_date(finished);
        assert_eq!(month_of_job(&db, "old").unwrap(), Some(format!("{:04}-{:02}", d.year(), d.month())));
        assert_eq!(month_of_job(&db, "none").unwrap(), None);
    }
    let o = Ops::new(ctx.clone(), Arc::new(reports::NoNetwork), HashMap::new());
    let s = store::get(&ctx.db(), "savings").unwrap().unwrap();
    assert!(s["monthsSince"].as_f64().is_some(), "backfilled once");
    assert_eq!(s["months"]["car"].as_object().unwrap().values().map(|m| m["bytes"].as_f64().unwrap()).sum::<f64>(), 10.0);
    o.stop();
}

// the report's diagnostics and heartbeat, built from the context's parts, pass the payload schema
#[test]
fn diagnostics_and_heartbeat_from_the_parts() {
    let (ctx, o) = ops_with_env(super::testing::receiver_env());
    store::set(&ctx.db(), "can", &json!({ "enabled": true })).unwrap();
    let pl = o.reports.build_payload("heartbeat", None, None, false, None).unwrap();
    let h = &pl["heartbeat"];
    assert_eq!(h["vehicles"], 1);
    assert_eq!(h["footageSeconds"], 36000);
    assert_eq!(h["recordings"], 120);
    assert_eq!(h["features"]["can"], true);
    assert_eq!(h["freeBytes"], 1_000_000_000i64);
    let d = diag::diagnostics(&o);
    for k in ["system", "storage", "counts", "jobs", "converter", "settings", "features", "health", "logs", "crashes", "can"] {
        assert!(d.get(k).is_some(), "{k}");
    }
    assert_eq!(d["counts"]["binItems"], 2);
    assert_eq!(d["storage"]["footage"][0]["root"], "/footage/car");
    let support = o.reports.build_payload("support", None, None, true, None).unwrap();
    assert!(support["diagnostics"]["system"].is_object());
    o.stop();
}

// index.js: a 500 from a route is noted as a crash ('error'), kept locally
#[test]
fn server_errors_are_noted() {
    let (_ctx, o) = ops_with_env(super::testing::receiver_env());
    o.note_server_error("TypeError", "x is undefined", "at y");
    let c = o.reports.recent_crashes();
    assert_eq!(c.len(), 1);
    assert_eq!((c[0]["name"].clone(), c[0]["source"].clone()), (json!("TypeError"), json!("error")));
    o.note_crash("Error", "boom", "");
    assert_eq!(o.reports.recent_crashes()[1]["source"], "crash");
    o.stop();
}

// the RAPL keep-alive asks only when supervised and wanted; a reading reaches the engine
#[test]
fn rapl_keepalive_and_readings() {
    let (ctx, o) = ops();
    o.rapl_keepalive();
    assert_eq!(*ctx.rapl_requests.lock().unwrap(), 0, "not supervised: nothing to ask");
    o.rapl_reading(&json!({ "at": 1, "packages": [{ "name": "package-0", "energyUj": 5 }] }));
    o.stop();
}

// a finished job's savings that could not be kept (manager.db, or its vehicle could not be
// read) are tried again once a minute, in the month they were saved in
#[test]
fn savings_not_kept_are_tried_again_in_their_month() {
    let (ctx, o) = ops();
    let at = chrono::NaiveDate::from_ymd_opt(2025, 6, 10).unwrap().and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp_millis();
    ctx.db().execute_batch("CREATE TEMP TRIGGER refused BEFORE INSERT ON settings WHEN NEW.key = 'savings' BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;").unwrap();
    o.job_snapshot(&JobSnapshot { id: "j1".into(), vehicle_id: Some("car".into()), saved_bytes: 700.0, clips: 7.0, at_ms: Some(at), ..Default::default() });
    ctx.vehicles_unread.store(true, std::sync::atomic::Ordering::SeqCst);
    o.job_snapshot(&JobSnapshot { id: "j2".into(), vehicle_unread: true, source_root: "/footage/car/TeslaCam".into(), saved_bytes: 300.0, clips: 3.0, at_ms: Some(at), ..Default::default() });
    o.retry_savings();
    assert_eq!(power::for_vehicle(&ctx.db(), "car").unwrap()["bytes"].as_f64(), Some(0.0), "not while manager.db refuses");
    ctx.db().execute_batch("DROP TRIGGER refused;").unwrap();
    o.retry_savings();
    assert_eq!(power::for_vehicle(&ctx.db(), "car").unwrap()["bytes"].as_f64(), Some(700.0), "the vehicle of j2 is not known yet");
    ctx.vehicles_unread.store(false, std::sync::atomic::Ordering::SeqCst);
    o.retry_savings();
    o.retry_savings();
    assert_eq!(power::for_vehicle(&ctx.db(), "car").unwrap(), json!({ "bytes": 1000, "clips": 10 }));
    let month = &store::get(&ctx.db(), "savings").unwrap().unwrap()["months"]["car"];
    let m = chrono::Local.timestamp_millis_opt(at).unwrap();
    use chrono::{Datelike, TimeZone};
    assert_eq!(month[format!("{}-{:02}", m.year(), m.month())], json!({ "bytes": 1000, "clips": 10 }));
    o.stop();
}

// a job listed again at the start while the vehicles cannot be read, that adds nothing to what
// it already added, is not kept to try again (the retries stay for what is still owed)
#[test]
fn a_snapshot_that_adds_nothing_is_not_kept_while_the_vehicles_are_unread() {
    let (ctx, o) = ops();
    o.job_snapshot(&JobSnapshot { id: "j1".into(), vehicle_id: Some("car".into()), saved_bytes: 500.0, clips: 5.0, ..Default::default() });
    o.job_snapshot(&JobSnapshot { id: "j1".into(), vehicle_unread: true, source_root: "/footage/car/TeslaCam".into(), saved_bytes: 500.0, clips: 5.0, ..Default::default() });
    assert!(o.pending.lock().unwrap().is_empty(), "nothing is owed");
    o.job_snapshot(&JobSnapshot { id: "j1".into(), vehicle_unread: true, source_root: "/footage/car/TeslaCam".into(), saved_bytes: 800.0, clips: 8.0, ..Default::default() });
    assert_eq!(o.pending.lock().unwrap().len(), 1, "what it adds is owed");
    o.retry_savings();
    assert!(o.pending.lock().unwrap().is_empty());
    assert_eq!(power::for_vehicle(&ctx.db(), "car").unwrap(), json!({ "bytes": 800, "clips": 8 }));
    o.stop();
}

// savings that cannot be kept are said once; what a report or the stats cannot read is unknown
#[test]
fn savings_not_kept_are_said_once_and_unread_settings_are_unknown_or_an_error() {
    let (ctx, o) = ops();
    ctx.db().execute_batch("CREATE TEMP TRIGGER refused BEFORE INSERT ON settings WHEN NEW.key = 'savings' BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;").unwrap();
    let snap = |bytes: f64| JobSnapshot { id: "j1".into(), running: false, vehicle_id: Some("car".into()), saved_bytes: bytes, clips: 1.0, ..Default::default() };
    o.job_snapshot(&snap(1000.0));
    o.job_snapshot(&snap(2000.0));
    let said = ctx.logs.lock().unwrap().iter().filter(|(_, _, t)| t.starts_with("Space saved by conversions is not counted")).count();
    assert_eq!(said, 1);
    ctx.db().execute_batch("DROP TRIGGER refused;").unwrap();
    o.job_snapshot(&snap(3000.0));
    assert_eq!(power::for_vehicle(&ctx.db(), "car").unwrap()["bytes"].as_f64(), Some(3000.0));
    let features = |d: &Value| json!([d["features"]["can"]["enabled"], d["features"]["can"]["vehicles"], d["features"]["metrics"], d["features"]["nodes"]]);
    assert_eq!(features(&diag::diagnostics(&o)), json!([false, 0, false, 0]), "not set: off, none");
    ctx.db().execute_batch("CREATE TABLE gone (x); ALTER TABLE settings RENAME TO settings_kept; CREATE VIEW settings AS SELECT * FROM gone; DROP TABLE gone;").unwrap();
    assert!(o.stats_answer().is_err(), "no answer without the price it could not read");
    let d = diag::diagnostics(&o);
    assert_eq!(d["settings"]["appearance"], Value::Null);
    assert_eq!(features(&d), json!([null, null, null, null]), "not read: unknown, never off or none");
    assert!(ctx.logs.lock().unwrap().iter().any(|(_, _, t)| t.starts_with("Diagnostics: what manager.db could not give is left out")));
    o.stop();
}

// a heartbeat cannot say "unknown" (its numbers and switches go out as 0 or off): none is made
// while manager.db cannot give its savings or the CAN switch
#[test]
fn a_heartbeat_whose_savings_or_can_switch_cannot_be_read_is_an_error_never_nothing_saved_or_can_off() {
    let (ctx, o) = ops();
    o.job_snapshot(&JobSnapshot { id: "j1".into(), running: false, vehicle_id: Some("car".into()), saved_bytes: 1000.0, clips: 1.0, ..Default::default() });
    store::set(&ctx.db(), "can", &json!({ "enabled": true })).unwrap();
    let h = diag::heartbeat(&o).unwrap();
    assert_eq!((h["spaceSavedBytes"].as_f64(), &h["features"]["can"]), (Some(1000.0), &json!(true)));
    let unreadable = |key: &str| ctx.db().execute_batch(&format!("DROP VIEW IF EXISTS temp.settings; CREATE TEMP VIEW settings AS SELECT key, CASE WHEN key = '{key}' THEN json('{{') ELSE value END AS value FROM main.settings;")).unwrap();
    unreadable("savings");
    assert!(diag::heartbeat(&o).is_err(), "not nothing saved");
    unreadable("can");
    assert!(diag::heartbeat(&o).is_err(), "not CAN off");
    ctx.db().execute_batch("DROP VIEW temp.settings;").unwrap();
    assert!(diag::heartbeat(&o).is_ok());
    o.stop();
}
