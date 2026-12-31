//! Home Assistant (crate::mqtt) on the real server: what it is shown (the server, each vehicle,
//! the car's data), what its commands do, its settings (GET / PUT /api/mqtt, admins only) and the
//! changes that make it read again at once (the live-update hub).

use super::Server;
use crate::core::http::{Ctx, HttpError, Reply};
use crate::mqtt::ha::{slug, Alert, Control, Device, Entity, Snapshot, NONE};
use crate::mqtt::{Mqtt, Settings, Source};
use crate::converter::auto_convert::Auto;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

const KEY: &str = "mqtt";
const PUBLISHED_KEY: &str = "mqtt-published";
/// the state and attributes topics each broker was given to keep: { "host:port": [topics] }
const RETAINED_KEY: &str = "mqtt-retained";
/// Held while that list is read and written
static RETAINED: Mutex<()> = Mutex::new(());
/// what the "Automatic conversion" switch turned off: { configs, saved }, until it is on again
const AUTO_KEY: &str = "mqtt-auto-off";
/// Held while the switch is used and while its list is checked (an OFF writes the list first)
static AUTO_SWITCH: Mutex<()> = Mutex::new(());
const AUTO_CHECK: std::time::Duration = std::time::Duration::from_secs(10);
/// each car's entities Home Assistant was shown (see Cars)
const CARS_KEY: &str = "mqtt-cars";

pub struct Wired {
    srv: Weak<Server>,
    cars: Mutex<Option<Cars>>,
}

pub fn make(srv: &Arc<Server>) -> Arc<Mqtt> {
    Mqtt::new(Arc::new(Wired { srv: Arc::downgrade(srv), cars: Mutex::new(None) }), srv.rt.clone())
}

// ---- the car's entities, kept when a value is missing from the newest data (they would be
// deleted in Home Assistant, and made again once the signal is heard)

/// The entities whose last value still says something while it is not heard; any other is unknown then.
const HOLDS: [&str; 11] = ["car_battery", "car_range", "car_energyremaining", "car_odometer", "car_tire1", "car_tire2", "car_tire3", "car_tire4", "car_updated", "car_stale", "location"];

#[derive(Default)]
struct Cars {
    /// each vehicle's entities as last shown
    shown: HashMap<String, Vec<Entity>>,
    /// the same as kept in manager.db, and what it has
    next: BTreeMap<String, Value>,
    written: Value,
}

impl Cars {
    fn load(srv: &Server) -> Cars {
        let written = srv.state.db.get(CARS_KEY).ok().flatten().unwrap_or(json!({}));
        let next: BTreeMap<String, Value> = written.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())).collect();
        let shown = next.iter().map(|(k, v)| (k.clone(), v.as_array().into_iter().flatten().filter_map(entity_from).collect())).collect();
        Cars { shown, next, written }
    }
}

/// The car's entities of its newest data.
fn car_entities(latest: &crate::can::now::Latest, place: Option<(f64, f64, Option<f64>)>) -> Vec<Entity> {
    let mut e = Vec::new();
    for st in &latest.stats {
        let id = format!("car_{}", slug(st.id));
        let mut x = Entity::new(&id, "sensor", st.label);
        x = match &st.value {
            Value::Number(n) => x.number(n.as_f64()).with("state_class", json!("measurement")),
            other => x.state(other.as_str().unwrap_or(NONE).to_string()),
        };
        if !st.unit.is_empty() && st.value.is_number() {
            x = x.with("unit_of_measurement", json!(st.unit));
            if let Some(c) = class_of(st.id, &st.unit) {
                x = x.with("device_class", json!(c));
            }
        }
        e.push(x);
    }
    e.push(Entity::new("car_updated", "sensor", "Car data updated").state(iso(latest.at)).with("device_class", json!("timestamp")).with("entity_category", json!("diagnostic")));
    e.push(Entity::new("car_stale", "binary_sensor", "Car data stale").on(latest.stale).with("entity_category", json!("diagnostic")));
    if let Some((la, lo, acc)) = place {
        let mut a = json!({ "latitude": la, "longitude": lo });
        if let Some(acc) = acc {
            a["gps_accuracy"] = json!(acc);
        }
        e.push(Entity::new("location", "device_tracker", "Location").with("source_type", json!("gps")).attrs(a));
    }
    e
}

/// Those read now, and those shown before that are missing from it.
fn keep_shown(mut now: Vec<Entity>, before: &[Entity]) -> Vec<Entity> {
    for k in before {
        if now.iter().any(|e| e.id == k.id) {
            continue;
        }
        let mut k = k.clone();
        if !HOLDS.contains(&k.id.as_str()) {
            k.state = Some(NONE.into());
        }
        now.push(k);
    }
    now
}

/// As kept in manager.db: the value only of those not read now, so it is not written at every read.
fn stored_entities(all: &[Entity], read: &HashSet<String>) -> Value {
    json!(all
        .iter()
        .map(|e| {
            let held = !read.contains(&e.id);
            json!({ "id": e.id, "component": e.component, "name": e.name, "config": e.config, "state": e.state.as_ref().filter(|_| held), "attributes": e.attributes.as_ref().filter(|_| held) })
        })
        .collect::<Vec<_>>())
}

fn entity_from(v: &Value) -> Option<Entity> {
    let component = match v["component"].as_str()? {
        "sensor" => "sensor",
        "binary_sensor" => "binary_sensor",
        "device_tracker" => "device_tracker",
        _ => return None,
    };
    let mut e = Entity::new(v["id"].as_str()?, component, v["name"].as_str()?);
    e.config = v["config"].clone();
    Some(if component == "device_tracker" { e.attrs(if v["attributes"].is_object() { v["attributes"].clone() } else { json!({}) }) } else { e.state(v["state"].as_str().unwrap_or(NONE)) })
}

// ---- the "Automatic conversion" switch

fn root_of(config: &Value) -> &str {
    config["sourceRoot"].as_str().unwrap_or("")
}

/// A car's settings without what its saved copy leaves out.
fn plain(config: &Value) -> Value {
    let mut c = config.clone();
    if let Some(m) = c.as_object_mut() {
        m.shift_remove("nodesOff");
    }
    c
}

/// OFF: no vehicle converts by itself; which did, and how, is given to `keep` for the next ON.
/// Each vehicle's settings stay saved, as when it is turned off in the Encoder page.
fn auto_off(auto: &Arc<Auto>, keep: &dyn Fn(Value)) -> Result<(), String> {
    let settings = auto.get_state()["settings"].clone();
    let configs = settings["configs"].as_array().cloned().unwrap_or_default();
    if !configs.is_empty() {
        keep(json!({ "configs": configs, "saved": false }));
        let mut next = settings;
        next["enabled"] = json!(false);
        next["configs"] = json!([]);
        auto.configure(&next).map_err(|e| format!("the converter said {e}"))?;
        // (one that could not be saved comes from what was kept above)
        if configs.iter().filter(|c| auto.save_vehicle(c).is_err()).count() == 0 {
            keep(json!({ "configs": configs, "saved": true }));
        }
    }
    if auto.get_state()["settings"]["enabled"] == true {
        return Err("automatic conversion is still on: turn it off in the Encoder page".into());
    }
    Ok(())
}

/// ON: the vehicles the last OFF turned off, as they were (or as saved since). `known`: whether
/// the folder is still a vehicle's. Without an OFF to go back to, the one vehicle with saved
/// settings; never a guess between several, as converting may replace their footage.
fn auto_on(auto: &Arc<Auto>, kept: &Value, known: &dyn Fn(&str) -> bool) -> Result<(), String> {
    let st = auto.get_state();
    if st["settings"]["enabled"] == true {
        return Ok(());
    }
    let saved: Vec<Value> = st["saved"].as_array().into_iter().flatten().filter(|c| known(root_of(c))).cloned().collect();
    let mut configs: Vec<Value> = Vec::new();
    for c in kept["configs"].as_array().into_iter().flatten().filter(|c| known(root_of(c))) {
        match saved.iter().find(|s| root_of(s) == root_of(c)) {
            Some(s) if plain(s) != plain(c) => configs.push(s.clone()),
            Some(_) => configs.push(c.clone()),
            // (its saved settings were removed since, unless they could not be saved)
            None if kept["saved"] != true => configs.push(c.clone()),
            None => {}
        }
    }
    if configs.is_empty() {
        configs = match saved.len() {
            0 => return Err("set up automatic conversion once in the Encoder page first".into()),
            1 => saved,
            _ => return Err("several vehicles have saved settings: turn automatic conversion on once in the Encoder page first".into()),
        };
    }
    let mut next = st["settings"].clone();
    next["enabled"] = json!(true);
    next["configs"] = json!(configs);
    auto.configure(&next).map_err(|e| format!("the converter said {e}"))?;
    Ok(())
}

/// Whether what an OFF kept is past: automatic conversion is on again, by the switch or in the
/// Encoder page, so the next ON does not go back to it.
fn off_is_past(auto: &Arc<Auto>, kept: &Value) -> bool {
    !kept.is_null() && auto.get_state()["settings"]["enabled"] == true
}

/// Forgets what an OFF kept once it is past.
fn forget_off(srv: &Server) {
    let Some(conv) = srv.converter() else { return };
    let _held = AUTO_SWITCH.lock().unwrap_or_else(|e| e.into_inner());
    let kept = srv.state.db.get(AUTO_KEY).ok().flatten().unwrap_or(Value::Null);
    if off_is_past(&conv.runtime.auto, &kept) {
        if let Err(e) = srv.state.db.del(AUTO_KEY) {
            srv.state.log.warn(format!("Home Assistant (MQTT): the vehicles turned off before were not forgotten: {e}"));
        }
    }
}

pub fn stored(srv: &Server) -> Result<Settings, String> {
    let v = srv.state.db.get(KEY).map_err(|e| e.to_string())?;
    Ok(Settings::from_stored(&v.unwrap_or(Value::Null)))
}

/// At the start: connect when it is set up, and read again whenever the app announces a change.
pub fn start(srv: &Arc<Server>, m: &Arc<Mqtt>) {
    match stored(srv) {
        Ok(s) => m.apply(s),
        Err(e) => srv.state.log.warn(format!("Home Assistant (MQTT) is not started: its settings could not be read: {e}")),
    }
    // (also while it is not connected: the Encoder page may be used meanwhile)
    let weak = Arc::downgrade(srv);
    srv.rt.spawn(async move {
        loop {
            tokio::time::sleep(AUTO_CHECK).await;
            let Some(srv) = weak.upgrade() else { return };
            let _ = tokio::task::spawn_blocking(move || forget_off(&srv)).await;
        }
    });
    let (hub, m) = (srv.state.hub.clone(), m.clone());
    srv.rt.spawn(async move {
        let Some(mut sub) = hub.subscribe() else { return };
        while let Some(frame) = sub.rx.recv().await {
            if frame.starts_with(b"event: changed") {
                m.poke();
            }
        }
    });
}

/// GET /api/mqtt
pub fn get(srv: &Server, m: &Mqtt) -> Result<Reply, HttpError> {
    let s = stored(srv).map_err(|e| HttpError::new(500, &format!("The Home Assistant settings could not be read: {e}")))?;
    Ok(Reply::json(json!({ "settings": s.public(), "status": m.status() })))
}

/// PUT /api/mqtt
pub fn put(srv: &Server, m: &Mqtt, c: &mut Ctx) -> Result<Reply, HttpError> {
    let _held = crate::setting_edit();
    let old = stored(srv).map_err(|e| HttpError::new(500, &format!("The Home Assistant settings could not be read: {e}")))?;
    let body = c.body.clone().unwrap_or(Value::Null);
    let new = old.changed(&body).map_err(|e| HttpError::new(400, &e))?;
    srv.state.db.set(KEY, &new.to_stored()).map_err(|e| HttpError::new(500, &format!("The Home Assistant settings could not be saved: {e}")))?;
    let what = if !new.enabled { "off".to_string() } else { format!("on, broker {}:{}{}", new.host, new.port, if new.tls { " (TLS)" } else { "" }) };
    let controls: Vec<&str> = [(new.conversions, "conversions"), (new.vehicles, "vehicles"), (new.maintenance, "maintenance")].iter().filter(|x| x.0).map(|x| x.1).collect();
    srv.state.audit.info(format!("Home Assistant (MQTT) settings saved: {what}; controls: {}: {}", if controls.is_empty() { "none".into() } else { controls.join(", ") }, c.by(c.user.as_deref())));
    m.apply(new.clone());
    Ok(Reply::json(json!({ "settings": new.public(), "status": m.status() })))
}

/// A size in GB (memory in MB): Home Assistant's MQTT sensors take no suggested
/// unit, so bytes would be shown as bytes. The owner can still pick another
/// unit in Home Assistant, as it is a data_size.
fn size(id: &str, name: &str, v: Option<f64>) -> Entity {
    let (unit, per) = if id == "memory" { ("MB", 1e6) } else { ("GB", 1e9) };
    let e = Entity::new(id, "sensor", name).with("device_class", json!("data_size")).with("unit_of_measurement", json!(unit)).with("state_class", json!("measurement")).with("suggested_display_precision", json!(if id == "memory" { 0 } else { 2 }));
    match v.filter(|x| x.is_finite()) {
        Some(b) => e.state(format!("{:.3}", b / per)),
        None => e.number(None),
    }
}

fn count(id: &str, name: &str, v: Option<f64>, icon: &str) -> Entity {
    Entity::new(id, "sensor", name).number(v).with("state_class", json!("measurement")).with("icon", json!(icon))
}

fn button(id: &str, name: &str, icon: &str, c: Control) -> Entity {
    Entity::new(id, "button", name).with("icon", json!(icon)).with("payload_press", json!("PRESS")).control(c)
}

fn iso(ms: f64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms as i64).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).unwrap_or_else(|| NONE.into())
}

/// Home Assistant's device class for a CAN value's unit (only pairs it accepts).
fn class_of(id: &str, unit: &str) -> Option<&'static str> {
    Some(match unit {
        "km/h" | "mph" => "speed",
        "%" if id == "battery" => "battery",
        "km" | "mi" | "m" | "ft" => "distance",
        "°C" | "°F" => "temperature",
        "W" | "kW" => "power",
        "V" => "voltage",
        "A" => "current",
        "kWh" | "Wh" => "energy_storage",
        "bar" | "psi" | "kPa" => "pressure",
        "h" | "min" | "s" => "duration",
        _ => return None,
    })
}

/// The running (or last) conversion: its snapshot, or None.
fn current_job(srv: &Server) -> Option<Value> {
    let conv = srv.converter()?;
    let r = conv.bridge.invoke("getCurrent", None, None);
    r["value"].as_object().map(|_| r["value"].clone())
}

const ACTIVE: [&str; 10] = ["discovering", "waiting", "staging", "encoding", "writing-telemetry", "verifying", "copying", "replacing", "paused", "paused_network"];

/// (done, total, failed) clips of a job
fn tally(job: &Value) -> (f64, f64, f64) {
    let c = &job["itemStateCounts"];
    if c.is_object() && job["itemCount"].is_number() {
        let n = |k: &str| c[k].as_f64().unwrap_or(0.0);
        return (n("completed") + n("skipped") + n("failed"), job["itemCount"].as_f64().unwrap_or(0.0), n("failed"));
    }
    let items: Vec<&Value> = job["items"].as_array().map(|a| a.iter().filter(|i| i["kind"] == "video").collect()).unwrap_or_default();
    let is = |s: &str| items.iter().filter(|i| i["state"] == s).count() as f64;
    (is("completed") + is("skipped") + is("failed"), items.len() as f64, is("failed"))
}

impl Wired {
    fn srv(&self) -> Result<Arc<Server>, String> {
        self.srv.upgrade().ok_or_else(|| "the server is stopping".to_string())
    }

    fn server_device(&self, srv: &Server, s: &Settings, version: &str) -> Device {
        let mut e = Vec::new();
        let ops = srv.ops();
        // overview
        let open = ops.map(|o| crate::ops::store::list(&o.ctx.read_db(), true, 200, None)).and_then(Result::ok).unwrap_or_default();
        let level = |l: &str| open.iter().filter(|n| n["level"] == l).count();
        e.push(count("alerts_open", "Open alerts", Some(open.len() as f64), "mdi:bell-alert").attrs(json!({ "critical": level("critical"), "warning": level("warning"), "info": level("info"), "titles": open.iter().take(20).map(|n| n["title"].clone()).collect::<Vec<_>>() })));
        let last = ops.and_then(|o| o.health.last());
        let bad: Vec<Value> = last.as_ref().and_then(|l| l["checks"].as_array()).map(|c| c.iter().filter(|x| x["status"] == "bad").map(|x| x["label"].clone()).collect()).unwrap_or_default();
        e.push(count("health_failing", "Health checks failing", last.as_ref().map(|_| bad.len() as f64), "mdi:stethoscope").attrs(json!({ "failing": bad, "checked": last.as_ref().and_then(|l| l["at"].as_f64()).map(iso) })));
        e.push(Entity::new("health_problem", "binary_sensor", "Health problem").with("device_class", json!("problem")).on(!bad.is_empty() || level("critical") > 0));
        let infos: Vec<_> = srv.app().vehicles.list().iter().filter_map(|v| super::ops::vehicle_info(srv, &v.id)).collect();
        let sum = |f: &dyn Fn(&crate::ops::ctx::VehicleInfo) -> Option<f64>| -> Option<f64> { infos.iter().map(f).sum::<Option<f64>>() };
        e.push(size("footage_total", "Footage", sum(&|v| v.footage_bytes)));
        e.push(size("recycle_bin_total", "Recycle Bin", sum(&|v| v.bin_bytes)));
        e.push(size("memory", "Memory used", crate::ops::diag::rss_bytes()).with("entity_category", json!("diagnostic")));
        e.push(Entity::new("shares_down", "sensor", "Shares down").number(Some(infos.iter().filter(|v| !v.status.as_ref().is_some_and(|s| s.healthy)).count() as f64)).with("icon", json!("mdi:folder-network")));
        // conversions
        let job = current_job(srv);
        let active = job.as_ref().is_some_and(|j| j["state"].as_str().is_some_and(|s| ACTIVE.contains(&s)));
        let state = if active { job.as_ref().and_then(|j| j["state"].as_str()).unwrap_or("idle").replace('_', " ") } else { "idle".into() };
        let (done, total, failed) = job.as_ref().filter(|_| active).map(tally).unwrap_or((0.0, 0.0, 0.0));
        e.push(Entity::new("conversion", "sensor", "Conversion").state(state).with("icon", json!("mdi:movie-cog")).attrs(json!({ "done": done as u64, "total": total as u64, "failed": failed as u64, "folder": job.as_ref().filter(|_| active).and_then(|j| j["config"]["sourceRoot"].as_str()) })));
        e.push(Entity::new("conversion_progress", "sensor", "Conversion progress").number(if active && total > 0.0 { Some((done / total * 1000.0).round() / 10.0) } else { None }).with("unit_of_measurement", json!("%")).with("icon", json!("mdi:progress-clock")));
        e.push(Entity::new("converting", "binary_sensor", "Converting").with("device_class", json!("running")).on(active && !job.as_ref().is_some_and(|j| j["state"].as_str().is_some_and(|s| s.starts_with("paused")))));
        let paused = active && job.as_ref().is_some_and(|j| j["state"].as_str().is_some_and(|s| s.starts_with("paused")));
        e.push(Entity::new("conversion_paused", "switch", "Conversion paused").on(paused).with("icon", json!("mdi:pause-circle")).control(Control::Conversions));
        let auto = srv.converter().map(|c| c.bridge.invoke("getAuto", None, None)["value"].clone()).unwrap_or(Value::Null);
        e.push(Entity::new("auto_convert", "switch", "Automatic conversion").on(auto["settings"]["enabled"] == true).with("icon", json!("mdi:autorenew")).control(Control::Conversions));
        let conc = job.as_ref().filter(|_| active).and_then(|j| j["config"]["concurrency"].as_f64()).or_else(|| auto["settings"]["configs"][0]["concurrency"].as_f64());
        e.push(Entity::new("clips_at_once", "number", "Clips at once").number(conc).with("min", json!(1)).with("max", json!(64)).with("step", json!(1)).with("mode", json!("box")).with("icon", json!("mdi:layers-triple")).control(Control::Conversions));
        e.push(button("check_auto_now", "Check for new footage to convert", "mdi:magnify-scan", Control::Conversions));
        // updates
        if let Some(o) = ops {
            if let Ok(u) = o.updates.status() {
                let mine = u["current"]["build"].as_u64().map(|b| format!("Build {b}")).unwrap_or_else(|| version.to_string());
                let latest = if u["updateAvailable"] == true { u["latest"]["build"].as_u64().map(|b| format!("Build {b}")).unwrap_or_else(|| "newer".into()) } else { mine.clone() };
                let notes: Vec<String> = u["latest"]["notes"].as_array().map(|a| a.iter().flat_map(|b| b["changes"].as_array().cloned().unwrap_or_default()).map(|c| format!("{}: {}", c["type"].as_str().unwrap_or(""), c["text"].as_str().unwrap_or(""))).collect()).unwrap_or_default();
                let summary: String = notes.join("\n").chars().take(250).collect();
                let mut st = json!({ "installed_version": mine, "latest_version": latest, "title": "Sentry Manager", "release_url": "https://github.com/Sentry-Six/Sentry-Manager/releases" });
                if !summary.is_empty() {
                    st["release_summary"] = json!(summary);
                }
                e.push(Entity::new("update", "update", "Update").state(st.to_string()).with("entity_category", json!("diagnostic")));
                e.push(Entity::new("critical_update", "binary_sensor", "Critical update").with("device_class", json!("update")).on(u["critical"].is_object()).attrs(json!({ "reason": u["critical"]["reason"] })));
            }
        }
        e.push(Entity::new("alert", "event", "Alert").with("event_types", json!(["critical", "warning", "info"])).with("icon", json!("mdi:bell-ring")));
        // maintenance
        e.push(button("run_health_check", "Run health check", "mdi:stethoscope", Control::Maintenance));
        e.push(button("check_updates", "Check for updates", "mdi:update", Control::Maintenance));
        e.push(button("clear_jobs", "Clear finished jobs", "mdi:broom", Control::Maintenance));
        let _ = s;
        Device { id: "server".into(), name: "Sentry Manager".into(), model: "Server", entities: e }
    }

    fn vehicle_device(&self, srv: &Server, s: &Settings, v: &crate::footage::vehicles::Vehicle) -> Device {
        let app = srv.app();
        let info = super::ops::vehicle_info(srv, &v.id);
        let summary = crate::footage::routes::vehicle_summary(app, v).unwrap_or(Value::Null);
        let inv = &summary["inventory"];
        let mut e = Vec::new();
        let share = info.as_ref().and_then(|i| i.status.clone());
        e.push(Entity::new("share", "binary_sensor", "Footage share").with("device_class", json!("connectivity")).on(share.as_ref().is_some_and(|s| s.healthy)).attrs(json!({ "writable": share.as_ref().and_then(|s| s.writable), "error": share.as_ref().and_then(|s| s.last_error.clone()) })));
        e.push(Entity::new("scanning", "binary_sensor", "Scanning").with("device_class", json!("running")).on(summary["scanning"] == true));
        e.push(size("footage", "Footage", info.as_ref().and_then(|i| i.footage_bytes)));
        e.push(count("recordings", "Recordings", info.as_ref().and_then(|i| i.recordings), "mdi:filmstrip-box-multiple"));
        e.push(count("days_kept", "Days kept", inv["days"].as_f64(), "mdi:calendar-range").with("unit_of_measurement", json!("d")));
        e.push(Entity::new("oldest_day", "sensor", "Oldest footage").state(inv["firstDay"].as_str().unwrap_or(NONE)).with("device_class", json!("date")));
        e.push(Entity::new("newest_day", "sensor", "Newest footage").state(inv["lastDay"].as_str().unwrap_or(NONE)).with("device_class", json!("date")));
        e.push(Entity::new("last_scan", "sensor", "Last scan").state(inv["scannedAt"].as_f64().map(iso).unwrap_or_else(|| NONE.into())).with("device_class", json!("timestamp")).with("entity_category", json!("diagnostic")));
        e.push(size("recycle_bin", "Recycle Bin", info.as_ref().and_then(|i| i.bin_bytes)));
        e.push(size("share_free", "Share free space", share.as_ref().and_then(|s| s.free_bytes)));
        e.push(Entity::new("days_until_full", "sensor", "Days until full").number(info.as_ref().and_then(|i| i.days_left).map(|d| d.floor())).with("unit_of_measurement", json!("d")).with("icon", json!("mdi:harddisk-plus")));
        // Sentry USB
        if let Some(can) = srv.can() {
            let u = can.usb.api(&v.id);
            if u["present"] == true {
                e.push(Entity::new("sentry_usb", "sensor", "Sentry USB").state(u["state"].as_str().unwrap_or(NONE)).with("icon", json!("mdi:usb-flash-drive")).attrs(json!({ "summary": u["summary"], "detail": u["detail"], "last_archive": u["archive"]["result"], "files_in_transfer": u["transfer"]["files"], "expected_finish": u["transfer"]["expectedFinishAt"].as_f64().map(iso) })));
            }
        }
        // car data from the CAN Bridge (nothing when no key is mapped to the car)
        if s.car_data {
            let now = srv.can().and_then(|c| c.car_now(&v.id)).map(|(latest, place)| car_entities(&latest, place));
            if now.is_some() || srv.can().is_none_or(|c| !c.keys_for(&v.id).is_empty()) {
                e.extend(self.with_shown(srv, &v.id, now.unwrap_or_default()));
            }
        }
        e.push(button("scan_now", "Scan now", "mdi:refresh", Control::Vehicles));
        e.push(button("reconnect_share", "Reconnect share", "mdi:lan-connect", Control::Vehicles));
        Device { id: format!("vehicle_{}", slug(&v.id)), name: v.name.clone(), model: "Vehicle", entities: e }
    }

    /// The car's entities of now with those shown before, remembered for the next read.
    fn with_shown(&self, srv: &Server, vehicle: &str, now: Vec<Entity>) -> Vec<Entity> {
        let mut held = self.cars.lock().unwrap_or_else(|e| e.into_inner());
        let cars = held.get_or_insert_with(|| Cars::load(srv));
        let read: HashSet<String> = now.iter().map(|e| e.id.clone()).collect();
        let all = keep_shown(now, cars.shown.get(vehicle).map_or(&[][..], Vec::as_slice));
        if !all.is_empty() {
            cars.next.insert(vehicle.to_string(), stored_entities(&all, &read));
            cars.shown.insert(vehicle.to_string(), all.clone());
        }
        all
    }

    /// After a read: forgets the cars that are gone (all of them while the car's data is not
    /// sent) and keeps the rest in manager.db when it changed, so a restart deletes none.
    fn save_cars(&self, srv: &Server, vehicles: &[String], on: bool) {
        let mut held = self.cars.lock().unwrap_or_else(|e| e.into_inner());
        let cars = held.get_or_insert_with(|| Cars::load(srv));
        cars.shown.retain(|k, _| on && vehicles.contains(k));
        cars.next.retain(|k, _| on && vehicles.contains(k));
        let v = json!(cars.next);
        if v != cars.written {
            match srv.state.db.set(CARS_KEY, &v) {
                Ok(()) => cars.written = v,
                Err(e) => srv.state.log.warn(format!("Home Assistant (MQTT): the list of the cars' entities was not kept: {e}")),
            }
        }
    }

    fn vehicle_of(&self, srv: &Server, device: &str) -> Option<crate::footage::vehicles::Vehicle> {
        let want = device.strip_prefix("vehicle_")?;
        srv.app().vehicles.list().into_iter().find(|v| slug(&v.id) == want)
    }
}

impl Source for Wired {
    fn snapshot(&self, s: &Settings) -> Snapshot {
        let Ok(srv) = self.srv() else { return Snapshot::default() };
        let info = crate::ops::build::read_build_info(&srv.state.config.app_root);
        let version = info["build"].as_u64().map(|b| format!("Build {b}")).or_else(|| info["sha"].as_str().map(|s| s.chars().take(7).collect())).unwrap_or_else(|| "built from source".into());
        let mut devices = vec![self.server_device(&srv, s, &version)];
        let vehicles = srv.app().vehicles.list();
        for v in &vehicles {
            devices.push(self.vehicle_device(&srv, s, v));
        }
        // (none: maybe only unreadable now)
        if !vehicles.is_empty() {
            self.save_cars(&srv, &vehicles.iter().map(|v| v.id.clone()).collect::<Vec<_>>(), s.car_data);
        }
        let alerts = srv
            .ops()
            .and_then(|o| crate::ops::store::list(&o.ctx.read_db(), true, 200, None).ok())
            .unwrap_or_default()
            .iter()
            .filter_map(|n| {
                Some(Alert {
                    id: n["id"].as_i64()?,
                    level: n["level"].as_str().unwrap_or("info").to_string(),
                    kind: n["kind"].as_str().unwrap_or("").to_string(),
                    title: n["title"].as_str().unwrap_or("").to_string(),
                    message: n["message"].as_str().unwrap_or("").to_string(),
                    vehicle: n["vehicleId"].as_str().map(String::from),
                })
            })
            .collect();
        Snapshot { version, devices, alerts }
    }

    fn newest_alert(&self) -> Option<i64> {
        let srv = self.srv().ok()?;
        let open = crate::ops::store::list(&srv.ops()?.ctx.read_db(), true, 200, None).ok()?;
        open.iter().filter_map(|n| n["id"].as_i64()).max().or(Some(0))
    }

    fn command(&self, device: &str, entity: &str, payload: &str) -> Result<String, String> {
        let srv = self.srv()?;
        let audit = |what: &str| srv.state.audit.info(format!("{what}: by Home Assistant (MQTT)"));
        let on = match payload.trim() {
            "ON" => Some(true),
            "OFF" => Some(false),
            _ => None,
        };
        let conv = || srv.converter().ok_or_else(|| "the converter is still starting".to_string());
        let checked = |r: Value| -> Result<Value, String> {
            if r["ok"] == true {
                Ok(r["value"].clone())
            } else {
                Err(format!("the converter said {}", r["error"]["code"].as_str().unwrap_or("no")))
            }
        };
        if device == "server" {
            return match entity {
                "conversion_paused" => {
                    let on = on.ok_or("send ON or OFF")?;
                    let job = current_job(&srv).filter(|j| j["state"].as_str().is_some_and(|s| ACTIVE.contains(&s))).ok_or("no conversion is running")?;
                    let id = job["id"].clone();
                    checked(conv()?.bridge.invoke(if on { "pause" } else { "resume" }, Some(json!({ "jobId": id })), None))?;
                    audit(if on { "Conversion paused" } else { "Conversion resumed" });
                    Ok(format!("conversion {}", if on { "paused" } else { "resumed" }))
                }
                "auto_convert" => {
                    let on = on.ok_or("send ON or OFF")?;
                    let auto = &conv()?.runtime.auto;
                    let held = AUTO_SWITCH.lock().unwrap_or_else(|e| e.into_inner());
                    if on {
                        let kept = srv.state.db.get(AUTO_KEY).map_err(|e| e.to_string())?.unwrap_or(Value::Null);
                        // (a vehicle removed since is not converted; one that cannot be read now still is one)
                        let known = |root: &str| !matches!(super::converter::try_vehicle_of(&srv, root), Ok(None)) || srv.state.config.extra_roots.iter().any(|r| std::path::Path::new(root).starts_with(r));
                        auto_on(auto, &kept, &known)?;
                    } else {
                        auto_off(auto, &|v| {
                            if let Err(e) = srv.state.db.set(AUTO_KEY, &v) {
                                srv.state.log.warn(format!("Home Assistant (MQTT): the vehicles to turn on again were not kept: {e}"));
                            }
                        })?;
                    }
                    drop(held);
                    if on {
                        forget_off(&srv);
                    }
                    audit(if on { "Automatic conversion turned on" } else { "Automatic conversion turned off" });
                    Ok(format!("automatic conversion {}", if on { "on" } else { "off" }))
                }
                "clips_at_once" => {
                    let n: f64 = payload.trim().parse().map_err(|_| "send a number")?;
                    let n = n.round();
                    if !(1.0..=64.0).contains(&n) {
                        return Err("clips at once is from 1 to 64".into());
                    }
                    let job = current_job(&srv).filter(|j| j["state"].as_str().is_some_and(|s| ACTIVE.contains(&s))).ok_or("it can be changed while a conversion runs")?;
                    if job["config"]["lanes"].as_array().is_some_and(|l| !l.is_empty()) {
                        return Err("this conversion uses lanes per device: change them in the Encoder page".into());
                    }
                    checked(conv()?.bridge.invoke("setConcurrency", Some(json!({ "jobId": job["id"], "concurrency": n as u64 })), None))?;
                    audit(&format!("Clips at once set to {n}"));
                    Ok(format!("clips at once set to {n}"))
                }
                "check_auto_now" => {
                    checked(conv()?.bridge.invoke("checkAutoNow", None, None))?;
                    Ok("checked for new footage to convert".into())
                }
                "run_health_check" => {
                    let o = srv.ops().ok_or("the server is starting")?.clone();
                    std::thread::spawn(move || {
                        o.run_health();
                    });
                    Ok("health check started".into())
                }
                "check_updates" => {
                    let o = srv.ops().ok_or("the server is starting")?;
                    o.updates.check().map_err(|e| e.to_string())?;
                    Ok("checked for updates".into())
                }
                "clear_jobs" => {
                    let st = &srv.state;
                    if let Some(f) = st.hooks.settle_conversions.get() {
                        f();
                    }
                    let keep = st.hooks.conversions_active.get().map(|f| f()).unwrap_or_default();
                    let n = st.jobs.clear(None, &keep).map_err(|e| e.to_string())?;
                    audit(&format!("Jobs cleared: {n} finished job(s)"));
                    Ok(format!("{n} finished job(s) cleared"))
                }
                _ => Err("no such control".into()),
            };
        }
        let v = self.vehicle_of(&srv, device).ok_or("no such vehicle")?;
        let app = srv.app().clone();
        match entity {
            "scan_now" => {
                let job = app.core.job_start("scan", Some(&v.id), &format!("Refresh inventory of {}", v.name))?;
                let (a, id) = (app.clone(), v.id.clone());
                std::thread::spawn(move || match a.scan_now(&id, false) {
                    Ok(e) => a.core.job_finish(job, "done", &format!("{} recordings, {} files", e.recordings.len(), e.files), None),
                    Err(err) => a.core.job_finish(job, "failed", &err.message, None),
                });
                Ok(format!("scan of {} started", v.name))
            }
            "reconnect_share" => {
                app.vehicles.share(&v.id).ok_or("this vehicle has no share")?.reconnect();
                audit(&format!("Share of {} reconnected", v.name));
                Ok(format!("share of {} reconnecting", v.name))
            }
            _ => Err("no such control".into()),
        }
    }

    fn log(&self, level: &str, message: &str) {
        let Ok(srv) = self.srv() else { return };
        match level {
            "warn" => srv.state.log.warn(message.to_string()),
            "error" => srv.state.log.error(message.to_string()),
            _ => srv.state.log.info(message.to_string()),
        }
    }

    fn published(&self) -> Vec<String> {
        let Ok(srv) = self.srv() else { return vec![] };
        srv.state.db.get(PUBLISHED_KEY).ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
    }

    fn set_published(&self, topics: &[String]) {
        if let Ok(srv) = self.srv() {
            if let Err(e) = srv.state.db.set(PUBLISHED_KEY, &json!(topics)) {
                srv.state.log.warn(format!("Home Assistant (MQTT): the list of its entities was not kept: {e}"));
            }
        }
    }

    fn retained(&self, broker: &str) -> Option<Vec<String>> {
        let all = self.srv().ok()?.state.db.get(RETAINED_KEY).ok().flatten()?;
        serde_json::from_value(all.get(broker)?.clone()).ok()
    }

    fn cleanup_done(&self, id: &str) {
        let Ok(srv) = self.srv() else { return };
        let _held = crate::setting_edit();
        // A later edit (even another switch-off) must survive this run finishing.
        let done = srv.state.db.get(KEY).and_then(|current| {
            if let Some(mut v) = current.filter(|v| v["enabled"] == false && v["cleanupPending"] == id) {
                v.as_object_mut().unwrap().remove("cleanupPending");
                srv.state.db.set(KEY, &v)?;
            }
            Ok(())
        });
        if let Err(e) = done {
            srv.state.log.warn(format!("Home Assistant (MQTT): finishing the switch-off could not be recorded: {e}"));
        }
    }

    fn set_retained(&self, broker: &str, topics: &[String]) {
        let Ok(srv) = self.srv() else { return };
        let _held = RETAINED.lock().unwrap_or_else(|e| e.into_inner());
        let done = srv.state.db.get(RETAINED_KEY).and_then(|all| {
            let mut all = all.filter(Value::is_object).unwrap_or(json!({}));
            all[broker] = json!(topics);
            srv.state.db.set(RETAINED_KEY, &all)
        });
        if let Err(e) = done {
            srv.state.log.warn(format!("Home Assistant (MQTT): the list of what the broker keeps was not kept: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn car_units_get_classes_home_assistant_accepts() {
        assert_eq!(class_of("speed", "km/h"), Some("speed"));
        assert_eq!(class_of("battery", "%"), Some("battery"));
        assert_eq!(class_of("other", "%"), None);
        assert_eq!(class_of("tire1", "bar"), Some("pressure"));
        assert_eq!(class_of("gear", ""), None);
    }

    /// A converter that takes every job and never runs one.
    #[derive(Default)]
    struct Idle {
        started: Mutex<usize>,
    }

    impl crate::converter::auto_convert::AutoService for Idle {
        fn start(&self, _c: &Value) -> crate::converter::service::SResult<String> {
            *self.started.lock().unwrap() += 1;
            Ok("job".into())
        }
        fn get(&self, _id: &str) -> crate::converter::service::SResult<Value> {
            Ok(Value::Null)
        }
        fn list(&self) -> crate::converter::service::SResult<Vec<Value>> {
            Ok(vec![])
        }
        fn pause(&self, _id: &str) -> crate::converter::service::SResult<Value> {
            Ok(Value::Null)
        }
        fn resume(&self, _id: &str) -> crate::converter::service::SResult<Value> {
            Ok(Value::Null)
        }
        fn set_lanes(&self, _id: &str, _lanes: &Value) -> crate::converter::service::SResult<Value> {
            Ok(Value::Null)
        }
    }

    /// Automatic conversion whose folders always hold one new clip (so a tick starts a job).
    fn auto_in(dir: &std::path::Path) -> (Arc<Auto>, Arc<Idle>) {
        let idle = Arc::new(Idle::default());
        let scanner: Arc<crate::converter::auto_convert::Scanner> = Arc::new(|_c: &Value, _stop: &std::sync::atomic::AtomicBool, out: &mut dyn FnMut(Value) -> bool| {
            out(json!({ "relativePath": "RecentClips/1.mp4", "sourceBytes": 100, "mtimeMs": 1 }));
            Ok(())
        });
        let mut o = crate::converter::auto_convert::AutoOptions::new(idle.clone(), scanner, dir.to_path_buf());
        o.timer = false;
        o.hour_of = Arc::new(|_| 2);
        (Auto::new(o), idle)
    }

    fn car(root: &str, codec: &str) -> Value {
        json!({ "sourceRoot": root, "destinationRoot": null, "codec": codec, "profileId": "balanced", "networkMode": "direct", "outputMode": "replace",
          "includedGroups": ["RecentClips"], "replacementConfirmed": true, "concurrency": 2, "verifyMode": "quick" })
    }

    #[test]
    fn the_automatic_conversion_switch_turns_the_same_cars_off_and_on() {
        let d = crate::converter::testutil::tempdir().unwrap();
        let (auto, idle) = auto_in(d.path());
        let kept = Mutex::new(Value::Null);
        let keep = |v: Value| *kept.lock().unwrap() = v;
        let any = |_: &str| true;
        assert!(auto_on(&auto, &Value::Null, &any).unwrap_err().contains("set up automatic conversion once"));
        let mut b = car("/cars/b", "av1");
        b["lanes"] = json!([{ "device": "pci:0000:03:00.0", "concurrency": 3 }]);
        b["nodesOff"] = json!(["node:abcdefabcdef"]);
        auto.configure(&json!({ "enabled": true, "intervalMinutes": 180, "window": { "startHour": 1, "endHour": 5 }, "holdManual": true, "keepRunning": true, "openAtLogin": false, "configs": [car("/cars/a", "h265"), b] })).unwrap();
        let before = auto.get_state()["settings"].clone();
        assert_eq!(before["configs"][1]["nodesOff"], json!(["node:abcdefabcdef"]));

        auto_off(&auto, &keep).unwrap();
        let st = auto.get_state();
        assert_eq!((&st["settings"]["enabled"], &st["settings"]["configs"]), (&json!(false), &json!([])));
        assert_eq!(st["saved"].as_array().unwrap().len(), 2, "the Encoder page still has each car's settings");
        let started = *idle.started.lock().unwrap();
        auto.tick();
        assert_eq!(*idle.started.lock().unwrap(), started, "no job starts");
        // off again changes nothing of what comes back
        auto_off(&auto, &keep).unwrap();

        let k = kept.lock().unwrap().clone();
        auto_on(&auto, &k, &any).unwrap();
        assert_eq!(auto.get_state()["settings"], before, "both cars as they were, and the same schedule");
        auto_on(&auto, &k, &any).unwrap();
        assert_eq!(auto.get_state()["settings"], before, "on while on changes nothing");

        // a car removed meanwhile, or whose saved settings were, does not come back
        auto_off(&auto, &keep).unwrap();
        let k = kept.lock().unwrap().clone();
        auto_on(&auto, &k, &|root| root != "/cars/b").unwrap();
        let roots = || auto.get_state()["settings"]["configs"].as_array().unwrap().iter().map(|c| root_of(c).to_string()).collect::<Vec<_>>();
        assert_eq!(roots(), ["/cars/a"]);
    }

    #[test]
    fn a_choice_made_in_the_encoder_page_after_an_off_is_not_undone_by_the_next_on() {
        let d = crate::converter::testutil::tempdir().unwrap();
        let (auto, _) = auto_in(d.path());
        let kept = Mutex::new(Value::Null);
        let both = json!({ "enabled": true, "intervalMinutes": 60, "configs": [car("/cars/a", "h265"), car("/cars/b", "h265")] });
        auto.configure(&both).unwrap();
        auto_off(&auto, &|v| *kept.lock().unwrap() = v).unwrap();
        let k = kept.lock().unwrap().clone();
        assert!(!off_is_past(&auto, &k), "still off: the next ON needs it");
        // only A on in the Encoder page, then off there too
        auto.configure(&json!({ "enabled": true, "intervalMinutes": 60, "configs": [car("/cars/a", "h265")] })).unwrap();
        assert!(off_is_past(&auto, &k) && !off_is_past(&auto, &Value::Null));
        auto.configure(&json!({ "enabled": false, "intervalMinutes": 60, "removeSource": "/cars/a" })).unwrap();
        assert!(auto_on(&auto, &Value::Null, &|_| true).is_err(), "B was left off");
        assert_eq!(auto.get_state()["settings"]["enabled"], false);
    }

    #[test]
    fn on_without_an_off_to_go_back_to_never_guesses_between_cars() {
        let d = crate::converter::testutil::tempdir().unwrap();
        let (auto, _) = auto_in(d.path());
        auto.save_vehicle(&car("/cars/a", "h265")).unwrap();
        auto.save_vehicle(&car("/cars/b", "h265")).unwrap();
        assert!(auto_on(&auto, &Value::Null, &|_| true).is_err());
        assert_eq!(auto.get_state()["settings"]["enabled"], false);
        auto.forget_vehicle("/cars/b").unwrap();
        auto_on(&auto, &Value::Null, &|_| true).unwrap();
        assert_eq!(auto.get_state()["settings"]["configs"][0]["sourceRoot"], "/cars/a");
    }

    #[test]
    fn a_car_value_missing_for_now_keeps_its_entity() {
        use crate::can::now::{Latest, Stat};
        let stat = |id: &'static str, value: f64, unit: &str| Stat { id, label: id, value: json!(value), unit: unit.into(), text: String::new() };
        let latest = |stats: Vec<Stat>| Latest { key: "k".into(), at: 1_790_000_000_000.0, age_sec: 0.0, stale: false, stats };
        let shown = |entities: &[Entity]| {
            let snap = Snapshot { version: "Build 1".into(), devices: vec![Device { id: "vehicle_car".into(), name: "Car".into(), model: "Vehicle", entities: entities.to_vec() }], alerts: vec![] };
            crate::mqtt::ha::messages(&snap, &crate::mqtt::ha::Topics { prefix: "homeassistant", base: "sentry-manager", instance: "t1" }, &|_| true)
        };
        let first = car_entities(&latest(vec![stat("battery", 80.0, "%"), stat("tire1", 2.9, "bar"), stat("chargingPower", 11.0, "kW")]), Some((1.5, 2.5, None)));
        let ids = |e: &[Entity]| e.iter().map(|x| x.id.clone()).collect::<HashSet<String>>();
        let now = car_entities(&latest(vec![stat("battery", 79.0, "%")]), None);
        let read = ids(&now);
        let second = keep_shown(now, &first);
        let (a, b) = (shown(&first), shown(&second));
        let configs = |m: &BTreeMap<String, String>| m.iter().filter(|(k, _)| k.ends_with("/config")).map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>();
        assert_eq!(configs(&a), configs(&b), "the same entities, so none is removed");
        assert_eq!(b["sentry-manager/vehicle_car/car_battery/state"], "79");
        assert_eq!(b["sentry-manager/vehicle_car/car_tire1/state"], "2.90", "the last one heard");
        assert_eq!(b["sentry-manager/vehicle_car/car_chargingpower/state"], "None", "not still 11 kW");
        assert_eq!(b["sentry-manager/vehicle_car/location/attributes"], a["sentry-manager/vehicle_car/location/attributes"]);
        // after a restart: the same entities, the last value of those that were missing
        let stored = stored_entities(&second, &read);
        let back: Vec<Entity> = stored.as_array().unwrap().iter().filter_map(entity_from).collect();
        let c = shown(&back);
        assert_eq!(configs(&c), configs(&a));
        assert_eq!(c["sentry-manager/vehicle_car/car_tire1/state"], "2.90");
        assert_eq!(c["sentry-manager/vehicle_car/car_battery/state"], "None");
        assert_eq!(c["sentry-manager/vehicle_car/location/attributes"], a["sentry-manager/vehicle_car/location/attributes"]);
    }

    #[test]
    fn job_tallies_from_counts_or_items() {
        let counted = json!({ "itemCount": 10, "itemStateCounts": { "completed": 4, "skipped": 1, "failed": 2, "queued": 3 } });
        assert_eq!(tally(&counted), (7.0, 10.0, 2.0));
        let listed = json!({ "items": [{ "kind": "video", "state": "completed" }, { "kind": "video", "state": "queued" }, { "kind": "telemetry", "state": "completed" }] });
        assert_eq!(tally(&listed), (1.0, 2.0, 0.0));
    }
}
