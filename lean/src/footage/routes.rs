//! The footage area's routes (index.js), field for field: vehicles and
//! shares, scan, protect, Move to trash, the Recycle Bin, cleanup policies,
//! the footage check and stars. Access (signed in, admin, the CSRF header)
//! is core's: it has checked them before `handle` is called; a route that
//! wants the password again asks `Caller::require_confirmed`, as Node.

use super::bin;
use super::ctx::{Caller, Fail, Level, Res};
use super::js;
use super::mdb::DbResult;
use super::vehicles::{describe_source, is_inside, real_root_quick, Vehicle, VehicleEvent};
use crate::app::App;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What a route answers.
pub enum Reply {
    Json(Value),
    /// a picture for a bin item: the file, made from a clip when `clip`
    Thumbnail { file: PathBuf, clip: bool },
}

fn ok(v: Value) -> Option<Res<Reply>> {
    Some(Ok(Reply::Json(v)))
}

fn fail<T>(f: Fail) -> Option<Res<T>> {
    Some(Err(f))
}

/// The vehicle; 404 when there is none, an error when manager.db could not read the list.
fn vehicle_or_404(app: &App, id: &str) -> Res<Vehicle> {
    app.vehicles.try_get(id)?.ok_or_else(|| Fail::new(404, "No such vehicle."))
}

/// Refused while a conversion has a clip of this vehicle in hand: its folder would be taken away
/// (or become another share) between two steps of that clip. A paused conversion has none in hand.
/// (Not while the share is down: nothing can be worked on there, and the conversion waiting for
/// it may be waiting for just this change.)
fn not_converting(app: &App, v: &Vehicle) -> Res<()> {
    if !app.vehicles.share(&v.id).is_some_and(|s| s.is_healthy()) {
        return Ok(());
    }
    let busy = app.core.busy_paths();
    if busy.is_empty() {
        return Ok(());
    }
    // (a conversion names its clips by the folder's real path)
    let real = real_root_quick(&v.root, true);
    if busy.iter().any(|p| is_inside(p, &v.root) || real.as_ref().is_some_and(|r| is_inside(p, r))) {
        return Err(Fail::new(409, "A conversion is working on this vehicle's footage. Pause it first and wait until it is paused, or cancel it."));
    }
    Ok(())
}

macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return Some(Err(Fail::from(e))),
        }
    };
}

/// What the open pages were last told of a share: its status without its times and space, its free
/// and total bytes, and when.
struct Told {
    shown: Value,
    space: [Option<f64>; 2],
    at: Instant,
}

/// Space alone is told once it moved this much, and this long after the last time at the soonest (a
/// conversion moves it all the time).
const SPACE_STEP: f64 = (1u64 << 30) as f64;
const SPACE_EVERY: Duration = Duration::from_secs(300);

/// Whether a share's status is news to the open pages (then it counts as told). A share is checked
/// every 30 s, and each time they are told, every page loads its vehicles again.
fn news(told: &mut HashMap<String, Told>, id: &str, status: &Value, now: Instant) -> bool {
    let space = ["freeBytes", "totalBytes"].map(|k| status[k].as_f64());
    let mut shown = status.clone();
    for k in ["checkedAt", "writeCheckedAt", "mountedAt", "freeBytes", "totalBytes"] {
        shown[k] = Value::Null;
    }
    if let Some(t) = told.get(id).filter(|t| t.shown == shown) {
        let as_known = t.space.iter().zip(&space).all(|(a, b)| a.is_some() == b.is_some());
        let moved = t.space.iter().zip(&space).any(|(a, b)| a.zip(*b).is_some_and(|(a, b)| (a - b).abs() >= SPACE_STEP));
        if as_known && (!moved || now.saturating_duration_since(t.at) < SPACE_EVERY) {
            return false;
        }
    }
    told.insert(id.to_string(), Told { shown, space, at: now });
    true
}

/// One part of the Recycle Bin's settling: the open pages are told when it changed something, a
/// failure is logged. Whether it went through.
fn settle_bin(app: &App, id: &str, changed: Res<usize>) -> bool {
    match changed {
        Ok(n) => {
            if n > 0 {
                app.core.announce("bin");
            }
            true
        }
        Err(e) => {
            app.core.log("server", Level::Warn, &format!("Recycle Bin check of {id}: {}", e.message));
            false
        }
    }
}

/// A share became healthy: its Recycle Bin's interrupted moves are settled, its footage is
/// scanned, and only then is every item of the bin looked up (there can be thousands).
fn share_back(app: &Arc<App>, id: &str) {
    // footage mounted read-only has no Recycle Bin to settle: only its scan
    let read_only = app.vehicles.share(id).is_some_and(|s| s.state().read_only);
    let settled = !read_only && settle_bin(app, id, bin::settle(app, id).map(|(fixed, adopted)| fixed + adopted));
    let light = !app.state_of(id).is_some_and(|s| s.scanned);
    // (a scan that failed changed the vehicle's state too: its error)
    let _ = app.scan_now(id, light);
    app.core.announce("inventory");
    if settled {
        settle_bin(app, id, bin::check_listed(app, id));
    }
}

/// Send the share's events where Node sends them: status to the notifications and, when it is
/// news, the 'vehicles' topic; a share that becomes healthy settles its Recycle Bin and is
/// scanned (the first scan after a start may resume from the catalog).
pub fn wire(app: &Arc<App>) {
    // (what a removed vehicle left behind, in the background)
    let a = app.clone();
    std::thread::spawn(move || a.forget_left_overs());
    let weak = Arc::downgrade(app);
    let told: Mutex<HashMap<String, Told>> = Mutex::default();
    app.vehicles.on_event(move |e| {
        let Some(app) = weak.upgrade() else { return };
        match e {
            VehicleEvent::Changed => {
                // (a vehicle may be on another share now, or have the id of a removed one: told anew)
                told.lock().unwrap().clear();
                app.core.announce("vehicles");
            }
            VehicleEvent::Status(id) => {
                let Some(s) = app.vehicles.share(&id) else { return };
                let status = s.status();
                // (at every check: an alert may wait for how long a share is down)
                app.core.share_status(&id, &status);
                let is_news = news(&mut told.lock().unwrap(), &id, &status, Instant::now());
                if is_news {
                    app.core.announce("vehicles");
                }
            }
            VehicleEvent::Health(id, healthy) => {
                if !healthy {
                    return;
                }
                let a = app.clone();
                std::thread::spawn(move || share_back(&a, &id));
            }
        }
    });
}

/// The bytes of a file list's files by day, oldest day first: found once per list (per vehicle).
fn day_bytes(vid: &str, list: &Arc<crate::scanner::FileList>) -> Arc<Vec<(String, u64)>> {
    type Kept = HashMap<String, (std::sync::Weak<crate::scanner::FileList>, Arc<Vec<(String, u64)>>)>;
    static KEPT: std::sync::LazyLock<std::sync::Mutex<Kept>> = std::sync::LazyLock::new(Default::default);
    let mut kept = KEPT.lock().unwrap();
    // (the list is held weakly, so its place is not another list's while this is kept)
    if let Some((was, days)) = kept.get(vid) {
        if std::ptr::eq(was.as_ptr(), Arc::as_ptr(list)) {
            return days.clone();
        }
    }
    let mut by: std::collections::BTreeMap<&str, u64> = std::collections::BTreeMap::new();
    for f in list.iter() {
        *by.entry(f.day.as_str()).or_insert(0) += f.size;
    }
    let days = Arc::new(by.into_iter().map(|(d, b)| (d.to_string(), b)).collect::<Vec<_>>());
    kept.insert(vid.to_string(), (Arc::downgrade(list), days.clone()));
    days
}

/// The footage a vehicle has, in bytes.
fn bytes_now(app: &App, vid: &str) -> f64 {
    app.state_of(vid).map_or(0.0, |inv| day_bytes(vid, &inv.file_list).iter().map(|(_, b)| *b as f64).sum())
}

/// The footage a vehicle got a day lately, in bytes.
fn bytes_a_day(app: &App, vid: &str) -> f64 {
    let days = app.state_of(vid).map(|inv| day_bytes(vid, &inv.file_list));
    rate_of(days.as_deref().map(Vec::as_slice).unwrap_or_default(), js::now())
}

/// The bytes a day of the last 14 days, from each day's (oldest first); of fewer days only when the
/// archive itself began in them, not when the car stood for a while. (A day from before the car set
/// its clock is not when it began.)
fn rate_of(days: &[(String, u64)], now: f64) -> f64 {
    const DAY: f64 = 86_400_000.0;
    let since = chrono::DateTime::from_timestamp_millis((now - 14.0 * DAY) as i64).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
    let bytes: u64 = days.iter().filter(|(d, _)| !d.is_empty() && *d >= since).map(|(_, b)| b).sum();
    let span = match days.iter().map(|(d, _)| d).find(|d| d.as_str() >= super::inventory::FIRST_DAY) {
        Some(d) if *d >= since => {
            let t = js::day_ms(d);
            ((now - t) / DAY).round().max(1.0).min(14.0)
        }
        _ => 14.0,
    };
    bytes as f64 / if span.is_nan() { f64::NAN } else { span }
}

/// Whether two vehicles' footage fills one disk: the same device here, or shares of one server
/// whose size is the same and free space nearly (each is read at its own check).
fn same_disk(a: &super::share::Share, b: &super::share::Share) -> bool {
    let (x, y) = (a.state(), b.state());
    if !y.healthy {
        return false;
    }
    if x.dev.is_some() && x.dev == y.dev {
        return true;
    }
    let server = |s: &super::share::Share| s.smb.as_ref().and_then(|s| s.get("share")).and_then(Value::as_str).and_then(|s| s.trim_start_matches('/').split('/').next()).map(str::to_lowercase);
    let near = |p: Option<u64>, q: Option<u64>, total: u64| p.zip(q).is_some_and(|(p, q)| p.abs_diff(q) <= total / 100);
    server(a).is_some() && server(a) == server(b) && x.total_bytes == y.total_bytes && x.total_bytes.is_some_and(|t| near(x.free_bytes, y.free_bytes, t))
}

/// Whether a cleanup rule keeps the disk from filling, and the bytes the footage may still grow
/// before its size limit is reached. None: it frees no space. A rule only moves footage to the
/// Recycle Bin, on the same disk: space is free once the bin is emptied after some days.
fn room_to_limit(policy: &Value, used: f64) -> Option<f64> {
    let set = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|x| x.is_finite() && *x > 0.0);
    if !js::truthy(policy.get("enabled")) || set(policy.get("binDays")).is_none() {
        return None;
    }
    if policy.get("keepDays").is_some_and(|k| super::policies::CATEGORIES.iter().all(|c| set(k.get(*c)).is_some())) {
        return Some(0.0);
    }
    set(policy.get("maxGB")).map(|gb| (gb * 1024f64.powi(3) - used).max(0.0))
}

/// index.js storageOf: days until full, from the free space and the footage a day lately, of
/// every vehicle on the same disk (`sharedPerDay` says their sum, when others add to it).
fn storage_of(app: &App, v: &Vehicle, policy: &Value) -> Value {
    let Some(share) = app.vehicles.share(&v.id) else { return Value::Null };
    let st = share.state();
    let (Some(free), total) = (st.free_bytes, st.total_bytes) else { return Value::Null };
    let per_day = bytes_a_day(app, &v.id);
    let mut all = per_day;
    let mut room = room_to_limit(policy, bytes_now(app, &v.id));
    for other in app.vehicles.list().iter().filter(|o| o.id != v.id) {
        if !app.vehicles.share(&other.id).is_some_and(|s| same_disk(&share, &s)) {
            continue;
        }
        let more = bytes_a_day(app, &other.id);
        if more > 0.0 {
            all = if all.is_nan() { more } else { all + more };
            // (the disk fills when one of them has no limit)
            let its = super::policies::get(app, &other.id).ok().and_then(|p| room_to_limit(&p, bytes_now(app, &other.id)));
            room = room.zip(its).map(|(a, b)| a + b);
        }
    }
    let mut out = json!({
        "free": free, "total": total, "perDay": js::num(per_day.round()),
        "daysLeft": if all > 0.0 { js::num((free as f64 / all).floor()) } else { Value::Null },
        // (a size limit the disk is full before is none)
        "capped": room.is_some_and(|r| r <= free as f64)
    });
    if all > 0.0 && all != per_day {
        out["sharedPerDay"] = js::num(all.round());
    }
    out
}

/// index.js withCar(vehicleSummary(v)); an error when manager.db could not be read
pub fn vehicle_summary(app: &App, v: &Vehicle) -> Res<Value> {
    let mut out = app.vehicles.public_view(v);
    let security = if v.is_smb() { json!(super::smb::security_summary(v.source.get("encrypt") != Some(&Value::Bool(false)), v.source.get("version").and_then(Value::as_str).unwrap_or(""))) } else { Value::Null };
    out.insert("security".into(), security);
    let st = app.state_of(&v.id);
    out.insert("inventory".into(), st.as_ref().filter(|s| s.scanned).map_or(Value::Null, |s| super::inventory::totals(&s.recordings, s.files, s.scanned_at.unwrap_or(0.0))));
    out.insert("scanning".into(), json!(st.as_ref().is_some_and(|s| s.scanning)));
    // (the folder answers, but the last scan could not see the footage)
    if let Some(e) = st.as_ref().filter(|s| s.unseen).and_then(|s| s.last_error.as_ref()) {
        out.insert("scanError".into(), json!(e));
    }
    // (or could see only part of it)
    if let Some(e) = st.as_ref().filter(|s| s.scanned && !s.unseen).and_then(|s| s.last_error.as_ref()) {
        out.insert("scanPartial".into(), json!(e));
    }
    let (items, bytes) = app.core.db().bin_totals(&v.id)?;
    out.insert("binBytes".into(), json!(bytes));
    out.insert("binItems".into(), json!(items));
    let policy = super::policies::get(app, &v.id)?;
    out.insert("policy".into(), policy.clone());
    out.insert("saved".into(), app.core.saved(&v.id)?);
    out.insert("storage".into(), storage_of(app, v, &policy));
    let car = match app.core.car_summary(&v.raw)? {
        Value::Null => super::cars::default_summary(v.raw.get("car")),
        c => c,
    };
    out.insert("car".into(), car);
    Ok(Value::Object(out))
}

/// The Sentry USB record without a removed vehicle's entry.
fn forget_sentry_usb_record(app: &App, id: &str) -> DbResult<()> {
    if let Some(Value::Object(mut rec)) = app.core.db().get("sentry-usb-record")? {
        if rec.shift_remove(id).is_some() {
            app.core.db().set("sentry-usb-record", &Value::Object(rec))?;
        }
    }
    Ok(())
}

fn ids_of(body: &Value) -> Vec<String> {
    body.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn say_car(c: &Value) -> String {
    let model = c["model"].as_str().unwrap_or("auto");
    if model == "auto" {
        return "Automatic".into();
    }
    let g = c["generation"].as_str().unwrap_or("auto");
    if g == "auto" {
        format!("Model {model}")
    } else {
        format!("Model {model} {}", super::cars::generation_by_id(g).map_or(g, |x| x.label))
    }
}

/// smbTest.js: mount once with the typed details, read, look for footage, try a write, unmount.
fn test_smb(app: &App, who: &Caller, source: Option<&Value>, vehicle_id: Option<&str>) -> Res<Value> {
    let existing = match vehicle_id {
        Some(id) => app.vehicles.try_get(id)?.map(|v| v.source),
        None => None,
    };
    let prev = existing.as_ref().filter(|s| s.get("type").and_then(Value::as_str) == Some("smb"));
    let empty = json!({});
    let smb = match super::smb::normalize_smb(source.unwrap_or(&empty), prev) {
        Ok(s) => s,
        Err(e) => return Ok(json!({ "ok": false, "stage": "details", "error": e.message })),
    };
    // (the saved password goes only to the server it was saved for, unless the admin confirms)
    if super::smb::reuses_password_elsewhere(source.unwrap_or(&empty), prev, &smb) {
        who.require_confirmed()?;
    }
    let test_id = super::vehicles::TEST_ID;
    if app.vehicles.try_get(test_id)?.is_some() {
        return Ok(json!({ "ok": false, "stage": "details", "error": format!("A vehicle uses the id \"{test_id}\", which the test needs. Rename that vehicle first.") }));
    }
    {
        let mut t = app.footage.smb_test.lock().unwrap();
        if t.0 {
            return Err(Fail::new(429, "A connection test is already running. Try again in a moment."));
        }
        let now = js::now();
        t.1.retain(|x| now - x < 60_000.0);
        if t.1.len() >= 6 {
            return Err(Fail::new(429, "Too many connection tests. Try again in a minute."));
        }
        t.1.push(now);
        t.0 = true;
    }
    let started = js::now();
    let ms = || js::num((js::now() - started).trunc());
    let mounter = app.core.mounter();
    let share = smb["share"].as_str().unwrap_or("").to_string();
    let user = smb["username"].as_str().filter(|u| !u.is_empty()).unwrap_or("(guest)").to_string();
    let run = || -> Value {
        let res = match &mounter {
            Some(m) => m.mount(test_id, &smb),
            None => super::ctx::MountResult { code: -1, output: "An SMB vehicle needs a mounter.".into(), ..Default::default() },
        };
        if res.code != 0 {
            let error = if res.not_found {
                "The mount command is missing from the image (cifs-utils).".to_string()
            } else if res.timed_out {
                "The NAS did not answer (is port 445 reachable from the Docker host?).".to_string()
            } else {
                let t = super::share::tail(&res.output, 2);
                if t.is_empty() { format!("mount exited with {}", res.code) } else { t }
            };
            app.core.log("vehicles", Level::Info, &format!("SMB test of {share} as {user}: failed ({error})"));
            return json!({ "ok": false, "stage": "connect", "error": error, "hint": super::share::explain_mount_error(&res.output), "ms": ms() });
        }
        let root = mounter.as_ref().map(|m| m.target(test_id)).unwrap_or_default();
        let entries = match std::fs::read_dir(&root) {
            Ok(l) => l.count(),
            Err(e) => {
                let code = e.raw_os_error().map(super::share::errno_name).map(String::from).unwrap_or_else(|| e.to_string());
                return json!({ "ok": false, "stage": "read", "error": format!("Connected, but the share could not be read ({code})."), "ms": ms() });
            }
        };
        let clips = super::vehicles::find_clip_root(&root);
        let write = super::share::check_writable(&root);
        app.core.log("vehicles", Level::Info, &format!("SMB test of {share} as {user}: connected{}{}", if clips.is_some() { ", footage found" } else { "" }, if write.ok { "" } else { ", read-only" }));
        let footage = clips.map(|c| {
            let rel = c.strip_prefix(&root).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
            if rel.is_empty() { ".".to_string() } else { rel }
        });
        json!({
            "ok": true, "entries": entries, "writable": write.ok, "ms": ms(),
            "writeProblem": if write.ok { Value::Null } else { json!(format!("Read-only for this account: {} failed ({}).{}", write.step.unwrap_or_default(), write.error.unwrap_or_default(), write.hint.map(|h| format!(" {h}")).unwrap_or_default())) },
            "footage": footage
        })
    };
    let out = run();
    if let Some(m) = &mounter {
        m.unmount(test_id, true);
        m.forget(test_id);
    }
    app.footage.smb_test.lock().unwrap().0 = false;
    Ok(out)
}

/// The routes of this area under /api/ (`seg`: the path after /api/, split at '/', each part
/// decoded). None: not one of them.
pub fn handle(app: &Arc<App>, who: &Caller, method: &str, seg: &[&str], query: &HashMap<String, String>, body: Option<&Value>) -> Option<Res<Reply>> {
    let empty = json!({});
    let b = body.unwrap_or(&empty);
    let qv = |k: &str| query.get(k).filter(|v| !v.is_empty()).map(String::as_str);
    match (method, seg) {
        ("GET", ["vehicles"]) => {
            let list = tri!(app.vehicles.try_list());
            let days: std::collections::BTreeSet<String> = list.iter().filter_map(|v| app.state_of(&v.id)).flat_map(|s| super::inventory::footage_days(&s.recordings)).collect();
            let summaries = tri!(list.iter().map(|v| vehicle_summary(app, v)).collect::<Res<Vec<_>>>());
            ok(json!({ "vehicles": summaries, "footageDays": days.len(), "carModels": super::cars::choices() }))
        }
        ("POST", ["vehicles", "test-smb"]) => {
            let vid = b.get("vehicleId").and_then(Value::as_str).filter(|s| !s.is_empty());
            if let Some(id) = vid {
                tri!(vehicle_or_404(app, id));
            }
            let result = tri!(test_smb(app, who, b.get("source"), vid));
            let share: String = b.get("source").and_then(|s| s.get("share")).filter(|s| js::truthy(Some(s))).map(js::string).unwrap_or_default()
                .chars().map(|c| if (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)) { ' ' } else { c }).collect();
            let outcome = if result["ok"] == true { "connected".to_string() } else { format!("failed ({})", js::string(&result["stage"])) };
            app.core.audit(Level::Info, &format!("SMB connection test of {}: {outcome}: {}", js::slice16(&share, 200), who.by()));
            ok(result)
        }
        ("POST", ["vehicles"]) => {
            tri!(who.require_confirmed());
            let v = tri!(app.vehicles.add(b));
            app.core.audit(Level::Info, &format!("Vehicle \"{}\" ({}) added, {}: {}", v.name, v.id, describe_source(&v.source), who.by()));
            ok(tri!(vehicle_summary(app, &v)))
        }
        ("PUT", ["vehicles", id]) => {
            let before = tri!(vehicle_or_404(app, id));
            if b.get("source").is_some() {
                tri!(who.require_confirmed());
                // (the share is only taken away when its details really change, as update() does)
                let next = tri!(app.vehicles.normalize(b, Some(&before.raw)));
                if next["source"].to_string() != before.source.to_string() {
                    tri!(not_converting(app, &before));
                }
            }
            let v = tri!(app.vehicles.update(id, b));
            if before.source.to_string() != v.source.to_string() {
                let same = before.source.get("type") == v.source.get("type") && before.source.get("share") == v.source.get("share") && before.source.get("path") == v.source.get("path");
                let what = if same { describe_source(&v.source) } else { format!("{} -> {}", describe_source(&before.source), describe_source(&v.source)) };
                let pw = if before.source.get("password") != v.source.get("password") { ", new password" } else { "" };
                app.core.audit(Level::Info, &format!("Vehicle \"{}\" ({}) footage source changed: {what}{pw}: {}", v.name, v.id, who.by()));
            } else if before.name != v.name || before.timezone != v.timezone {
                app.core.audit(Level::Info, &format!("Vehicle {} renamed or time zone changed: {}", v.id, who.by()));
            }
            // (the support bundle learns from this line which old name to replace in the logs)
            if before.name != v.name {
                app.core.log("vehicles", Level::Info, &format!("Vehicle \"{}\" ({}) has a new name", before.name, v.id));
            }
            let (was, now) = (super::cars::normalize_car(before.raw.get("car")), super::cars::normalize_car(v.raw.get("car")));
            if was != now {
                app.core.audit(Level::Info, &format!("Vehicle {} car model: {} -> {}: {}", v.id, say_car(&was), say_car(&now), who.by()));
            }
            ok(tri!(vehicle_summary(app, &v)))
        }
        ("DELETE", ["vehicles", id, "saved"]) => {
            let v = tri!(vehicle_or_404(app, id));
            let before = tri!(app.core.saved(&v.id));
            tri!(app.core.reset_saved(&v.id));
            app.core.audit(Level::Info, &format!("Space saved of \"{}\" reset (was {}, {} clips): {}", v.name, bin::format_bytes(js::number(before.get("bytes"))), js::string_or(before.get("clips"), "undefined"), who.by()));
            app.core.announce("inventory");
            ok(json!({ "ok": true, "saved": tri!(app.core.saved(&v.id)) }))
        }
        ("DELETE", ["vehicles", id]) => {
            tri!(who.require_confirmed());
            let v = tri!(vehicle_or_404(app, id));
            tri!(not_converting(app, &v));
            let beside = tri!(app.vehicles.sharing(id));
            tri!(app.vehicles.remove(id));
            // (a vehicle on the same share took over what it protected: marked by a scan)
            for (other, ..) in beside {
                app.scan(&other.id, true);
            }
            let (name, was) = (v.name.clone(), describe_source(&v.source));
            // (the vehicle is gone either way: what else was kept of it is logged when it stays)
            if let Err(e) = super::deleted_clips::forget(app.core.db(), id) {
                app.core.log("server", Level::Warn, &format!("Vehicle {id} removed, its list of deleted clips stays: {e}"));
            }
            // (one left behind goes when a vehicle is added with this id)
            if let Err(e) = super::vehicles::forget_kept(app.core.db(), id) {
                app.core.log("server", Level::Warn, &format!("Vehicle {id} removed, its cleanup policy stays: {e}"));
            }
            app.footage.policy_retry.lock().unwrap().remove(*id);
            app.core.vehicle_removed(id);
            if let Err(e) = forget_sentry_usb_record(app, id) {
                app.core.log("server", Level::Warn, &format!("Vehicle {id} removed, its Sentry USB record stays: {e}"));
            }
            // (after a scan of it still running: not waited for here)
            let a = app.clone();
            std::thread::spawn(move || a.forget_footage(&v.id));
            app.core.audit(Level::Info, &format!("Vehicle \"{}\" ({}) removed (its footage is untouched), {was}: {}", name, id, who.by()));
            ok(json!({ "ok": true }))
        }
        ("POST", ["vehicles", id, "reconnect"]) => {
            tri!(vehicle_or_404(app, id));
            ok(json!({ "share": app.vehicles.share(id).map_or(Value::Null, |s| s.reconnect()) }))
        }
        ("POST", ["vehicles", id, "scan"]) => {
            let v = tri!(vehicle_or_404(app, id));
            // ("This drive is gone for good": a scan stops waiting for it)
            if b.get("driveGone") == Some(&Value::Bool(true)) {
                tri!(who.require_confirmed());
                tri!(app.forget_gone_drives(&v.id));
                app.core.audit(Level::Info, &format!("Vehicle \"{}\" ({}): the drive that is not mounted was said to be gone for good: {}", v.name, v.id, who.by()));
            }
            let job = tri!(app.core.job_start("scan", Some(&v.id), &format!("Refresh inventory of {}", v.name)).map_err(Fail::internal));
            let a = app.clone();
            std::thread::spawn(move || {
                match a.scan_now(&v.id, false) {
                    Ok(e) => a.core.job_finish(job, "done", &format!("{} recordings, {} files{}", e.recordings.len(), e.files, if e.error_count > 0 { format!(", {} unreadable", e.error_count) } else { String::new() }), None),
                    Err(err) => a.core.job_finish(job, "failed", &err.message, None),
                }
                a.core.announce("inventory");
            });
            ok(json!({ "ok": true, "jobId": job }))
        }
        ("POST", ["vehicles", id, "trash-days"]) => trash_days(app, who, id, b),
        ("POST", ["vehicles", id, "protect"]) => {
            let v = tri!(vehicle_or_404(app, id));
            let on = b.get("protected") != Some(&Value::Bool(false));
            let st = app.state_of(&v.id);
            let asked = b.get("ids").and_then(Value::as_array).map_or(0, Vec::len);
            let recs: Vec<_> = b.get("ids").and_then(Value::as_array).cloned().unwrap_or_default().iter()
                .filter_map(|x| x.as_str().and_then(|rid| st.as_ref()?.recordings.iter().find(|r| r.id == rid).cloned()))
                .collect();
            // (a recording's id changes when its first clip does: never "protected" for none of them)
            if asked > 0 && recs.is_empty() {
                return fail(Fail::new(409, "These recordings changed since the page was loaded. Refresh and try again."));
            }
            let rels: Vec<String> = recs.iter().flat_map(|r| r.files().map(|(f, _)| f.to_string())).collect();
            if on {
                // (protected by hand now: removing a star no longer unprotects these; noted
                // first, so a failure after it leaves them protected, never unprotected later)
                let ids: Vec<String> = recs.iter().map(|r| r.id.clone()).collect();
                tri!(super::stars::protected_by_hand(app, &v.id, &ids));
            }
            tri!(bin::set_protected(app, &v.id, &rels, on));
            app.rebuild(&v.id, None);
            app.core.announce("inventory");
            let mut out = json!({ "ok": true, "count": recs.len() });
            if asked > recs.len() {
                out["missing"] = json!(asked - recs.len());
            }
            ok(out)
        }
        ("POST", ["vehicles", id, "trash"]) => {
            tri!(vehicle_or_404(app, id));
            let recs: HashMap<String, Vec<String>> = app.state_of(id).map(|s| s.recordings.iter().map(|r| (r.id.clone(), r.files().map(|(f, _)| f.to_string()).collect())).collect()).unwrap_or_default();
            let out = bin::trash(app, id, &ids_of(b), "manual");
            if out.is_err() {
                // (one that stopped on the way moved some already)
                app.core.announce("inventory");
                app.core.announce("bin");
            }
            let out = tri!(out);
            let mut v = out.json();
            // "Also delete its CAN data": the logs of the moved recordings' minutes go now, for good
            if b.get("withCan") == Some(&Value::Bool(true)) && !out.moved.is_empty() {
                let rels: Vec<String> = out.moved.iter().flat_map(|m| recs.get(m).cloned().unwrap_or_default()).collect();
                if let Some(c) = app.core.can_delete_with(id, &rels, None, &who.by()) {
                    v["can"] = c;
                }
                app.core.announce("can");
            }
            app.core.announce("inventory");
            app.core.announce("bin");
            ok(v)
        }
        ("POST", ["vehicles", id, "trash-preview"]) => {
            tri!(vehicle_or_404(app, id));
            let wanted = ids_of(b);
            let recs: Vec<_> = app.state_of(id).map(|s| s.recordings.iter().filter(|r| wanted.contains(&r.id) && !r.protected).cloned().collect()).unwrap_or_default();
            let rels: Vec<String> = recs.iter().flat_map(|r| r.files().map(|(f, _)| f.to_string())).collect();
            let can = if recs.is_empty() { Value::Null } else { tri!(app.core.can_with(id, &rels, None)).unwrap_or(Value::Null) };
            ok(json!({ "recordings": recs.len(), "can": can }))
        }
        ("GET", ["bin", item, "thumbnail"]) => {
            let Some(it) = tri!(app.core.db().bin_item(item)) else { return fail(Fail::new(404, "No thumbnail")) };
            tri!(vehicle_or_404(app, &it.vehicle_id));
            let Some((kind, abs)) = tri!(bin::thumbnail_source(app, item)) else { return fail(Fail::new(404, "No thumbnail")) };
            let roots: Vec<PathBuf> = tri!(app.vehicles.try_list()).into_iter().map(|v| v.root).collect();
            let Some(real) = crate::media::resolve_inside(&abs.to_string_lossy(), &roots) else { return fail(Fail::new(404, "No thumbnail")) };
            Some(Ok(Reply::Thumbnail { file: real, clip: kind == "clip" }))
        }
        ("GET", ["bin"]) => ok(json!({ "items": tri!(bin::list_with(app, qv("vehicle"), qv("brief") == Some("1"))) })),
        ("POST", ["bin", item, "restore"]) => {
            // (told also when it failed: files can be back while the list could not be written)
            let out = bin::restore_as(app, item, b.get("alternate") == Some(&Value::Bool(true)));
            app.core.announce("bin");
            app.core.announce("inventory");
            ok(tri!(out))
        }
        ("POST", ["bin", "empty"]) => {
            if b.get("confirm") != Some(&Value::Bool(true)) {
                return fail(Fail::new(400, "Confirm emptying the Recycle Bin."));
            }
            tri!(who.require_confirmed());
            let vid = if js::truthy(b.get("vehicle")) { Some(js::string(&b["vehicle"])) } else { None };
            if let Some(v) = &vid {
                tri!(vehicle_or_404(app, v));
            }
            let Some(ids) = b.get("ids").and_then(Value::as_array).and_then(|v| v.iter().map(|x| x.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>()) else {
                return fail(Fail::new(400,"Confirm the specific Recycle Bin items to delete."));
            };
            // Announce even if a later item or checkpoint failed.
            let out = bin::empty(app, vid.as_deref(), &ids);
            app.core.announce("bin");
            let out = tri!(out);
            app.core.audit(Level::Info, &format!("Recycle Bin emptied{}: {} item(s), {}: {}", vid.as_ref().map(|v| format!(" for {v}")).unwrap_or_default(), out["deleted"], bin::format_bytes(js::number(out.get("bytes"))), who.by()));
            ok(out)
        }
        ("POST", ["bin", item, "delete"]) => {
            if b.get("confirm") != Some(&Value::Bool(true)) {
                return fail(Fail::new(400, "Confirm permanent deletion."));
            }
            tri!(who.require_confirmed());
            let label = tri!(app.core.db().bin_item(item)).map(|i| i.label).filter(|l| !l.is_empty()).unwrap_or_else(|| item.to_string());
            // ("Remove from the list": only a row whose files are not in this Recycle Bin; nothing is deleted)
            if js::truthy(b.get("listOnly")) {
                tri!(bin::take_off_list(app, item));
                app.core.audit(Level::Info, &format!("Taken off the Recycle Bin's list, its files not being there: {label}: {}", who.by()));
                app.core.announce("bin");
                return ok(json!({ "bytes": 0 }));
            }
            let out = bin::delete_receipt(app, item);
            app.core.announce("bin");
            let out = tri!(out);
            app.core.audit(Level::Info, &format!("Deleted forever from the Recycle Bin: {label} ({}), {} file(s) verified by metadata, {} by SHA-256: {}", bin::format_bytes(js::number(out.get("bytes"))), out["verification"]["metadata"], out["verification"]["sha256"], who.by()));
            ok(out)
        }
        ("GET", ["vehicles", id, "policy"]) => {
            let v = tri!(vehicle_or_404(app, id));
            ok(json!({ "policy": tri!(super::policies::get(app, &v.id)), "preview": tri!(super::policies::preview(app, id)) }))
        }
        ("PUT", ["vehicles", id, "policy"]) => {
            let v = tri!(vehicle_or_404(app, id));
            let policy = tri!(super::policies::set(app, who, &v.id, b));
            // (the other open pages show the rule with the vehicle)
            app.core.announce("vehicles");
            ok(json!({ "policy": policy, "preview": tri!(super::policies::preview(app, &v.id)) }))
        }
        ("POST", ["vehicles", id, "policy", "preview"]) => {
            let v = tri!(vehicle_or_404(app, id));
            ok(tri!(super::policies::preview_unsaved(app, &v.id, b)))
        }
        ("POST", ["vehicles", id, "policy", "run"]) => {
            let v = tri!(vehicle_or_404(app, id));
            // (a run with binDays deletes for good what sat in the bin longer: the password again,
            // as emptying the Recycle Bin)
            let authorized = tri!(super::policies::get(app,&v.id));
            if js::truthy(authorized.get("binDays")) {
                tri!(who.require_confirmed());
            }
            let expect = b.get("expect").filter(|e| e.is_object() || e.is_array());
            tri!(super::policies::confirm_rule(expect,&authorized));
            let out = super::policies::run(app, id, Some(&authorized));
            // (a run that stopped at its scan changed the vehicle's state too: its error; one that
            // stopped later moved or deleted some already)
            app.core.announce("inventory");
            app.core.announce("bin");
            ok(tri!(out))
        }
        ("GET", ["vehicles", id, "integrity"]) => {
            let v = tri!(vehicle_or_404(app, id));
            ok(super::integrity::results(app, &v.id))
        }
        ("POST", ["vehicles", id, "integrity"]) => {
            let v = tri!(vehicle_or_404(app, id));
            if !app.state_of(&v.id).is_some_and(|s| s.scanned) {
                tri!(app.scan_now(&v.id, false));
            }
            ok(super::integrity::start(app, &v.id))
        }
        ("GET", ["stars"]) => Some(super::stars::list(app, qv("vehicle")).map(Reply::Json)),
        ("POST", ["stars"]) => Some(super::stars::add(app, who, b).map(Reply::Json)),
        ("PATCH", ["stars", id]) => Some(super::stars::edit(app, id, b).map(Reply::Json)),
        ("DELETE", ["stars", id]) => Some(super::stars::remove(app, who, id).map(Reply::Json)),
        _ => None,
    }
}

/// "Delete this day" / "Delete through this date": the day's recordings (or that day's and
/// every older one's) go to the Recycle Bin, protected ones stay; preview only counts them.
/// A recording that runs past midnight into a day not asked for stays too (cleanup policies age
/// it by its last day as well): how many is told as `continuing`, when there are any. So does one
/// "through" takes only by a name from before the car set its clock, when it came after the day
/// asked for: told as `arrivedLater`.
/// `crossing` asks about the drives that run past midnight into or out of the days asked for: a
/// preview then counts their clips of those days, and a move takes those clips too ("only": nothing
/// else); the rest of such a drive stays, as a drive of its own. Those of `continuing` that are not
/// among these drives (an event's folder) are its `staying`, when there are any.
fn trash_days(app: &Arc<App>, who: &Caller, id: &str, b: &Value) -> Option<Res<Reply>> {
    let v = tri!(vehicle_or_404(app, id));
    let day = if js::truthy(b.get("day")) { js::string(&b["day"]) } else { String::new() };
    if !super::is_day_shape(&day) {
        return fail(Fail::new(400, "Choose a day."));
    }
    let through = js::truthy(b.get("through"));
    let category = b.get("category").filter(|c| js::truthy(Some(c)) && c.as_str() != Some("all"));
    let st = app.state_of(&v.id);
    let list: Vec<_> = st.as_ref().map(|s| s.recordings.iter().filter(|r| category.map_or(true, |c| c.as_str() == Some(r.category))).filter(|r| if through { r.day <= day } else { r.day == day }).cloned().collect()).unwrap_or_default();
    let (movable, continuing): (Vec<_>, Vec<_>) = list.iter().filter(|r| !r.protected).cloned().partition(|r| r.last_day <= day);
    let by_arrival = through && day.as_str() >= super::inventory::FIRST_DAY;
    let (later, movable): (Vec<_>, Vec<_>) = movable.into_iter().partition(|r| by_arrival && super::policies::arrived_stamp(r, &v.timezone).is_some_and(|at| at[..10] > *day));
    let crossing = js::truthy(b.get("crossing"));
    let only_crossing = b.get("crossing").and_then(Value::as_str) == Some("only");
    let protected = list.len() - movable.len() - continuing.len() - later.len();
    let movable = if only_crossing { Vec::new() } else { movable };
    // (never an event's folder, which is one whole, nor a drive dated before the car set its clock)
    let parts: HashMap<String, HashSet<String>> = st
        .as_ref()
        .filter(|_| crossing)
        .map(|s| s.recordings.iter())
        .into_iter()
        .flatten()
        .filter(|r| !r.protected && r.event_id.is_none() && category.map_or(true, |c| c.as_str() == Some(r.category)))
        .filter(|r| r.day != r.last_day && r.day <= day && if through { r.last_day > day } else { r.last_day >= day })
        .filter(|r| !(by_arrival && r.named_before_tesla()))
        .filter_map(|r| {
            let of_day = |f: &str| super::ts_from(super::inventory::basename(f)).is_some_and(|s| if through { s[..10] <= *day } else { s[..10] == *day });
            let part: HashSet<String> = r.files().map(|(f, _)| f).filter(|f| of_day(f)).map(String::from).collect();
            (!part.is_empty()).then(|| (r.id.clone(), part))
        })
        .collect();
    let mut summary = Map::new();
    summary.insert("recordings".into(), json!(movable.len()));
    summary.insert("bytes".into(), json!(movable.iter().map(|r| r.bytes).sum::<u64>()));
    summary.insert("protected".into(), json!(protected));
    if !continuing.is_empty() {
        summary.insert("continuing".into(), json!(continuing.len()));
    }
    if !later.is_empty() {
        summary.insert("arrivedLater".into(), json!(later.len()));
    }
    summary.insert("days".into(), json!(movable.iter().map(|r| r.day.as_str()).collect::<std::collections::HashSet<_>>().len()));
    summary.insert("oldest".into(), if movable.is_empty() { Value::Null } else { json!(movable.iter().map(|r| r.day.as_str()).fold(day.as_str(), |a, x| if x < a { x } else { a })) });
    let until = through.then(|| {
        let n: Vec<i64> = day.split('-').map(|x| x.parse().unwrap_or(0)).collect();
        super::tz::zoned_to_utc(n[0] as i32, n[1] as u32, n[2] as u32, 23, 59, 59, &v.timezone) + 1000.0
    });
    let rels: Vec<String> = movable.iter().flat_map(|r| r.files().map(|(f, _)| f.to_string())).collect();
    if !parts.is_empty() {
        let stamps: HashSet<&str> = parts.values().flatten().filter_map(|f| super::ts_from(super::inventory::basename(f))).collect();
        let part_bytes = |r: &super::inventory::Recording| parts.get(&r.id).map_or(0, |part| r.files().filter(|(f, _)| part.contains(*f)).map(|(_, size)| size).sum::<u64>());
        let bytes: u64 = st.as_ref().map_or(0, |s| s.recordings.iter().map(part_bytes).sum());
        // (a clip is a minute)
        let mut c = json!({ "recordings": parts.len(), "minutes": stamps.len(), "bytes": bytes });
        let staying = continuing.iter().filter(|r| !parts.contains_key(&r.id)).count();
        if staying > 0 {
            c["staying"] = json!(staying);
        }
        // the CAN logs that would go with everything, these clips included
        if b.get("preview") == Some(&Value::Bool(true)) {
            let all: Vec<String> = rels.iter().chain(parts.values().flatten()).cloned().collect();
            if let Some(can) = tri!(app.core.can_with(&v.id, &all, until)) {
                c["can"] = can;
            }
        }
        summary.insert("crossing".into(), c);
    }
    if b.get("preview") == Some(&Value::Bool(true)) || (movable.is_empty() && parts.is_empty()) {
        let can = if movable.is_empty() { Value::Null } else { tri!(app.core.can_with(&v.id, &rels, until)).unwrap_or(Value::Null) };
        summary.insert("can".into(), can);
        summary.insert("started".into(), json!(false));
        return ok(Value::Object(summary));
    }
    // (what would refuse the move is answered now: once started, Activity shows the rest)
    tri!(bin::ready(app, &v.id));
    let with_can = b.get("withCan") == Some(&Value::Bool(true));
    let ids: Vec<String> = movable.iter().map(|r| r.id.clone()).chain(parts.keys().cloned()).collect();
    let mut files: HashMap<String, Vec<String>> = movable.iter().map(|r| (r.id.clone(), r.files().map(|(f, _)| f.to_string()).collect())).collect();
    files.extend(parts.iter().map(|(id, part)| (id.clone(), part.iter().cloned().collect())));
    let a = app.clone();
    let by = who.by();
    let execute = move || -> Res<Value> {
        let mut can_result = None;
        // only when footage really moved, and only the minutes of the recordings that did; the
        // result goes on the run's Activity row
        let after = |out: &bin::Trashed| {
            if !with_can || out.moved.is_empty() {
                return None;
            }

            let rels: Vec<String> = out.moved.iter().flat_map(|m| files.get(m).cloned().unwrap_or_default()).collect();
            let r = a.core.can_delete_with(&v.id, &rels, until, &by);
            if let Some(r) = &r {
                a.core.log("server", Level::Info, &format!("CAN data with {}'s footage: {r}", v.name));
            }
            can_result = r.clone();
            r
        };
        let result = bin::trash_parts(&a, &v.id, &ids, &parts, "manual", after);
        if can_result.is_some() { a.core.announce("can"); }
        if let Err(e) = &result {
                if e.status != 500 {
                    if let Ok(job) = a.core.job_start("trash", Some(&v.id), &format!("Move {} recording(s) to the Recycle Bin", ids.len())) {
                        a.core.job_finish(job, "failed", &e.message, None);
                    }
                }
        }
        a.core.announce("inventory");
        a.core.announce("bin");
        let mut out = result?.json();
        if let Some(can) = can_result { out["can"] = can; }
        Ok(out)
    };
    if b.get("waitForResult") == Some(&Value::Bool(true)) { return ok(tri!(execute())); }
    let a = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = execute() { a.core.log("bin",Level::Warn,&format!("Moving day footage failed: {}",e.message)); }
    });
    summary.insert("started".into(), json!(true));
    ok(Value::Object(summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::footage::ctx::{Ctx, LocalCore};
    use crate::footage::mdb::ManagerDb;
    use crate::footage::mdb::{BinFile, BinItem};
    use crate::footage::vehicles::{Options, Vehicles};

    /// The stand-in core with clips a conversion has in hand.
    struct Converting(LocalCore, Mutex<HashSet<PathBuf>>);

    impl Ctx for Converting {
        fn db(&self) -> &ManagerDb {
            self.0.db()
        }
        fn data_dir(&self) -> PathBuf {
            self.0.data_dir()
        }
        fn announce(&self, topic: &str) {
            self.0.announce(topic)
        }
        fn audit(&self, level: Level, line: &str) {
            self.0.audit(level, line)
        }
        fn log(&self, scope: &str, level: Level, line: &str) {
            self.0.log(scope, level, line)
        }
        fn job_start(&self, typ: &str, vid: Option<&str>, title: &str) -> Result<i64, String> {
            self.0.job_start(typ, vid, title)
        }
        fn job_finish(&self, id: i64, status: &str, detail: &str, result: Option<Value>) {
            self.0.job_finish(id, status, detail, result)
        }
        fn busy_paths(&self) -> HashSet<PathBuf> {
            self.1.lock().unwrap().clone()
        }
    }

    #[test]
    fn a_share_check_is_news_only_when_something_a_page_shows_changed() {
        let status = |healthy: bool, free: Value, at: u64| json!({ "healthy": healthy, "lastError": null, "totalBytes": 4e12, "freeBytes": free, "checkedAt": at, "writeCheckedAt": at, "mountedAt": 1 });
        let (mut told, start) = (HashMap::new(), Instant::now());
        let after = |s: u64| start + Duration::from_secs(s);
        assert!(news(&mut told, "car", &status(true, json!(1e12), 0), after(0)));
        for i in 1..10 {
            assert!(!news(&mut told, "car", &status(true, json!(1e12 - i as f64 * 1e6), i), after(i * 30)), "check {i}");
        }
        // another vehicle's share is news of its own
        assert!(news(&mut told, "van", &status(true, json!(1e12), 9), after(271)));
        assert!(!news(&mut told, "car", &status(true, json!(1e12), 9), after(271)));
        // space: only once it moved enough, and not again too soon
        assert!(news(&mut told, "car", &status(true, json!(9e11), 10), after(301)));
        assert!(!news(&mut told, "car", &status(true, json!(8e11), 11), after(331)));
        assert!(news(&mut told, "car", &status(true, json!(8e11), 20), after(602)));
        // down, back, its space not known, an error, read-only: at once
        assert!(news(&mut told, "car", &status(false, json!(8e11), 21), after(603)));
        assert!(news(&mut told, "car", &status(true, json!(8e11), 22), after(604)));
        assert!(news(&mut told, "car", &status(true, json!(null), 23), after(605)));
        let mut s = status(true, json!(null), 24);
        s["lastError"] = json!("Share is not writable");
        assert!(news(&mut told, "car", &s, after(606)));
        s["readOnly"] = json!(true);
        assert!(news(&mut told, "car", &s, after(607)));
        assert!(!news(&mut told, "car", &s, after(608)));
    }

    #[test]
    fn ten_checks_of_a_share_tell_the_pages_once_and_one_that_goes_down_tells_them_again() {
        let f = crate::footage::testing::on_core("routes-news");
        let share = f.app.vehicles.share("car").unwrap();
        // (its first check is over before anyone listens)
        share.reconnect();
        wire(&f.app);
        let told = || f.core.topics.lock().unwrap().iter().filter(|t| *t == "vehicles").count();
        let before = told();
        for _ in 0..10 {
            share.reconnect();
        }
        assert_eq!(told(), before + 1);
        let car = f.dir.join("footage/car");
        std::fs::rename(&car, f.dir.join("away")).unwrap();
        share.reconnect();
        assert!(!share.is_healthy());
        assert_eq!(told(), before + 2);
        std::fs::rename(f.dir.join("away"), &car).unwrap();
        share.reconnect();
        assert!(share.is_healthy() && told() > before + 2);
    }

    #[test]
    fn a_share_that_is_back_is_scanned_after_its_interrupted_moves_and_before_the_look_at_every_bin_item() {
        let f = crate::footage::testing::on_core("routes-back");
        let car = f.dir.join("footage/car");
        let clip = |n: &str| format!("TeslaCam/RecentClips/2020-01-01_{n}-00-00-front.mp4");
        let put = |rel: &str| {
            let p = car.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"clip").unwrap();
        };
        put(&clip("08"));
        put(&clip("09"));
        f.app.scan_now("car", false).unwrap();
        let ids: Vec<String> = f.app.state_of("car").unwrap().recordings.iter().filter(|r| r.start_key.as_deref().is_some_and(|k| k.contains("09-00-00"))).map(|r| r.id.clone()).collect();
        bin::trash(&f.app, "car", &ids, "manual").unwrap();
        let db = f.app.core.db();
        // one item whose files were deleted from the bin by hand
        let deleted = db.bin_items(Some("car")).unwrap()[0].id.clone();
        std::fs::remove_dir_all(car.join(bin::BIN_DIR).join(&deleted)).unwrap();
        // one whose move was cut short after its file moved, and one of a vehicle removed since,
        // which protected the clip that is still there
        let add = |id: &str, vehicle: &str, hour: &str, pending: bool| {
            let rel = clip(hour);
            let bin_rel = format!("{}/{id}/{rel}.binned", bin::BIN_DIR);
            put(&bin_rel);
            use crate::footage::bin_journal::{Intent, Location, Member, Proof, Root};
            let anchor = Root::open(&f.app.vehicle("car").unwrap()).unwrap();
            let proof = Proof::from_stat(&std::fs::metadata(car.join(&bin_rel)).unwrap(), false).unwrap();
            let mut journal = Member::planned(&anchor.store, &rel, proof);
            if !pending {
                journal.location = Location::Bin;
                journal.intent = Intent::Idle;
            }
            let files = vec![BinFile { rel, bin_rel, size: 4, pending, conflict: false, journal: Some(journal) }];
            db.add_bin_item(&BinItem { id: id.into(), vehicle_id: vehicle.into(), label: id.into(), category: "Recent".into(), start_at: None, bytes: 4, files, trashed_at: 1.0, reason: "manual".into() }).unwrap();
        };
        add("mvh7aaaa-0badf00d", "car", "10", true);
        add("mvh7bbbb-deadbeef", "old", "11", false);
        db.set_protected("old", &[clip("08")], true).unwrap();
        f.core.topics.lock().unwrap().clear();
        share_back(&f.app, "car");
        assert!(f.app.state_of("car").unwrap().recordings.iter().all(|r| r.protected), "the first scan has the protection taken over");
        assert!(!db.bin_item("mvh7aaaa-0badf00d").unwrap().unwrap().files[0].pending);
        assert_eq!(db.bin_item("mvh7bbbb-deadbeef").unwrap().unwrap().vehicle_id, "car");
        assert_eq!(db.bin_item(&deleted).unwrap(), None);
        // settled, scanned, then each item looked up
        let topics = f.core.topics.lock().unwrap().clone();
        let bins: Vec<usize> = topics.iter().enumerate().filter(|(_, t)| *t == "bin").map(|(i, _)| i).collect();
        let scan = topics.iter().position(|t| t == "vehicles").unwrap();
        assert!(bins.len() == 2 && bins[0] < scan && scan < bins[1], "{topics:?}");
        // nothing to do: the bin is not told of again
        f.core.topics.lock().unwrap().clear();
        share_back(&f.app, "car");
        assert!(!f.core.topics.lock().unwrap().iter().any(|t| t == "bin"));
    }

    #[test]
    fn the_daily_rate_is_of_14_days_unless_the_archive_is_newer() {
        let now = js::day_ms("2026-12-18") + 18.0 * 3_600_000.0;
        let days = |list: &[(&str, u64)]| list.iter().map(|(d, b)| (d.to_string(), *b)).collect::<Vec<_>>();
        assert_eq!(rate_of(&days(&[("2026-10-19", 500), ("2026-12-18", 1400)]), now), 100.0, "the car stood for weeks");
        assert_eq!(rate_of(&days(&[("2026-12-18", 1400)]), now), 1400.0, "a new archive");
        assert_eq!(rate_of(&days(&[("2026-12-14", 400), ("2026-12-18", 400)]), now), 160.0);
        assert_eq!(rate_of(&days(&[("2026-10-19", 500)]), now), 0.0);
        assert_eq!(rate_of(&[], now), 0.0);
        // a clip from before the car set its clock does not make a new archive an old one
        assert_eq!(rate_of(&days(&[("", 3), ("1970-01-01", 5), ("2026-12-18", 1400)]), now), 1400.0);
    }

    #[test]
    fn only_a_rule_that_empties_the_bin_keeps_the_disk_from_filling() {
        let f = crate::footage::testing::on_core("routes-capped");
        let v = f.app.vehicle("car").unwrap();
        let gib = 1024u64.pow(3);
        f.app.vehicles.share("car").unwrap().set_state(|s| (s.free_bytes, s.total_bytes) = (Some(100 * gib), Some(200 * gib)));
        let capped = |rule: Value| storage_of(&f.app, &v, &rule)["capped"].clone();
        let days = json!({ "Recent": 7, "Sentry": 7, "Saved": 7, "Other": 7 });
        let some = json!({ "Recent": 7, "Sentry": 7, "Saved": null, "Other": 7 });
        assert_eq!(capped(json!({ "enabled": true, "keepDays": days, "binDays": null })), false, "the bin is on the same disk");
        assert_eq!(capped(json!({ "enabled": true, "keepDays": days, "binDays": 7 })), true);
        assert_eq!(capped(json!({ "enabled": false, "keepDays": days, "binDays": 7 })), false);
        assert_eq!(capped(json!({ "enabled": true, "keepDays": some, "binDays": 7 })), false);
        assert_eq!(capped(json!({ "enabled": true, "keepDays": some, "maxGB": 50, "binDays": 7 })), true);
        assert_eq!(capped(json!({ "enabled": true, "keepDays": some, "maxGB": 50, "binDays": null })), false);
        assert_eq!(capped(json!({ "enabled": true, "keepDays": some, "maxGB": 500, "binDays": 7 })), false, "more than the disk holds");
    }

    #[test]
    fn delete_through_a_date_keeps_what_came_after_it_under_a_name_from_before_the_clock_was_set() {
        let f = crate::footage::testing::on_core("routes-unset-clock");
        let clips = f.dir.join("footage/car/TeslaCam/RecentClips");
        std::fs::create_dir_all(&clips).unwrap();
        for n in ["1970-01-01_00-03-00", "2020-01-01_08-00-00"] {
            std::fs::write(clips.join(format!("{n}-front.mp4")), b"clip").unwrap();
        }
        // (dated 1970 here too: every look at it goes by when it came)
        let st = f.app.scan_now("car", false).unwrap();
        let totals = crate::footage::inventory::totals(&st.recordings, st.files, 0.0);
        assert_eq!((&totals["recordings"], &totals["days"], &totals["firstDay"]), (&json!(2), &json!(1), &json!("2020-01-01")));
        let who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let preview = |day: &str, through: bool| match handle(&f.app, &who, "POST", &["vehicles", "car", "trash-days"], &HashMap::new(), Some(&json!({ "day": day, "through": through, "preview": true }))).unwrap().unwrap() {
            Reply::Json(v) => (v["recordings"].as_u64().unwrap(), v["oldest"].clone(), v["protected"].clone(), v.get("arrivedLater").cloned()),
            _ => panic!("not JSON"),
        };
        assert_eq!(preview("2021-01-01", true), (1, json!("2020-01-01"), json!(0), Some(json!(1))));
        assert_eq!(preview("2099-01-01", true), (2, json!("1970-01-01"), json!(0), None));
        assert_eq!(preview("1970-01-01", false), (1, json!("1970-01-01"), json!(0), None), "asked for by its name");
        assert_eq!(preview("1970-01-02", true).0, 1);
    }

    #[test]
    fn the_minutes_of_a_day_in_a_drive_past_midnight_go_only_when_asked_for() {
        let f = crate::footage::testing::on_core("routes-midnight");
        let clips = f.dir.join("footage/car/TeslaCam/RecentClips");
        std::fs::create_dir_all(&clips).unwrap();
        let at = |n: &str| clips.join(format!("{n}-front.mp4"));
        // a drive from the evening of the 1st into the 2nd, and one later on the 2nd
        let all = ["2026-06-01_23-58-00", "2026-06-01_23-59-00", "2026-06-02_00-00-00", "2026-06-02_00-01-00", "2026-06-02_00-02-00", "2026-06-02_08-00-00"];
        for n in all {
            std::fs::write(at(n), b"clip").unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        assert_eq!(crate::footage::inventory::footage_days(&f.app.state_of("car").unwrap().recordings), ["2026-06-01", "2026-06-02"]);
        let who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let ask = |body: Value| match handle(&f.app, &who, "POST", &["vehicles", "car", "trash-days"], &HashMap::new(), Some(&body)).unwrap().unwrap() {
            Reply::Json(v) => v,
            _ => panic!("not JSON"),
        };
        let wait = |gone: &str| {
            for _ in 0..400 {
                if !at(gone).exists() && f.app.state_of("car").unwrap().recordings.iter().all(|r| r.files().all(|(x, _)| !x.contains(gone))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            panic!("{gone} did not move");
        };
        // not told of unless asked
        assert_eq!(ask(json!({ "day": "2026-06-02", "preview": true })).get("crossing"), None);
        let p = ask(json!({ "day": "2026-06-02", "preview": true, "crossing": true }));
        assert_eq!((&p["recordings"], &p["crossing"]), (&json!(1), &json!({ "recordings": 1, "minutes": 3, "bytes": 12 })));
        // deleted through the 1st: its evening only
        assert_eq!(ask(json!({ "day": "2026-06-01", "through": true, "preview": true, "crossing": true }))["crossing"]["minutes"], 2);
        // protected: not a minute of it
        let drive = f.app.state_of("car").unwrap().recordings.iter().find(|r| r.day == "2026-06-01").unwrap().clone();
        let rels: Vec<String> = drive.files().map(|(x, _)| x.to_string()).collect();
        bin::set_protected(&f.app, "car", &rels, true).unwrap();
        f.app.rebuild("car", None);
        assert_eq!(ask(json!({ "day": "2026-06-02", "preview": true, "crossing": true })).get("crossing"), None);
        bin::set_protected(&f.app, "car", &rels, false).unwrap();
        f.app.rebuild("car", None);
        // asked for those minutes only: the day's other drive is left, and not called protected
        let p = ask(json!({ "day": "2026-06-02", "preview": true, "crossing": "only" }));
        assert_eq!((&p["recordings"], &p["protected"]), (&json!(0), &json!(0)));
        // without the owner's word the drive stays whole
        assert_eq!(ask(json!({ "day": "2026-06-02" }))["started"], true);
        wait("2026-06-02_08-00-00");
        assert!(all[..5].iter().all(|n| at(n).exists()));
        // with it, only the minutes of that day go
        let out = ask(json!({ "day": "2026-06-02", "crossing": "only" }));
        assert_eq!((&out["started"], &out["recordings"]), (&json!(true), &json!(0)));
        for n in &all[2..5] {
            wait(n);
        }
        assert!(at(all[0]).exists() && at(all[1]).exists(), "never the evening before");
        let left = f.app.state_of("car").unwrap().recordings.clone();
        assert_eq!(left.iter().map(|r| (r.day.as_str(), r.last_day.as_str(), r.clip_count)).collect::<Vec<_>>(), [("2026-06-01", "2026-06-01", 2)]);
        let item = f.app.core.db().bin_items(Some("car")).unwrap().into_iter().find(|i| i.files.len() == 3).unwrap();
        assert_eq!(item.start_at.as_deref(), Some("2026-06-02 00:00:00"));
        bin::restore(&f.app, &item.id).unwrap();
        assert!(all[..5].iter().all(|n| at(n).exists()));
    }

    #[test]
    fn an_event_past_midnight_is_told_to_stay_beside_the_minutes_of_a_drive() {
        let f = crate::footage::testing::on_core("routes-midnight-event");
        let cam = f.dir.join("footage/car/TeslaCam");
        for rel in [
            "RecentClips/2026-06-01_23-59-00-front.mp4",
            "RecentClips/2026-06-02_00-00-00-front.mp4",
            "SentryClips/2026-06-02_00-04-00/2026-06-01_23-55-00-front.mp4",
            "SentryClips/2026-06-02_00-04-00/2026-06-02_00-04-00-front.mp4",
        ] {
            std::fs::create_dir_all(cam.join(rel).parent().unwrap()).unwrap();
            std::fs::write(cam.join(rel), b"clip").unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let p = match handle(&f.app, &who, "POST", &["vehicles", "car", "trash-days"], &HashMap::new(), Some(&json!({ "day": "2026-06-01", "preview": true, "crossing": true }))).unwrap().unwrap() {
            Reply::Json(v) => v,
            _ => panic!("not JSON"),
        };
        assert_eq!((&p["continuing"], &p["crossing"]), (&json!(2), &json!({ "recordings": 1, "minutes": 1, "bytes": 4, "staying": 1 })));
    }

    #[test]
    fn the_log_names_what_a_renamed_and_a_removed_vehicle_was_for_the_support_bundle() {
        let f = crate::footage::testing::on_core("routes-former");
        let who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let call = |method: &str, body: Value| handle(&f.app, &who, method, &["vehicles", "car"], &HashMap::new(), Some(&body)).unwrap().map(|_| ()).unwrap();
        call("PUT", json!({ "name": "Van" }));
        assert_eq!(f.logged("Vehicle \"Car\" (car) has a new name"), 1);
        call("DELETE", json!(null));
        assert_eq!(f.logged("Vehicle \"Van\" (car) removed (its footage is untouched), folder /"), 1);
    }

    #[test]
    fn a_policy_is_previewed_without_being_saved() {
        let f = crate::footage::testing::on_core("routes-preview");
        let who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: false };
        let call = |id: &str, body: Value| handle(&f.app, &who, "POST", &["vehicles", id, "policy", "preview"], &HashMap::new(), Some(&body)).unwrap().map(|r| match r {
            Reply::Json(v) => v,
            _ => panic!("not JSON"),
        });
        let out = call("car", json!({ "enabled": true, "keepDays": { "Recent": "10" } })).unwrap();
        assert_eq!((&out["policy"]["keepDays"]["Recent"], &out["preview"]["known"]), (&json!(10), &json!(false)));
        assert_eq!(f.kept("policy:car"), None);
        assert_eq!(call("nope", json!({})).map(|_| ()).unwrap_err().status, 404);
    }

    #[test]
    fn a_vehicle_a_conversion_works_on_keeps_its_source_until_it_is_paused() {
        let dir = std::env::temp_dir().join(format!("lean-routes-busy-{}-{}", std::process::id(), crate::footage::random_hex(3)));
        let (footage, data) = (dir.join("footage"), dir.join("data"));
        for d in [footage.join("car"), footage.join("other"), data.clone()] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(dir.join("mountinfo"), "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n").unwrap();
        let core = Arc::new(Converting(LocalCore::memory(), Mutex::new(HashSet::new())));
        let vehicles = Vehicles::new(core.clone(), Options { footage_root: footage.clone(), folder_roots: vec![footage.clone()], protected_dirs: vec![data.clone()], mountinfo: dir.join("mountinfo"), default_tz: None });
        let catalog = crate::catalog::Catalog::open(&data.join("lean-catalog.sqlite")).unwrap();
        let app = App::new(vehicles, core.clone(), catalog, dir.clone(), crate::thumbnails::Thumbnails::new(data.join("thumbnails"), "ffmpeg".into(), 1));
        let source = |name: &str| json!({ "type": "path", "path": footage.join(name).to_string_lossy() });
        app.vehicles.add(&json!({ "id": "car", "name": "Car", "source": source("car") })).unwrap();
        let healthy = || {
            for _ in 0..200 {
                if app.vehicles.share("car").is_some_and(|s| s.is_healthy()) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            panic!("not healthy");
        };
        healthy();
        let who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let call = |method: &str, body: Value| handle(&app, &who, method, &["vehicles", "car"], &HashMap::new(), Some(&body)).unwrap().map(|_| ()).map_err(|e| e.status);
        core.1.lock().unwrap().insert(footage.join("car/TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4"));
        assert_eq!(call("PUT", json!({ "source": source("other") })), Err(409));
        assert_eq!(call("DELETE", json!(null)), Err(409));
        assert_eq!(app.vehicles.get("car").unwrap().root, footage.join("car"), "nothing changed");
        // its name, or the same source sent again, changes nothing the conversion needs
        assert_eq!(call("PUT", json!({ "name": "Car 2", "source": source("car") })), Ok(()));
        // paused: no clip in hand
        core.1.lock().unwrap().clear();
        assert_eq!(call("PUT", json!({ "source": source("other") })), Ok(()));
        healthy();
        // a clip in hand on another vehicle's footage
        core.1.lock().unwrap().insert(footage.join("car/TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4"));
        assert_eq!(call("DELETE", json!(null)), Ok(()));
        app.vehicles.stop_all();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
