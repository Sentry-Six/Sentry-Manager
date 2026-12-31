//! src/main/converter/autoConvert.js: automatic conversion. On a schedule,
//! each automatic source folder (one per vehicle) is checked for clips no
//! earlier automatic run has handled, and just those are converted with that
//! folder's saved settings, one job at a time (or one per vehicle on its own
//! devices, with lanes). An optional time window pauses an automatic job
//! outside the chosen hours and resumes it inside them. The files in
//! `<data>/converter-auto` are Node's (the same JSON).
//!
//! Promises become one state lock held briefly (service calls, scans and
//! file writes happen outside it) and one tick at a time.

use super::contracts::{lanes_total, lanes_with_count, node_key_of, normalize_lanes, SMALLEST_PROFILE_ID};
use super::error::{CError, CResult};
use super::service::{Fail, SResult};
use indexmap::IndexMap;
pub mod speed;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub const INTERVAL_MINUTES: [i64; 7] = [15, 30, 60, 180, 360, 720, 1440];
const SETTINGS_FILE: &str = "settings.json";
const STATE_FILE: &str = "state.json";
const SAVED_FILE: &str = "vehicles.json";
const MAX_FAILED_SWEEPS: i64 = 3;
/// Checks in a row that take the clips of unchanged folders from the index; the next one looks at
/// every file (every sixth does, as the footage scan's rescans)
const LIGHT_CHECKS: u32 = 5;
/// A clip changed this lately is always looked at: one still being copied grows without touching
/// its folder
const RECENT_MS: f64 = 2.0 * 3_600_000.0;
/// a clip's failure when its folder cannot be written (staging::READ_ONLY as the job keeps it)
const READ_ONLY_RESULT: &str = "source-read-only";
/// a clip's failure when its folder had no room for the replacement beside the original
const NO_ROOM_RESULT: &str = "insufficient-replacement-space";
/// The index's marker for clips given up that may convert after all. 2: a folder without room no
/// longer counts as a failure (1: nor does one that cannot be written)
const REFUSALS: i64 = 2;
/// Raised whenever encoding or verification changes in a way that could let
/// given-up clips convert now (see autoConvert.js).
pub const CONVERTER_REVISION: i64 = 13;
const INDEX_VERSION: i64 = 2;
const TERMINAL: [&str; 3] = ["completed", "failed", "cancelled"];
const MAX_SOURCES: usize = 64;
/// An automatic job paused this long, neither by the owner nor for the hours, is told
const LONG_PAUSE_MS: i64 = 24 * 3_600_000;
/// ... once its reason has lasted this long here: after a start, shares and nodes are still connecting
const PAUSE_GRACE_MS: i64 = 10 * 60_000;

/// A job that is not there any more, or whose file is damaged: reading it again will not help,
/// as it may after any other error.
fn gone(e: &Fail) -> bool {
    ["JOB_NOT_FOUND", "CORRUPT_MANIFEST", "INVALID_JOB_ID"].iter().any(|c| e.is(c))
}

fn terminal(state: &Value) -> bool {
    state.as_str().is_some_and(|s| TERMINAL.contains(&s))
}

fn default_settings() -> Value {
    json!({ "enabled": false, "intervalMinutes": 60, "window": null, "holdManual": false, "keepRunning": false, "openAtLogin": false, "configs": [] })
}

fn is_hour(v: &Value) -> bool {
    v.as_i64().is_some_and(|h| (0..=23).contains(&h)) && v.as_f64().is_some_and(|f| f.fract() == 0.0)
}

fn is_node_device(id: &str) -> bool {
    id.starts_with("node:")
}

/// withValidLanes(config)
pub fn with_valid_lanes(config: &Value) -> Value {
    let Some(m) = config.as_object() else { return config.clone() };
    if !m.contains_key("lanes") {
        return config.clone();
    }
    let lanes = normalize_lanes(&m["lanes"]).ok().flatten();
    let mut r = m.clone();
    if let Some(off) = r.get("nodesOff").cloned() {
        let mut keys: Vec<String> = vec![];
        if let Some(a) = off.as_array() {
            for id in a.iter().filter_map(Value::as_str).filter(|s| is_node_device(s)) {
                if let Some(k) = node_key_of(id) {
                    if !keys.iter().any(|x| x == k) {
                        keys.push(k.to_string());
                    }
                }
            }
        }
        keys.truncate(32);
        if keys.is_empty() {
            r.shift_remove("nodesOff");
        } else {
            r.insert("nodesOff".into(), json!(keys));
        }
    }
    match lanes {
        Some(l) => {
            r.insert("concurrency".into(), json!(lanes_total(&l)));
            r.insert("lanes".into(), l);
        }
        None => {
            r.shift_remove("lanes");
        }
    }
    Value::Object(r)
}

/// A sent config without `keepRecent` inherits the stored one for the same folder; `null` removes it
/// (Original's page doesn't know the keep window, the guided page turns it off with null).
fn inherit_keep_recent(sent: &mut serde_json::Map<String, Value>, stored: Option<&Value>) {
    match sent.get("keepRecent") {
        Some(Value::Null) => {
            sent.shift_remove("keepRecent");
        }
        Some(_) => {}
        None => {
            if let Some(k) = stored.and_then(|c| c.get("keepRecent")) {
                sent.insert("keepRecent".into(), k.clone());
            }
        }
    }
}

fn is_config(c: &Value) -> bool {
    c.as_object().is_some_and(|m| m.get("sourceRoot").is_some_and(Value::is_string))
}

/// normalizeConfigs(value): one per source folder, the last one given wins
pub fn normalize_configs(value: &Value) -> Vec<Value> {
    let list: Vec<Value> = match value.get("configs") {
        Some(Value::Array(a)) => a.clone(),
        _ if value.get("enabled") == Some(&json!(true)) && value.get("config").is_some_and(is_config) => vec![value["config"].clone()],
        _ => vec![],
    };
    let mut by: IndexMap<String, Value> = IndexMap::new();
    for c in list {
        if !is_config(&c) {
            continue;
        }
        let mut copy = c.as_object().unwrap().clone();
        copy.shift_remove("deviceSettingsSource");
        if copy.contains_key("verifyByGroup") {
            copy.insert("verifyMode".into(), json!(super::contracts::DEFAULT_VERIFY_MODE));
        }
        if copy.get("keepOffTarget") != Some(&json!(true)) {
            copy.shift_remove("keepOffTarget");
        }
        if copy.get("keepLarger") != Some(&json!(true)) {
            copy.shift_remove("keepLarger");
        }
        let root = c["sourceRoot"].as_str().unwrap().to_string();
        // (a Map keeps the first position of a key set again)
        by.insert(root, with_valid_lanes(&Value::Object(copy)));
    }
    by.into_values().take(MAX_SOURCES).collect()
}

/// normalizeSettings(value)
pub fn normalize_settings(value: &Value) -> Result<Value, String> {
    if !value.is_object() {
        return Err("INVALID_AUTO_SETTINGS".into());
    }
    let configs = normalize_configs(value);
    let schedule = match value.get("schedule") {
        None | Some(Value::Null) => Value::Null,
        Some(v) => super::schedule::normalize(v)?,
    };
    // (while a calendar schedule is set, Original's dropdown reads "every 24 hours")
    let interval = if schedule.is_null() { interval_of(value) } else { 1440 };
    let mut s = json!({
        "enabled": !configs.is_empty(), "intervalMinutes": interval, "window": normalize_window(value)?,
        "holdManual": value.get("holdManual") == Some(&json!(true)), "keepRunning": value.get("keepRunning") == Some(&json!(true)),
        "openAtLogin": value.get("openAtLogin") == Some(&json!(true)), "configs": configs
    });
    // `catchUp` means the same with a calendar schedule and with an interval: on, a vehicle's
    // catch-up run (see `more_eligible`) ignores the window, and the schedule, until nothing
    // eligible is left; off, its work follows both from the start. So a saved value carries
    // over when an Original save clears the calendar. A calendar always stores it (a missing
    // one reads as on). In interval mode only a value sent is stored: Node's settings have
    // neither key, and a setup saved without one keeps Node's behaviour (no catch-up runs).
    let catch_up = value.get("catchUp") != Some(&json!(false));
    if !schedule.is_null() {
        s["schedule"] = schedule;
        s["catchUp"] = json!(catch_up);
    } else if value.get("catchUp").is_some_and(Value::is_boolean) {
        s["catchUp"] = json!(catch_up);
    }
    Ok(s)
}

fn interval_of(value: &Value) -> i64 {
    value.get("intervalMinutes").and_then(Value::as_f64).filter(|f| INTERVAL_MINUTES.iter().any(|i| *i as f64 == *f)).map(|f| f as i64).unwrap_or(60)
}

fn normalize_window(value: &Value) -> Result<Value, String> {
    let w = value.get("window").unwrap_or(&Value::Null);
    if w.get("follow") == Some(&json!("off-peak")) {
        return Ok(json!({ "follow": "off-peak" }));
    }
    if w.is_null() {
        return Ok(Value::Null);
    }
    let (a, b) = (w.get("startHour").unwrap_or(&Value::Null), w.get("endHour").unwrap_or(&Value::Null));
    if !is_hour(a) || !is_hour(b) || a.as_i64() == b.as_i64() {
        return Err("INVALID_AUTO_WINDOW".into());
    }
    Ok(json!({ "startHour": a.as_i64(), "endHour": b.as_i64() }))
}

/// The calendar schedule of normalized settings, or None (interval mode).
fn calendar_of(settings: &Value) -> Option<Value> {
    settings.get("schedule").filter(|s| !s.is_null()).cloned()
}

/// Normalized settings with the catch-up switch on (see `normalize_settings`).
fn catch_up_on(settings: &Value) -> bool {
    settings.get("catchUp") == Some(&json!(true))
}

/// A vehicle's saved config `old` (None: a vehicle new to automatic shrinking) becoming `new`
/// makes footage eligible that wasn't: a shorter keep window (none keeps nothing), a group
/// switched on, or another space level. Each of these starts a catch-up run.
fn more_eligible(old: Option<&Value>, new: &Value) -> bool {
    let Some(old) = old else { return true };
    let days = |c: &Value| c.get("keepRecent").filter(|k| super::keep_recent::valid(k)).and_then(|k| k["days"].as_i64()).unwrap_or(0);
    let groups = |c: &Value| -> Vec<&'static str> {
        match c.get("includedGroups") {
            Some(Value::Array(a)) => a.iter().filter_map(|g| g.as_str().and_then(|g| if g == super::scanner::OTHER { Some(super::scanner::OTHER) } else { super::scanner::canonical_group(g) })).collect(),
            _ => super::scanner::GROUPS.iter().copied().chain([super::scanner::OTHER]).collect(),
        }
    };
    let had = groups(old);
    days(new) < days(old) || groups(new).iter().any(|g| !had.contains(g)) || old.get("profileId") != new.get("profileId")
}

/// inWindow(window, hour): inside [start, end), wrapping past midnight
pub fn in_window(window: &Value, hour: i64) -> bool {
    if window.is_null() {
        return true;
    }
    let (s, e) = (window["startHour"].as_i64().unwrap_or(0), window["endHour"].as_i64().unwrap_or(0));
    if s < e {
        hour >= s && hour < e
    } else {
        hour >= s || hour < e
    }
}

/// setupKey(config)
pub fn setup_key(config: &Value) -> String {
    let pick = |k: &str| config.get(k).cloned().unwrap_or(Value::Null);
    let text = Value::Array(vec![pick("sourceRoot"), pick("destinationRoot"), pick("codec"), pick("outputMode")]).to_string();
    super::tesla_sei::hex(&Sha256::digest(text.as_bytes()))[..24].to_string()
}

/// A rename in this folder made durable; a filesystem that cannot sync a folder is skipped.
fn sync_folder(dir: &Path) -> std::io::Result<()> {
    match std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        Err(e) if !["EINVAL", "EOPNOTSUPP", "ENOTSUP", "ENOSYS", "EISDIR"].contains(&super::owned::errno_code(&e)) => Err(e),
        _ => Ok(()),
    }
}

fn read_json_file(directory: &Path, name: &str) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(directory.join(name)).ok()?).ok()
}

/// Startup Health can run while a large job is still being recovered and the
/// live converter is unavailable. Use the same saved vehicle selections.
pub(crate) fn stored_folder_configs(directory: &Path) -> Vec<Value> {
    let mut configs = read_json_file(directory, SETTINGS_FILE).map(|s| normalize_configs(&s)).unwrap_or_default();
    if let Some(saved) = read_json_file(directory, SAVED_FILE) {
        configs.extend(normalize_configs(&json!({"configs":saved})));
    }
    configs
}

/// planLanes({ cars, wanting, localHolder, devices, priorities }): which
/// devices each vehicle's automatic job gets, as lanes
pub fn plan_lanes(cars: &[Value], wanting: &[String], local_holder: Option<&str>, devices: &[Value], priorities: &Value) -> IndexMap<String, Vec<Value>> {
    let by_root: IndexMap<String, &Value> = cars.iter().filter(|c| c["lanes"].is_array()).map(|c| (c["sourceRoot"].as_str().unwrap_or("").to_string(), c)).collect();
    let mut plan: IndexMap<String, Vec<Value>> = by_root.keys().filter(|r| wanting.contains(r)).map(|r| (r.clone(), vec![])).collect();
    let present: std::collections::HashSet<String> = devices.iter().filter(|d| d.is_object() && d["online"] != false).filter_map(|d| d["id"].as_str().map(str::to_string)).collect();
    let lanes_of = |root: &str| by_root.get(root).and_then(|c| c["lanes"].as_array().cloned()).unwrap_or_default();
    if let Some(h) = local_holder.filter(|h| plan.contains_key(*h)) {
        for lane in lanes_of(h) {
            let d = lane["device"].as_str().unwrap_or("");
            if !is_node_device(d) && present.contains(d) {
                plan.get_mut(h).unwrap().push(json!({ "device": d, "concurrency": lane["concurrency"] }));
            }
        }
    }
    let mut nodes: IndexMap<String, Vec<&Value>> = IndexMap::new();
    for d in devices {
        let Some(id) = d.get("id").and_then(Value::as_str) else { continue };
        if !is_node_device(id) || !present.contains(id) {
            continue;
        }
        nodes.entry(node_key_of(id).unwrap_or(id).to_string()).or_default().push(d);
    }
    let lanes_on = |root: &str, key: &str, group: &[&Value]| -> Vec<Value> {
        let mut out: Vec<Value> = vec![];
        for lane in lanes_of(root) {
            let ld = lane["device"].as_str().unwrap_or("");
            if node_key_of(ld) != Some(key) {
                continue;
            }
            let mut id = ld.to_string();
            if !group.iter().any(|d| d["id"] == id.as_str()) {
                if id != key {
                    continue;
                }
                match group.iter().find(|d| d["isDefault"] == true).and_then(|d| d["id"].as_str()) {
                    Some(x) => id = x.to_string(),
                    None => continue,
                }
            }
            if !out.iter().any(|e| e["device"] == id.as_str()) {
                out.push(json!({ "device": id, "concurrency": lane["concurrency"] }));
            }
        }
        out
    };
    for (key, group) in &nodes {
        let allows = |root: &str| !by_root.get(root).and_then(|c| c["nodesOff"].as_array()).is_some_and(|a| a.iter().any(|x| x == key.as_str()));
        let listed = priorities.get(key).and_then(Value::as_array).and_then(|a| a.iter().filter_map(Value::as_str).find(|r| plan.contains_key(*r) && allows(r)).map(str::to_string));
        let helps = listed
            .or_else(|| local_holder.filter(|h| plan.contains_key(*h) && allows(h) && !lanes_on(h, key, group).is_empty()).map(str::to_string))
            .or_else(|| plan.keys().find(|r| !lanes_on(r, key, group).is_empty() && allows(r)).cloned());
        let Some(helps) = helps else { continue };
        let mut lanes = lanes_on(&helps, key, group);
        if lanes.is_empty() {
            let d = group.iter().find(|d| d["isDefault"] == true).copied().unwrap_or(group[0]);
            let slots = d["slots"].as_i64().filter(|s| *s > 0).map(|s| s.min(8)).unwrap_or(1);
            lanes = vec![json!({ "device": d["id"], "concurrency": slots })];
        }
        plan.get_mut(&helps).unwrap().extend(lanes);
    }
    plan
}

/// What automatic conversion asks the job service.
/// A job working, about to, or waiting for its network to come back (it goes on by itself
/// then): what pausing stops. A job the person paused and finished jobs are left alone.
const RUNNING_STATES: [&str; 9] = ["discovering", "waiting", "staging", "encoding", "writing-telemetry", "verifying", "copying", "replacing", "paused_network"];

pub trait AutoService: Send + Sync {
    fn start(&self, config: &Value) -> SResult<String>;
    fn get(&self, id: &str) -> SResult<Value>;
    /// get(id) without its clips, where the service can do that without reading them (its
    /// "items" may be missing): each tick asks this of every running job
    fn head(&self, id: &str) -> SResult<Value> {
        self.get(id)
    }
    fn list(&self) -> SResult<Vec<Value>>;
    fn list_summaries(&self) -> SResult<Vec<Value>> {
        self.list()
    }
    fn live_jobs(&self) -> Option<Vec<Value>> {
        None
    }
    /// pause, resume and set_lanes answer the job; its clips may be missing, as in head
    fn pause(&self, id: &str) -> SResult<Value>;
    fn resume(&self, id: &str) -> SResult<Value>;
    fn resume_folder_wait(&self, id: &str) -> SResult<Value> { self.resume(id) }
    fn set_lanes(&self, id: &str, lanes: &Value) -> SResult<Value>;
}

/// A job's snapshot without its clips
fn head_of(snap: super::service::Snap) -> Value {
    Value::Object(snap.head().clone())
}

impl AutoService for super::service::Service {
    fn start(&self, c: &Value) -> SResult<String> {
        super::service::Service::start(self, c)
    }
    fn get(&self, id: &str) -> SResult<Value> {
        super::service::Service::get(self, id)
    }
    fn head(&self, id: &str) -> SResult<Value> {
        self.get_snap(id).map(head_of)
    }
    fn list(&self) -> SResult<Vec<Value>> {
        super::service::Service::list(self)
    }
    fn list_summaries(&self) -> SResult<Vec<Value>> {
        super::service::Service::list_summaries(self)
    }
    fn live_jobs(&self) -> Option<Vec<Value>> {
        Some(super::service::Service::live_jobs(self))
    }
    fn pause(&self, id: &str) -> SResult<Value> {
        self.pause_snap(id).map(head_of)
    }
    fn resume(&self, id: &str) -> SResult<Value> {
        self.resume_snap(id).map(head_of)
    }
    fn resume_folder_wait(&self, id: &str) -> SResult<Value> {
        super::service::Service::resume_folder_wait(self, id)
    }
    fn set_lanes(&self, id: &str, l: &Value) -> SResult<Value> {
        self.set_lanes_snap(id, l).map(head_of)
    }
}

/// scanner(config, { signal }): each discovered clip to `out` (false stops); an error code
pub type Scanner = dyn Fn(&Value, &AtomicBool, &mut dyn FnMut(Value) -> bool) -> Result<(), String> + Send + Sync;

/// The real scanner (scanner.rs) as automatic conversion uses it.
pub fn real_scanner() -> Arc<Scanner> {
    Arc::new(|config: &Value, cancel: &AtomicBool, out: &mut dyn FnMut(Value) -> bool| {
        super::scanner::scan(config, Some(cancel), None, &mut |d| out(d.value)).map_err(scan_code)
    })
}

fn scan_code(e: super::error::CError) -> String {
    if e.code.is_empty() {
        "AUTO_CHECK_FAILED".to_string()
    } else {
        e.code
    }
}

pub struct AutoOptions {
    pub service: Arc<dyn AutoService>,
    pub scanner: Arc<Scanner>,
    /// the checks scan the folders themselves (`scanner` only for a cancelled job's clips), and
    /// take the clips of unchanged folders from the index (scanner::Light)
    pub light_checks: bool,
    pub directory: PathBuf,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub hour_of: Arc<dyn Fn(i64) -> i64 + Send + Sync>,
    pub is_busy: Arc<dyn Fn() -> bool + Send + Sync>,
    /// what is_busy is about, for status.blocked: { why: 'benchmark' } or { why: 'busy', sourceRoot, state }
    pub busy_with: Option<Arc<dyn Fn() -> Value + Send + Sync>>,
    /// a benchmark runs (this server's or a helper server's): no job is resumed meanwhile
    pub benchmarking: Arc<dyn Fn() -> bool + Send + Sync>,
    pub tick_ms: u64,
    /// false: no ticks of its own (tests call tick; configure ticks before it answers)
    pub timer: bool,
    pub on_change: Option<Arc<dyn Fn(&Value) + Send + Sync>>,
    /// true while the cheapest electricity rate is in force, None without a plan
    pub is_cheap_now: Option<Arc<dyn Fn(i64) -> Option<bool> + Send + Sync>>,
    pub hold_discovered: Option<Arc<dyn Fn(&Value, &Value) -> bool + Send + Sync>>,
    /// the devices automatic jobs are given; Err: could not be listed
    pub devices: Option<Arc<dyn Fn() -> Result<Vec<Value>, String> + Send + Sync>>,
    /// which vehicles each helper server takes first ({ 'node:<id>': [sourceRoot] })
    pub node_priorities: Option<Arc<dyn Fn() -> Value + Send + Sync>>,
    pub folder_check: Option<Arc<dyn Fn(&Value)->super::folder_access::Report + Send + Sync>>,
    /// whether a source folder is read-only for this server: its originals cannot be replaced
    pub read_only: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    /// asked at each tick: the folders that moved since, each handed on as (old, new) and
    /// answered whether it is dealt with (false: handed on again later)
    pub moved_folders: Option<MovedFolders>,
    /// whether a clip is H.265 or AV1 already (None: not known now)
    pub already_converted: Arc<dyn Fn(&Value) -> Option<bool> + Send + Sync>,
    /// after each tick: the automatic jobs at rest in a pause ([`PausedJobs`])
    pub on_paused: Option<PausedJobs>,
    /// what the log says of the jobs at rest (the job service's own, runtime.rs)
    pub rests: Arc<super::rest_log::RestLog>,
}

/// Given { jobId, sourceRoot, since, due, why, code } per paused automatic job. due: paused for a
/// day, and neither by the owner nor for the hours.
pub type PausedJobs = Arc<dyn Fn(&[Value]) + Send + Sync>;

pub type MovedFolders = Arc<dyn Fn(&dyn Fn(&str, &str) -> bool) + Send + Sync>;

/// Whether a clip is H.265 or AV1 by its header; None: its share does not answer now.
fn already_converted(d: &Value) -> Option<bool> {
    let o = super::mp4_header::ReadOptions { size: d["sourceBytes"].as_u64(), ..Default::default() };
    match super::mp4_header::read_mp4_video_codec(Path::new(d["sourcePath"].as_str()?), &o) {
        Ok(c) => Some(matches!(c, Some("h265" | "av1"))),
        Err(e) if super::service::tools::is_retryable(super::owned::code_of(&e)) => None,
        Err(_) => Some(false),
    }
}

impl AutoOptions {
    pub fn new(service: Arc<dyn AutoService>, scanner: Arc<Scanner>, directory: PathBuf) -> AutoOptions {
        AutoOptions {
            service,
            scanner,
            light_checks: false,
            directory,
            now: Arc::new(|| super::jobstore::now_ms() as i64),
            hour_of: Arc::new(|ms| {
                use chrono::{Local, TimeZone, Timelike};
                Local.timestamp_millis_opt(ms).single().map(|t| t.hour() as i64).unwrap_or(0)
            }),
            is_busy: Arc::new(|| false),
            busy_with: None,
            benchmarking: Arc::new(|| false),
            tick_ms: 30_000,
            timer: true,
            on_change: None,
            is_cheap_now: None,
            hold_discovered: None,
            devices: None,
            node_priorities: None,
            folder_check: None,
            read_only: None,
            moved_folders: None,
            already_converted: Arc::new(already_converted),
            on_paused: None,
            rests: Default::default(),
        }
    }
}

#[derive(Default, Clone)]
struct Index {
    files: IndexMap<String, Value>,
    gave_up: IndexMap<String, Value>,
    failures: IndexMap<String, Value>,
    /// clips of a conversion the owner cancelled: left as they are until they start it again
    stopped: IndexMap<String, Value>,
    /// a separate folder's list from before H.265 and AV1 clips were copied there too: the ones
    /// it lists as done and the folder misses are still to be looked for
    copies_due: bool,
    /// A job can finish the readable clips without finishing its catch-up check.
    /// Only for the running job, never written to the index.
    partial_check: bool,
    dirty: bool,
}

/// What the last whole check of a setup saw, for the next one. In memory only: the first check
/// after a start looks at every file.
struct Checked {
    /// each folder's modified time, by its path below the source folder
    times: std::collections::HashMap<String, f64>,
    /// the clips the index did not settle: looked at again, so one to be tried again is
    again: std::collections::HashSet<String>,
    /// light checks since every file was looked at
    light: u32,
}

struct Inner {
    settings: Value,
    saved: Vec<Value>,
    status: Value,
    indexes: std::collections::HashMap<String, Index>,
    /// jobs the owner resumed outside the hours: left running until the hours start again
    let_run: Vec<String>,
    /// jobs the owner paused (the pause may still wait for the clips in hand): only they resume
    /// them, also after a restart

    /// the vehicles whose automatic job the owner cancelled, until the clips there then are
    /// put aside (Index::stopped)
    owner_cancelled: Vec<String>,
    /// paused jobs found when the state file could not be used: whether the owner paused them is
    /// not known, so only they resume them (kept over restarts until the job runs)
    unsure: Vec<String>,
    /// the state file could not be used and the jobs could not be listed: nothing is known of any pause
    all_unsure: bool,
    /// the jobs could be listed at the start
    listed: bool,
    /// jobs whose last resume failed: its code
    resume_errors: std::collections::HashMap<String, String>,
    /// jobs paused for devices of which one is there, but given to another vehicle
    devices_taken: Vec<String>,
    /// the automatic jobs as the last tick saw them, without their clips
    seen: std::collections::HashMap<String, Value>,
    /// since when this run knows a job to be paused for a reason the owner is told of
    stuck_since: std::collections::HashMap<String, i64>,
    timer: Option<Arc<AtomicBool>>,
    /// A calendar schedule's check times as saved in state.json: [lastCheckAt, nextCheckAt].
    /// While a round is under way the saved nextCheckAt is a time already passed, so a
    /// restart before every vehicle has its job checks again at once.
    calendar: [Value; 2],
    /// A calendar round (or a job's next part) is still under way: some vehicle waits for
    /// its job, or a job is still running and may have a next part
    round_open: bool,
    /// When the scheduled or asked-for check now under way began
    round_at: Option<i64>,
    /// Catch-up failures: [next retry at, the wait after the last failure].
    catch_up_retry: std::collections::HashMap<String, [i64; 2]>,
    /// Jobs the person paused (from a page): no automatic resume runs them on, and no
    /// automatic hold takes them, until the person resumes them or they end.

    /// Bumped on every change of owner_paused (the ended-job cleanup acts only on a list that
    /// did not change while it read the jobs)
    owner_epoch: u64,
    owner_paused: Vec<String>,
    /// Each record's mark (the epoch it was made at): a retry, resume or ended job read before
    /// a newer Pause does not take that newer record away
    owner_marks: std::collections::HashMap<String, u64>,
    /// Whether this tick found the time window open (read once per tick)
    window_open: bool,
}

pub struct Auto {
    o: AutoOptions,
    st: Mutex<Inner>,
    ticking: Mutex<()>,
    /// Held only around one check of the person's pauses and the one pause or resume it
    /// decides (never across a scan, a speed test or a tick): a page's Pause and an automatic
    /// resume or hold never interleave, and a Pause never waits on a long tick.
    job_control: Mutex<()>,
    /// by setup key
    checked: Mutex<std::collections::HashMap<String, Checked>>,
    sweep_abort: Mutex<Option<Arc<AtomicBool>>>,
    speed_backend: Mutex<Option<Arc<dyn speed::Backend>>>,
    speed_write: Mutex<Option<String>>,
    folder_synced: AtomicBool,
    settings_edit: Mutex<()>,
    /// what kept allocate() from starting a job, for this tick's status.blocked
    in_the_way: Mutex<Option<Value>>,
    /// checkNow()'s checks begun so far
    checks: std::sync::atomic::AtomicU64,
    /// one saved file is written at a time (two would share its temporary file)
    writing: Mutex<()>,
    /// taken before save_state's snapshot, so an older one never replaces a newer
    state_write: Mutex<()>,
    /// the state file could not be written: tried again at the next tick
    unsaved: AtomicBool,
    /// set when one of its jobs ended: the timer ticks at once instead of at its next interval
    wake: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

fn num_eq(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn code_of(e: &super::service::Fail) -> String {
    e.code.clone().unwrap_or_else(|| "AUTO_CHECK_FAILED".into())
}

impl Auto {
    pub fn new(o: AutoOptions) -> Arc<Auto> {
        let status = json!({
            "lastCheckAt": null, "nextCheckAt": null, "lastNewFiles": null, "lastJobId": null,
            "activeJobId": null, "pausedForWindow": false, "checking": false, "error": null,
            "activeSource": null, "round": [], "sources": {}, "pending": {}, "active": {},
            "heldManual": [], "handledManual": []
        });
        Arc::new(Auto { o, st: Mutex::new(Inner { settings: default_settings(), saved: vec![], status, indexes: Default::default(), timer: None, calendar: [Value::Null, Value::Null], round_open: false, round_at: None, catch_up_retry: Default::default(), let_run: vec![], owner_paused: vec![], owner_cancelled: vec![], unsure: vec![], all_unsure: false, listed: false, resume_errors: Default::default(), devices_taken: vec![], seen: Default::default(), stuck_since: Default::default(),  owner_epoch: 0, owner_marks: Default::default(), window_open: true }), ticking: Mutex::new(()), job_control: Mutex::new(()), checked: Default::default(), sweep_abort: Mutex::new(None), speed_backend: Mutex::new(None), speed_write: Mutex::new(None), folder_synced: AtomicBool::new(false), state_write: Mutex::new(()), settings_edit: Mutex::new(()), in_the_way: Mutex::new(None), checks: Default::default(), writing: Mutex::new(()), unsaved: AtomicBool::new(false), wake: Arc::new((Mutex::new(false), std::sync::Condvar::new())) })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Synced before it replaces the old copy, so a power cut leaves the old file or the new one,
    /// never an empty one (an unreadable state.json keeps the converter from starting); the folder
    /// is synced after, as for the job manifests. Once the file is in place, a folder that cannot
    /// be synced is logged rather than failing a save that has already happened.
    fn write_json(&self, name: &str, value: &Value) -> std::io::Result<()> {
        use std::io::Write;
        let _writing = self.writing.lock().unwrap_or_else(|p| p.into_inner());
        let dir = &self.o.directory;
        let (target, body) = (dir.join(name), value.to_string());
        if std::fs::read(&target).is_ok_and(|had| had == body.as_bytes()) {
            return Ok(());
        }
        std::fs::create_dir_all(dir)?;
        // (the folder's own entry, once per start and again after a failure: a folder made now must survive too)
        if !self.folder_synced.load(Ordering::SeqCst) {
            if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
                sync_folder(parent)?;
            }
            self.folder_synced.store(true, Ordering::SeqCst);
        }
        let tmp = dir.join(format!("{name}.tmp"));
        let written = (|| {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, dir.join(name))
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return written;
        }
        if let Err(e) = sync_folder(dir) {
            super::service::log_line(format!("[CONVERTER] Automatic conversion could not sync the folder {dir:?}: {}", super::owned::errno_code(&e)));
        }
        Ok(())
    }

    /// A saved file, None without one. One that is no JSON (cut off by a power cut before saves
    /// were synced) is put aside as `<name>.damaged` and said in the log: it never stops the start.
    fn read_json(&self, name: &str) -> Option<Value> {
        self.read_saved(name).ok().flatten()
    }

    /// read_json, telling no file (None) from one that cannot be read or is damaged (Err).
    fn read_saved(&self, name: &str) -> Result<Option<Value>, ()> {
        let file = self.o.directory.join(name);
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(()),
        };
        match serde_json::from_slice(&bytes) {
            Ok(v) => Ok(Some(v)),
            Err(_) => {
                let aside = self.o.directory.join(format!("{name}.damaged"));
                let kept = std::fs::rename(&file, &aside).is_ok();
                super::say::warn(format!("[CONVERTER] Automatic conversion: {name} is damaged ({} bytes) and was not used{}", bytes.len(), if kept { format!("; kept as {name}.damaged") } else { String::new() }));
                Err(())
            }
        }
    }

    fn load_index(&self, config: &Value) {
        let key = setup_key(config);
        if self.lock().indexes.contains_key(&key) {
            return;
        }
        let mut stored = self.read_json(&format!("index-{key}.json"));
        let fresh = stored.as_ref().is_some_and(|s| s.get("v").and_then(Value::as_f64) != Some(INDEX_VERSION as f64));
        if fresh {
            stored = None;
        }
        // (a list from before write refusals and full folders were told apart: the clips given up
        // after failures may only have met one of those, so they are tried again)
        let old = stored.as_ref().is_some_and(|s| s["refusals"].as_i64().unwrap_or(0) < REFUSALS);
        let copies_due = config["outputMode"] == "separate" && stored.as_ref().is_some_and(|s| s.get("copies").is_none());
        let mut ix = Index { dirty: fresh || old, copies_due, ..Default::default() };
        if let Some(s) = &stored {
            for (k, e) in s.get("files").and_then(Value::as_object).into_iter().flatten() {
                if e.as_array().is_some_and(|a| a.len() == 2) {
                    ix.files.insert(k.clone(), e.clone());
                }
            }
            for (k, e) in s.get("gaveUp").and_then(Value::as_object).into_iter().flatten() {
                if e.as_array().is_some_and(|a| (a.len() == 3 && !old) || a.len() == 4) {
                    ix.gave_up.insert(k.clone(), e.clone());
                }
            }
            for (k, e) in s.get("stopped").and_then(Value::as_object).into_iter().flatten() {
                if e.as_array().is_some_and(|a| a.len() == 2) {
                    ix.stopped.insert(k.clone(), e.clone());
                }
            }
            for (k, c) in s.get("failures").and_then(Value::as_object).into_iter().flatten() {
                if super::jobstore::normalize::safe_int_of(c).is_some() {
                    ix.failures.insert(k.clone(), c.clone());
                }
            }
        }
        self.lock().indexes.entry(key).or_insert(ix);
    }

    fn save_index(&self, key: &str) {
        let body = {
            let mut s = self.lock();
            let Some(ix) = s.indexes.get_mut(key).filter(|i| i.dirty) else { return };
            ix.dirty = false;
            let mut body = json!({ "v": INDEX_VERSION, "refusals": REFUSALS, "files": Value::Object(ix.files.clone().into_iter().collect()), "gaveUp": Value::Object(ix.gave_up.clone().into_iter().collect()), "failures": Value::Object(ix.failures.clone().into_iter().collect()) });
            if !ix.copies_due {
                body["copies"] = json!(1);
            }
            if !ix.stopped.is_empty() {
                body["stopped"] = Value::Object(ix.stopped.clone().into_iter().collect());
            }
            body
        };
        if self.write_json(&format!("index-{key}.json"), &body).is_err() {
            if let Some(ix) = self.lock().indexes.get_mut(key) {
                ix.dirty = true;
            }
        }
    }

    fn remember(ix: &mut Index, rel: &str, size: Value, mtime: Value) {
        ix.files.insert(rel.into(), json!([size, mtime]));
        ix.gave_up.shift_remove(rel);
        ix.failures.shift_remove(rel);
        ix.stopped.shift_remove(rel);
        ix.dirty = true;
    }

    fn give_up(ix: &mut Index, rel: &str, size: Value, mtime: Value, why: Option<&str>) {
        let e = match why {
            Some(w) => json!([size, mtime, CONVERTER_REVISION, w]),
            None => json!([size, mtime, CONVERTER_REVISION]),
        };
        ix.gave_up.insert(rel.into(), e);
        ix.files.shift_remove(rel);
        ix.failures.shift_remove(rel);
        ix.stopped.shift_remove(rel);
        ix.dirty = true;
    }

    fn known_in(ix: &Index, d: &Value, config: Option<&Value>) -> bool {
        let rel = d["relativePath"].as_str().unwrap_or("");
        if ix.stopped.get(rel).is_some_and(|e| num_eq(&e[0], &d["sourceBytes"]) && num_eq(&e[1], &d["mtimeMs"])) {
            return true;
        }
        if let Some(e) = ix.files.get(rel) {
            return num_eq(&e[0], &d["sourceBytes"]) && num_eq(&e[1], &d["mtimeMs"]);
        }
        let Some(g) = ix.gave_up.get(rel) else { return false };
        if g.get(3) == Some(&json!("no-savings")) && config.is_some_and(|c| c.get("keepLarger") == Some(&json!(true))) {
            return false;
        }
        num_eq(&g[0], &d["sourceBytes"]) && num_eq(&g[1], &d["mtimeMs"]) && g[2].as_f64() == Some(CONVERTER_REVISION as f64)
    }

    /// A removed automatic setup can still be saved for the vehicle and
    /// its job retried. A Quick choice for copies never authorizes replacing
    /// originals. A different output mode gets the same Full fallback as a missing setup.
    pub(super) fn saved_verification(&self, job: &Value, group: Option<&Value>) -> &'static str {
        let s = self.lock();
        s.settings["configs"].as_array().into_iter().flatten().chain(&s.saved)
            .find(|c| c["sourceRoot"] == job["sourceRoot"])
            .filter(|c| c["outputMode"] == job["outputMode"])
            .map_or(super::contracts::DEFAULT_VERIFY_MODE, |c| super::contracts::effective_verify_mode(c, group))
    }

    /// isKnown(config, discovered): used by the job service while an automatic job discovers files
    pub fn is_known(&self, config: &Value, d: &Value) -> bool {
        if config.get("autoConvert") != Some(&json!(true)) {
            return false;
        }
        let s = self.lock();
        // A catch-up job can outlive several setup edits. Its unstarted clips
        // must respect the vehicle's current keep window and included groups.
        let current = Self::config_for(&s, config["sourceRoot"].as_str().unwrap_or(""));
        let eligibility = current.as_ref().unwrap_or(config);
        if super::keep_recent::is_young(eligibility, d, (self.o.now)())
            || eligibility["includedGroups"].as_array().is_some_and(|groups| {
                // (discovery sets group null for a clip in no Tesla clip folder: Other)
                let group = match d.get("group") {
                    Some(Value::Null) => Some(super::scanner::OTHER),
                    g => g.and_then(Value::as_str),
                };
                group.is_some_and(|group| !groups.iter().any(|g| g == group))
            }) {
            return true;
        }
        drop(s);
        self.known(&setup_key(config), d, config)
    }

    /// Whether the index of `key` settles this clip. One given up because its folder could not
    /// be written is tried again once it can be.
    fn known(&self, key: &str, d: &Value, config: &Value) -> bool {
        let refused = {
            let s = self.lock();
            let Some(ix) = s.indexes.get(key) else { return false };
            if !Self::known_in(ix, d, Some(config)) {
                return false;
            }
            let rel = d["relativePath"].as_str().unwrap_or("");
            let why = if ix.files.contains_key(rel) { None } else { ix.gave_up.get(rel).and_then(|g| g.get(3)).and_then(Value::as_str) };
            why == Some(READ_ONLY_RESULT)
        };
        // (looked at outside the lock: it may be on a share)
        !refused || Self::folder_refuses(d)
    }

    /// The clip's folder may not be written by this server now.
    fn folder_refuses(d: &Value) -> bool {
        d["sourcePath"].as_str().and_then(|p| Path::new(p).parent()).is_some_and(super::staging::refuses_writes)
    }

    fn destination_exists(config: &Value, d: &Value) -> bool {
        if config["outputMode"] != "separate" || !super::jobstore::normalize::truthy(&config["destinationRoot"]) {
            return false;
        }
        let mut p = super::owned::resolve(Path::new(config["destinationRoot"].as_str().unwrap_or("")));
        for part in d["relativePath"].as_str().unwrap_or("").split('/') {
            p.push(part);
        }
        std::fs::metadata(super::owned::resolve(&p)).is_ok_and(|m| m.is_file() && m.len() > 0)
    }

    fn skip_for_setup(&self, config: &Value, key: &str, clip: &Value) -> bool {
        super::keep_recent::is_young(config, clip, (self.o.now)())
            || self.lock().indexes.get(key).is_some_and(|ix| Self::known_in(ix, clip, Some(config)))
            || self.o.hold_discovered.as_ref().is_some_and(|hold| hold(config, clip))
    }

    pub(super) fn guided_folder_work(&self, config: &Value) -> SResult<Option<bool>> {
        self.load_index(config);
        let key = setup_key(config);
        super::folder_access::discovery_access(config, |d| {
            self.skip_for_setup(config, &key, &d.value) || Self::destination_exists(config, &d.value)
        })
    }

    /// A clip listed as done that is H.265 or AV1 and is not in the separate folder: an earlier
    /// version skipped it instead of copying it (None: its header cannot be read now). Any other
    /// missing one was converted, and the owner moved its copy away.
    fn copy_missed(&self, key: &str, config: &Value, d: &Value) -> Option<bool> {
        let listed = d["kind"] == "video" && self.lock().indexes.get(key).is_some_and(|ix| d["relativePath"].as_str().is_some_and(|r| ix.files.contains_key(r)));
        if !listed || Self::destination_exists(config, d) {
            return Some(false);
        }
        (self.o.already_converted)(d)
    }

    /// The clips new since the last check, and those held back (hold_discovered). With
    /// `put_aside`, the new ones are those of a conversion the owner cancelled: kept as such.
    fn sweep(&self, config: &Value, put_aside: bool) -> Result<(i64, i64), String> {
        self.load_index(config);
        let key = setup_key(config);
        let copies_due = self.lock().indexes.get(&key).is_some_and(|ix| ix.copies_due);
        let mut unread = false;
        let abort = Arc::new(AtomicBool::new(false));
        *self.sweep_abort.lock().unwrap() = Some(abort.clone());
        let mut new_files = 0;
        let mut held = 0;
        // An age-limited run must account for eligible sidecars as
        // retained, even if all its video is still inside the keep window.
        let skip_assets = config["outputMode"] == "replace"
            && super::keep_recent::Window::from_config(config, (self.o.now)()).is_none();
        let own_scan = self.o.light_checks && !put_aside;
        // (taken: after a check that fails, the next looks at every file)
        let last = if self.o.light_checks { self.checked.lock().unwrap_or_else(|p| p.into_inner()).remove(&key) } else { None };
        let last = last.filter(|c| own_scan && !copies_due && c.light < LIGHT_CHECKS);
        let mut again = std::collections::HashSet::new();
        let mut found = |d: Value| {
            if copies_due {
                match self.copy_missed(&key, config, &d) {
                    Some(true) => {
                        if let Some(ix) = self.lock().indexes.get_mut(&key) {
                            ix.files.shift_remove(d["relativePath"].as_str().unwrap_or(""));
                            ix.dirty = true;
                        }
                    }
                    Some(false) => {}
                    None => unread = true,
                }
            }
            if super::keep_recent::is_young(config, &d, (self.o.now)()) || self.known(&key, &d, config) {
                return true;
            }
            if own_scan {
                again.insert(d["relativePath"].as_str().unwrap_or("").to_string());
            }
            if self.o.hold_discovered.as_ref().is_some_and(|h| h(config, &d)) {
                if d["kind"] != "asset" {
                    held += 1;
                }
                return true;
            }
            // (an event's own files stay as they are in place: no job for those alone)
            if skip_assets && d["kind"] == "asset" {
                if let Some(ix) = self.lock().indexes.get_mut(&key) {
                    Self::remember(ix, d["relativePath"].as_str().unwrap_or(""), d["sourceBytes"].clone(), d["mtimeMs"].clone());
                }
                return true;
            }
            if Self::destination_exists(config, &d) {
                if let Some(ix) = self.lock().indexes.get_mut(&key) {
                    Self::remember(ix, d["relativePath"].as_str().unwrap_or(""), d["sourceBytes"].clone(), d["mtimeMs"].clone());
                }
                return true;
            }
            if put_aside {
                let mut s = self.lock();
                // (not once the owner started it again meanwhile)
                if s.owner_cancelled.iter().any(|r| config["sourceRoot"] == r.as_str()) {
                    if let Some(ix) = s.indexes.get_mut(&key) {
                        let rel = d["relativePath"].as_str().unwrap_or("");
                        ix.stopped.insert(rel.into(), json!([d["sourceBytes"], d["mtimeMs"]]));
                        ix.gave_up.shift_remove(rel);
                        ix.dirty = true;
                    }
                }
                return true;
            }
            new_files += 1;
            // A check only needs enough work for the next manifest. The job's
            // discovery and moreAfter handle subsequent batches.
            new_files < super::service::DEFAULT_JOB_CLIP_LIMIT as i64
        };
        let (r, times) = if self.o.light_checks {
            let time = (self.o.now)() as f64;
            let known = |rel: &str| {
                if last.as_ref().is_none_or(|c| c.again.contains(rel)) {
                    return None;
                }
                let s = self.lock();
                let ix = s.indexes.get(&key)?;
                let e = ix.stopped.get(rel).or_else(|| ix.files.get(rel)).or_else(|| ix.gave_up.get(rel))?;
                let settled = e[0].is_u64() && e[1].as_f64().is_some_and(|at| time - at > RECENT_MS);
                settled.then(|| (e[0].clone(), e[1].clone()))
            };
            let light = super::scanner::Light { times: last.as_ref().map(|c| &c.times), known: &known, now: Default::default() };
            let r = super::scanner::scan_light(config, Some(&abort), &light, &mut |d| found(d.value)).map_err(scan_code);
            (r, light.now.into_inner())
        } else {
            ((self.o.scanner)(config, &abort, &mut found).map(|_| true), Default::default())
        };
        {
            let mut a = self.sweep_abort.lock().unwrap();
            if a.as_ref().is_some_and(|x| Arc::ptr_eq(x, &abort)) {
                *a = None;
            }
        }
        let walked = r?;
        // A full batch stops discovery early. Neither the folder times nor
        // the one-time check for missing copies cover the rest of that walk.
        let full_batch = new_files >= super::service::DEFAULT_JOB_CLIP_LIMIT as i64;
        let complete = walked && !unread && !abort.load(Ordering::SeqCst) && !full_batch;
        if own_scan && complete {
            let light = last.map_or(0, |c| c.light + 1);
            self.checked.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), Checked { times, again, light });
        }
        if let Some(ix) = self.lock().indexes.get_mut(&key) {
            ix.partial_check = !complete && !full_batch && new_files > 0;
            if copies_due && complete {
                ix.copies_due = false;
                ix.dirty = true;
            }
        }
        self.save_index(&key);
        // A partial walk can start a job. With nothing readable left, let the
        // normal schedule (or catch-up backoff) retry instead of ending the run.
        if !complete && !put_aside && new_files == 0 {
            return Err("AUTO_CHECK_INCOMPLETE".into());
        }
        Ok((new_files, held))
    }

    fn record_finished_job(&self, job: &Value) {
        let config = &job["config"];
        self.load_index(config);
        let key = setup_key(config);
        let replace = config["outputMode"] == "replace";
        for item in job["items"].as_array().into_iter().flatten() {
            // A revisited page still displays every original result. Only
            // retries from this pass can change the handled or failure index.
            if job.get("folderRetryPass").is_some_and(|p| item.get("folderRetryPass") != Some(p)) { continue; }
            let rel = item["relativePath"].as_str().unwrap_or("").to_string();
            let (state, code) = (item["state"].as_str().unwrap_or(""), item["resultCode"].as_str().unwrap_or(""));
            // Deferred eligibility is temporary, not a handled or failed clip.
            if (state == "skipped" && ["auto-deferred", "folder-not-writable", "clip-in-use", "held"].contains(&code)) || code == "publication-artifact-changed" {
                continue;
            }
            // (the stat outside the lock)
            let stat = if replace && state == "completed" {
                Some(item["sourcePath"].as_str().and_then(|p| std::fs::metadata(p).ok()))
            } else {
                None
            };
            let refused = state == "failed" && item["failure"]["code"] == READ_ONLY_RESULT && Self::folder_refuses(item);
            // (a folder that was full is no fault of the clip: the next check tries it again)
            if state == "failed" && item["failure"]["code"] == NO_ROOM_RESULT {
                continue;
            }
            let mut s = self.lock();
            let Some(ix) = s.indexes.get_mut(&key) else { continue };
            if state == "skipped" && code == "no-savings" {
                Self::give_up(ix, &rel, item["sourceBytes"].clone(), item["mtimeMs"].clone(), Some("no-savings"));
            } else if state == "completed" || state == "skipped" {
                match stat {
                    Some(Some(m)) => Self::remember(ix, &rel, json!(m.len()), super::jobstore::normalize::num(super::jobstore::mtime_ms(&m))),
                    Some(None) => {}
                    None => Self::remember(ix, &rel, item["sourceBytes"].clone(), item["mtimeMs"].clone()),
                }
            } else if state == "failed" {
                let count = ix.failures.get(&rel).and_then(Value::as_i64).unwrap_or(0) + 1;
                if count >= MAX_FAILED_SWEEPS {
                    Self::give_up(ix, &rel, item["sourceBytes"].clone(), item["mtimeMs"].clone(), refused.then_some(READ_ONLY_RESULT));
                } else {
                    ix.failures.insert(rel.clone(), json!(count));
                    ix.dirty = true;
                }
            }
        }
        self.save_index(&key);
    }

    fn state_of(s: &Inner) -> Value {
        let mut settings = s.settings.clone();
        for c in settings["configs"].as_array_mut().into_iter().flatten() { Self::with_speed_source(s, c); }
        let mut saved = s.saved.clone();
        for c in &mut saved { Self::with_speed_source(s, c); }
        json!({ "settings": settings, "status": s.status, "saved": saved })
    }

    /// getState()
    pub fn get_state(&self) -> Value {
        Self::state_of(&self.lock())
    }

    fn changed(&self) {
        let state = {
            let mut s = self.lock();
            let first = s.status["active"].as_object().and_then(|m| m.iter().next().map(|(k, v)| (k.clone(), v["jobId"].clone())));
            s.status["activeJobId"] = first.as_ref().map(|f| f.1.clone()).unwrap_or(Value::Null);
            if s.status["checking"] != true {
                s.status["activeSource"] = first.map(|f| json!(f.0)).unwrap_or(Value::Null);
            }
            let paused = s.status["active"].as_object().is_some_and(|m| m.values().any(|e| e["pausedForWindow"] == true));
            s.status["pausedForWindow"] = json!(paused);
            Self::state_of(&s)
        };
        if let Some(f) = &self.o.on_change {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&state)));
        }
    }

    fn save_state(&self) {
        let _ = self.persist_state();
    }

    fn persist_state(&self) -> CResult<()> {
        // Serialize the snapshot as well as the rename. A tick with an older snapshot
        // must never overwrite a Pause that has already been acknowledged.
        let _write = self.state_write.lock().unwrap_or_else(|p| p.into_inner());
        let body = {
            let s = self.lock();
            let active = s.status["active"].as_object().cloned().unwrap_or_default();
            let pick = |k: &str| active.values().filter(|e| e[k] == true).map(|e| e["jobId"].clone()).collect::<Vec<_>>();
            let mut body = json!({ "pausedForWindowJobIds": pick("pausedForWindow"), "pausedForDevicesJobIds": pick("pausedForDevices"), "heldManual": s.status["heldManual"], "handledManual": s.status["handledManual"] });
            if !s.let_run.is_empty() {
                body["ownerResumedJobIds"] = json!(s.let_run);
            }
            if !s.owner_paused.is_empty() {
                body["ownerPausedJobIds"] = json!(s.owner_paused);
            }
            if !s.owner_cancelled.is_empty() {
                body["ownerCancelled"] = json!(s.owner_cancelled);
            }
            if !s.unsure.is_empty() {
                body["pauseUnknownJobIds"] = json!(s.unsure);
            }
            if s.all_unsure {
                body["pausesUnknown"] = json!(true);
            }
            // (Node's file has no check times: only a calendar schedule adds them)
            if let Some(cal) = calendar_of(&s.settings) {
                body["lastCheckAt"] = s.calendar[0].clone();
                body["nextCheckAt"] = s.calendar[1].clone();
                // (the times belong to this schedule: a later one ignores them)
                body["schedule"] = cal;
            }
            // (only while some vehicle is catching up, so Node's file stays as it was)
            if let Some(c) = s.status.get("catchUp") {
                body["catchUp"] = c.clone();
            }
            body
        };
        let result = self.write_json(STATE_FILE, &body);
        self.unsaved.store(result.is_err(), Ordering::SeqCst);
        result?;
        Ok(())
    }

    /// The vehicles in their catch-up run: status `catchUp`, `{ "<sourceRoot>": { "since": ms } }`,
    /// present only while one is.
    fn catching(s: &Inner) -> Vec<String> {
        s.status.get("catchUp").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default()
    }

    fn start_catch_up(s: &mut Inner, root: &str, now: i64) {
        if s.status.get("catchUp").is_none() {
            s.status["catchUp"] = json!({});
        }
        // (a run already going keeps its start: more eligible footage makes it longer)
        if s.status["catchUp"].get(root).is_none() {
            s.status["catchUp"][root] = json!({ "since": now });
        }
    }

    fn in_catch_up(s: &Inner, root: &str) -> bool {
        s.status.get("catchUp").and_then(|m| m.get(root)).is_some()
    }

    /// Ends `root`'s catch-up run; true when it had one.
    fn end_catch_up(s: &mut Inner, root: &str) -> bool {
        s.catch_up_retry.remove(root);
        let Some(m) = s.status.get_mut("catchUp").and_then(Value::as_object_mut) else { return false };
        let had = m.shift_remove(root).is_some();
        if m.is_empty() {
            s.status.as_object_mut().unwrap().shift_remove("catchUp");
        }
        had
    }

    /// Queues each vehicle catching up that has no job, for a check now.
    fn queue_catch_up(s: &mut Inner) {
        for root in Self::catching(s) {
            if s.status["active"].get(&root).is_none() && !s.status["round"].as_array().unwrap().iter().any(|r| r == root.as_str()) {
                s.status["round"].as_array_mut().unwrap().push(json!(root));
            }
        }
    }

    /// An automatic resume. A job the person paused is left paused: the hold that asked
    /// for this resume simply ends.
    fn resume_job(&self, id: &str, why: &'static str) -> Result<(), String> {
        match self.resume_unless_owners(id, why) {
            Ok(()) => Ok(()),
            Err(e) if e.is("JOB_NOT_PAUSED") => Ok(()),
            Err(e) => Err(code_of(&e)),
        }
    }

    fn is_owner_paused(&self, id: &str) -> bool {
        self.lock().owner_paused.iter().any(|x| x == id)
    }

    /// Resume a job automatic conversion held. One the owner paused stays paused, also when they
    /// press Pause while this resumes it. `why`: what the log says it goes on for.
    fn resume_unless_owners(&self, id: &str, why: &'static str) -> Result<(), super::service::Fail> {
        let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
        if self.is_owner_paused(id) {
            return Ok(());
        }
        // (said first: the job service tells of the job going on while it resumes it)
        self.o.rests.resuming(id, Some(why));
        let resumed = self.o.service.resume(id);
        let root = {
            let mut s = self.lock();
            match &resumed {
                Err(e) if !e.is("JOB_NOT_PAUSED") => s.resume_errors.insert(id.to_string(), code_of(e)),
                _ => s.resume_errors.remove(id),
            };
            Self::root_of(&s, id)
        };
        match &resumed {
            Ok(_) => self.o.rests.goes_on(id, why),
            Err(e) if e.is("JOB_NOT_PAUSED") => self.o.rests.resuming(id, None),
            Err(e) => {
                let config = root.map_or(Value::Null, |r| json!({ "sourceRoot": r, "autoConvert": true }));
                self.o.rests.resume_failed(id, &config, &code_of(e));
            }
        }
        resumed?;
        if self.is_owner_paused(id) {
            self.o.service.pause(id)?;
        }
        Ok(())
    }

    /// An automatic job at rest with nothing on record that paused it (an earlier version dropped
    /// the record before a resume that then failed) goes on by itself, or waits for the hours as
    /// one held for them. A resume that fails is tried again at the next tick.
    fn resume_unexplained(&self, root: &str, id: &str, inside: bool, benchmarking: bool) {
        {
            let mut s = self.lock();
            let listed = |k: &str| s.status[k].as_array().is_some_and(|a| a.iter().any(|x| x == id));
            let has = |l: &[String]| l.iter().any(|x| x == id);
            // (looked at again: the owner may have pressed Pause or Resume meanwhile)
            let entry = &s.status["active"][root];
            let explained = entry["jobId"] != id || entry["pausedForWindow"] == true || entry["pausedForDevices"] == true;
            // Catch-up jobs already ignore the schedule. A pause without
            // a device or window hold there is an owner pause, including
            // those saved before ownerPausedJobIds existed.
            if Self::in_catch_up(&s, root) || explained || has(&s.owner_paused) || has(&s.unsure) || listed("heldManual") || listed("handledManual") || Self::config_for(&s, root).is_none() {
                return;
            }
            if !inside {
                if has(&s.let_run) {
                    return;
                }
                s.status["active"][root]["pausedForWindow"] = json!(true);
            }
        }
        if !inside {
            self.save_state();
            self.changed();
            return;
        }
        if benchmarking {
            return;
        }
        match self.resume_unless_owners(id, "none") {
            Ok(()) if !self.is_owner_paused(id) => self.changed(),
            Err(e) if !e.is("JOB_NOT_PAUSED") => self.lock().status["error"] = json!(code_of(&e)),
            _ => {}
        }
    }

    /// Why a job is at rest, for the pages: { why, since, code }, None when it is not or that is
    /// not known now. `job`: its snapshot or summary. why: "owner", "window" (the hours),
    /// "off-peak", "devices" (none available), "vehicle" (another vehicle has them), "benchmark",
    /// "resume-failed" (with its code; tried again), "interrupted" (a save: needs Resume),
    /// "recovering" (an interruption being put right), "share" (away), "folders" (no write access),
    /// "auto-off" (its vehicle's automatic conversion is), "unknown" (the record of the pauses was damaged).
    pub fn pause_reason(&self, job: &Value) -> Option<Value> {
        let (id, state) = (job["id"].as_str()?, job["state"].as_str()?);
        if state != "paused" && state != "paused_network" {
            return None;
        }
        let in_hours = self.inside_window_at((self.o.now)());
        let benchmarking = (self.o.benchmarking)();
        let s = self.lock();
        let has = |l: &[String]| l.iter().any(|x| x == id);
        let automatic = job["config"]["autoConvert"] == true;
        let root = job["config"]["sourceRoot"].as_str().unwrap_or("");
        let entry = s.status["active"].get(root).filter(|e| automatic && e["jobId"] == id);
        let flag = |k: &str| entry.is_some_and(|e| e[k] == true);
        let enabled = s.settings["enabled"] == true;
        let failed = s.resume_errors.get(id);
        let folders = !job["permissionBlock"].is_null();
        // what keeps one that goes on by itself from it
        let waits = || {
            if !in_hours && (enabled || !automatic) {
                Some(if s.settings["window"]["follow"] == "off-peak" { "off-peak" } else { "window" })
            } else if benchmarking {
                Some("benchmark")
            } else {
                failed.map(|_| "resume-failed")
            }
        };
        let why: Option<&str> = if state == "paused_network" {
            Some("share")
        } else if has(&s.owner_paused) {
            Some("owner")
        } else if super::jobstore::normalize::truthy(&job["recovery"]) {
            Some(if job["recovery"]["action"] == "manual-intervention" { "interrupted" } else { "recovering" })
        } else if has(&s.unsure) {
            Some("unknown")
        } else if s.status["heldManual"].as_array().is_some_and(|a| a.iter().any(|x| x == id)) {
            waits()
        } else if !automatic {
            Some(if folders { "folders" } else { "owner" })
        } else if flag("pausedForDevices") {
            waits().or(Some(if has(&s.devices_taken) { "vehicle" } else { "devices" }))
        } else if entry.is_none() {
            None
        } else if !enabled || (Self::config_for(&s, root).is_none() && !flag("pausedForWindow")) {
            Some("auto-off")
        } else if folders {
            Some("folders")
        } else {
            waits()
        };
        let why = why?;
        let mut out = json!({ "why": why });
        if let Some(at) = job["updatedAt"].as_i64().filter(|at| *at > 0) {
            out["since"] = json!(at);
        }
        if why == "resume-failed" {
            out["code"] = json!(failed);
        }
        Some(out)
    }

    /// A job of the service moved (its snapshot without clips): the log's line when it went to
    /// rest or goes on.
    pub fn job_moved(&self, job: &Value) {
        self.o.rests.moved(job, || self.rest_reason(job));
    }

    /// pause_reason, also for one held for the hours that began just now
    fn rest_reason(&self, job: &Value) -> Option<Value> {
        self.pause_reason(job).or_else(|| {
            let (id, root) = (job["id"].as_str()?, job["config"]["sourceRoot"].as_str().unwrap_or(""));
            let held = {
                let s = self.lock();
                let entry = &s.status["active"][root];
                (entry["jobId"] == id && entry["pausedForWindow"] == true) || s.status["heldManual"].as_array().is_some_and(|a| a.iter().any(|x| x == id))
            };
            Some(json!({ "why": if held { self.hours().0 } else { "" }, "since": job["updatedAt"] }))
        })
    }

    /// What the log says of a pause for the hours, and of its end.
    fn hours(&self) -> (&'static str, &'static str) {
        if self.lock().settings["window"]["follow"] == "off-peak" {
            ("off-peak", "off-peak")
        } else {
            ("window", "hours")
        }
    }

    /// Hand the paused automatic jobs on (on_paused), as the tick just done saw them.
    fn tell_paused(&self) {
        let Some(tell) = &self.o.on_paused else { return };
        let (jobs, now) = {
            let s = self.lock();
            let ids: Vec<&str> = s.status["active"].as_object().into_iter().flatten().filter_map(|(_, e)| e["jobId"].as_str()).collect();
            let jobs: Vec<Value> = ids.iter().filter_map(|id| s.seen.get(*id).cloned()).collect();
            // (one not looked at yet: nothing is told, and nothing taken back)
            if jobs.len() != ids.len() || !s.listed {
                return;
            }
            (jobs, (self.o.now)())
        };
        let mut out = vec![];
        for job in jobs.iter().filter(|j| j["state"] == "paused" || j["state"] == "paused_network") {
            let id = job["id"].as_str().unwrap_or("");
            let reason = self.pause_reason(job).unwrap_or(Value::Null);
            let why = reason["why"].as_str().unwrap_or("");
            let mut s = self.lock();
            // (held for the hours, and only the speed test keeps it from going on now)
            let held = s.status["active"][job["config"]["sourceRoot"].as_str().unwrap_or("")]["pausedForWindow"] == true;
            let due = if ["", "owner", "window", "off-peak"].contains(&why) || (why == "benchmark" && held) {
                s.stuck_since.remove(id);
                false
            } else {
                let here = now - *s.stuck_since.entry(id.to_string()).or_insert(now);
                // (the job's own time may be from before the server was off: a recovery counts from here)
                let long_enough = if why == "recovering" { LONG_PAUSE_MS } else { PAUSE_GRACE_MS };
                here >= long_enough && job["updatedAt"].as_i64().is_some_and(|at| at > 0 && now - at >= LONG_PAUSE_MS)
            };
            out.push(json!({ "jobId": id, "sourceRoot": job["config"]["sourceRoot"], "since": job["updatedAt"], "due": due, "why": why, "code": reason["code"] }));
        }
        {
            let mut s = self.lock();
            s.stuck_since.retain(|id, _| out.iter().any(|j| j["jobId"] == id.as_str()));
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tell(&out)));
    }

    fn follow_active_jobs(&self, inside: bool, benchmarking: bool) -> Result<(), String> {
        let catching = Self::catching(&self.lock());
        let entries: Vec<(String, Value)> = self.lock().status["active"].as_object().cloned().unwrap_or_default().into_iter().collect();
        for (root, mut entry) in entries {
            let id = entry["jobId"].as_str().unwrap_or("").to_string();
            let mark = self.owner_mark(&id);
            // (at its end its clips are read, once)
            let read = self.o.service.head(&id).and_then(|j| if terminal(&j["state"]) { self.o.service.get(&id) } else { Ok(j) });
            let job = match read {
                Ok(j) => Some(j).filter(|j| !j.is_null()),
                Err(e) if gone(&e) => None,
                // it could not be read now: it stays for the next tick. Taken off, another job
                // could start beside it, and its clips would never be recorded
                Err(_) => continue,
            };
            if let Some(job) = &job {
                let block = job.get("permissionBlock").filter(|v| !v.is_null());
                let report = job.get("folderWarning").or(block);
                let mut s = self.lock();
                let previous = &s.status["sources"][&root];
                if report.is_some() || previous["blocked"] == true || previous["folderAccess"]["readOnlyCount"].as_u64().unwrap_or(0) > 0 {
                    let inventory = report.cloned().or_else(|| super::folder_access::cached(&job["config"]).map(|r| json!(r)));
                    Self::note_source(&mut s, &root, json!({"blocked":job["state"] == "paused" && block.is_some(), "folderAccess":inventory}));
                }
            }
            if job.as_ref().map_or(true, |j| terminal(&j["state"])) {
                self.clear_owner_paused_since(&id, mark);
                if let Some(j) = &job {
                    self.record_finished_job(j);
                }
                {
                    let mut s = self.lock();
                    s.status["active"].as_object_mut().unwrap().shift_remove(&root);
                    s.owner_paused.retain(|x| *x != id);
                    s.unsure.retain(|x| *x != id);
                    s.resume_errors.remove(&id);
                    s.seen.remove(&id);
                    // (it was done before the owner's Cancel reached it: nothing to put aside)
                    if job.as_ref().is_some_and(|j| j["state"] == "completed") {
                        s.owner_cancelled.retain(|r| *r != root);
                    }
                    let more = job.as_ref().is_some_and(|j| j["state"] == "completed" && super::jobstore::normalize::truthy(&j["moreAfter"]));
                    // A catch-up run ends once its job is done with nothing left after it, or
                    // the user cancelled it. A failed job's run is retried (`retry_stranded`).
                    // A job started before the vehicle's settings made more footage eligible
                    // proves nothing about that footage: the vehicle is checked again instead.
                    let state = job.as_ref().map(|j| j["state"].clone()).unwrap_or(Value::Null);
                    let stale = Self::in_catch_up(&s, &root) && job.as_ref().zip(Self::config_for(&s, &root)).is_some_and(|(j, c)| more_eligible(Some(&j["config"]), &c));
                    let more = more || (state == "completed" && stale);
                    let partial = job.as_ref().is_some_and(|j| s.indexes.get(&setup_key(&j["config"])).is_some_and(|ix| ix.partial_check));
                    if state == "cancelled" || (state == "completed" && !more && !partial) {
                        Self::end_catch_up(&mut s, &root);
                    } else if state != "completed" || !more {
                        self.defer_catch_up(&mut s, &root);
                    } else {
                        s.catch_up_retry.remove(&root);
                    }
                        // (a folder was full: the same clips would fail again at once, so the next check is soon enough)
                    let no_room = job.as_ref().is_some_and(|j| j["items"].as_array().into_iter().flatten().any(|i| i["state"] == "failed" && i["failure"]["code"] == NO_ROOM_RESULT));
                    if more && !no_room && s.settings["enabled"] == true && !s.status["round"].as_array().unwrap().iter().any(|r| r == root.as_str()) {
                        s.status["round"].as_array_mut().unwrap().push(json!(root));
                        // (a restart before the next part starts checks again, not at the next scheduled time)
                        if calendar_of(&s.settings).is_some() {
                            let now = (self.o.now)();
                            Self::open_round(&mut s, now);
                        }
                    }
                }
                self.save_state();
                self.changed();
                continue;
            }
            let job = job.unwrap();
            self.job_moved(&job);
            {
                let mut s = self.lock();
                s.seen.insert(id.clone(), json!({ "id": job["id"], "state": job["state"], "updatedAt": job["updatedAt"], "recovery": job["recovery"], "permissionBlock": (!job["permissionBlock"].is_null()).then_some(true), "config": { "autoConvert": true, "sourceRoot": root } }));
                // (it runs: whatever paused it before is over)
                if job["state"] != "paused" && s.unsure.contains(&id) {
                    s.unsure.retain(|x| *x != id);
                    drop(s);
                    self.save_state();
                }
            }
            let explained = entry["pausedForWindow"] == true || entry["pausedForDevices"] == true;
            let (enabled, listed) = {
                let s = self.lock();
                (s.settings["enabled"] == true, Self::config_for(&s, &root).is_some())
            };
            // (its vehicle's automatic conversion was turned off: no plan gives it devices again,
            // so the job goes on with those it has and ends)
            if !listed && entry["pausedForDevices"] == true && (inside || !enabled) && !benchmarking {
                if entry["pausedForWindow"] != true && self.resume_job(&id, "auto-off").is_err() {
                    continue;
                }
                entry["pausedForDevices"] = json!(false);
                self.set_entry(&root, "pausedForDevices", false);
                self.save_state();
                self.changed();
            }
            if !enabled {
                continue;
            }
            // a folder taken out of automatic conversion: its paused run waits for the person
            if Self::config_for(&self.lock(), &root).is_none() {
                continue;
            }
            let inside = inside || catching.contains(&root);
            if job["state"] == "paused" && (!job["permissionBlock"].is_null() || job["pauseReason"] == super::service::FOLDER_WORK_READY) {
                if !inside || entry["pausedForDevices"] == true {continue;}
                let resumed = {
                    let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
                    if self.is_owner_paused(&id) { continue; }
                    self.o.service.resume_folder_wait(&id)
                };
                match resumed {
                    Ok(resumed) => Self::note_source(&mut self.lock(), &root, json!({
                        "blocked":false, "folderAccess":resumed["folderWarning"], "error":null
                    })),
                    Err(e) if e.is("FOLDERS_NOT_WRITABLE") || e.is("REPLACEMENT_STORAGE_UNSAFE") => {
                        let report = super::folder_access::cached(&job["config"]);
                        Self::note_source(&mut self.lock(), &root, json!({"blocked":true, "folderAccess":report, "error":null}));
                    }
                    Err(e) if e.is("JOB_NOT_PAUSED") || e.is("JOB_ACTIVE") || e.is("RECOVERY_IN_PROGRESS") || e.is("SPEED_TEST_RUNNING") => {},
                    Err(e)=>return Err(code_of(&e)),
                }
                continue;
            }
            let paused_window = entry["pausedForWindow"] == true;
            // (a pause of the owner's that waits for the clips in hand is theirs, not one for the hours)
            let left_alone = {
                let s = self.lock();
                s.let_run.contains(&id) || s.owner_paused.contains(&id)
            };
            if !inside && job["state"] != "paused" && !left_alone {
                // (asked again until it is paused: a power cut before the pause took effect loses it)
                self.o.rests.pausing(&id, Some(self.hours().0));
                self.o.service.pause(job["id"].as_str().unwrap_or("")).map_err(|e| code_of(&e))?;
                let resumed_now = self.lock().let_run.contains(&id);
                if resumed_now {
                    // (the owner pressed Resume while this looked)
                    self.resume_job(&id, "owner")?;
                } else if !paused_window {
                    self.set_entry(&root, "pausedForWindow", true);
                    self.save_state();
                    self.changed();
                }
            } else if inside && paused_window && !benchmarking {
                // (first resumed, then no longer held: one that fails is tried again at the next tick)
                if entry["pausedForDevices"] != true {
                    if let Err(e) = self.resume_job(&id, self.hours().1) {
                        self.lock().status["error"] = json!(e);
                        continue;
                    }
                }
                self.set_entry(&root, "pausedForWindow", false);
                self.save_state();
                self.changed();
            } else if !explained && job["state"] == "paused" && !super::jobstore::normalize::truthy(&job["recovery"]) {
                self.resume_unexplained(&root, &id, inside, benchmarking);
            }
        }
        Ok(())
    }

    fn set_entry(&self, root: &str, k: &str, v: impl Into<Value>) {
        let mut s = self.lock();
        if let Some(e) = s.status["active"].get_mut(root) {
            e[k] = v.into();
        }
    }

    fn inside_window_at(&self, t: i64) -> bool {
        let w = self.lock().settings["window"].clone();
        if w.get("follow") == Some(&json!("off-peak")) {
            let cheap = self.o.is_cheap_now.as_ref().and_then(|f| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(t))).ok().flatten());
            return cheap != Some(false);
        }
        in_window(&w, (self.o.hour_of)(t))
    }

    /// The job is there and not at its end.
    fn still_paused(&self, id: &str) -> bool {
        // (one that cannot be read now may well be)
        self.o.service.head(id).map_or_else(|e| !gone(&e), |j| !j.is_null() && !terminal(&j["state"]))
    }

    fn hold_manual_jobs(&self, inside: bool, benchmarking: bool) {
        let (active, held, handled) = {
            let s = self.lock();
            (!s.settings["window"].is_null() && s.settings["holdManual"] == true, s.status["heldManual"].clone(), s.status["handledManual"].clone())
        };
        let ids = |v: &Value| v.as_array().cloned().unwrap_or_default().into_iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>();
        let (held, handled) = (ids(&held), ids(&handled));
        if inside || !active {
            if inside && !benchmarking {
                for job in self.o.service.live_jobs().unwrap_or_default() {
                    if job["autoConvert"] != true && job["state"] == "paused" && !job["permissionBlock"].is_null() {
                        if let Some(id) = job["id"].as_str() {
                            let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
                            if !self.is_owner_paused(id) { let _ = self.o.service.resume_folder_wait(id); }
                        }
                    }
                }
            }
            // (a benchmark runs: they resume once it is done)
            if (held.is_empty() && handled.is_empty()) || benchmarking {
                return;
            }
            // (one whose resume fails stays held, and is tried again at the next tick)
            let why = self.hours().1;
            let kept: Vec<String> = held.iter().filter(|id| self.resume_unless_owners(id, why).is_err_and(|e| !e.is("JOB_NOT_PAUSED") && self.still_paused(id))).cloned().collect();
            if !kept.is_empty() && kept == held && kept == handled {
                return;
            }
            {
                let mut s = self.lock();
                // (not one the owner resumed meanwhile)
                let now = ids(&s.status["heldManual"]);
                let kept: Vec<String> = kept.into_iter().filter(|id| now.contains(id)).collect();
                s.status["heldManual"] = json!(kept);
                s.status["handledManual"] = json!(kept);
            }
            self.save_state();
            self.changed();
            return;
        }
        let jobs = match self.o.service.live_jobs() {
            Some(j) => j,
            None => match self.o.service.list() {
                Ok(j) => j,
                Err(_) => return,
            },
        };
        let mut changed = false;
        // (one still running has its pause pending, until the clips in hand are done: it stays held.
        // Only its end, or the owner's Resume (owner_resumed), takes it off the list)
        let ended: Vec<&str> = jobs.iter().filter(|j| terminal(&j["state"])).filter_map(|j| j["id"].as_str()).collect();
        self.lock().owner_paused.retain(|id| !ended.contains(&id.as_str()));
        let mut held: Vec<String> = held;
        let before = held.len();
        held.retain(|id| !ended.contains(&id.as_str()));
        if held.len() != before {
            changed = true;
        }
        let mut handled = handled;
        for job in &jobs {
            let automatic = job["autoConvert"] == true || job["config"]["autoConvert"] == true;
            let st = job["state"].as_str().unwrap_or("");
            if automatic || terminal(&job["state"]) || st == "paused" || st == "paused_network" {
                continue;
            }
            let id = job["id"].as_str().unwrap_or("").to_string();
            if handled.contains(&id) || job["pauseRequested"] == true || self.is_owner_paused(&id) {
                continue;
            }
            let paused = {
                let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
                self.o.rests.pausing(&id, Some(self.hours().0));
                !self.is_owner_paused(&id) && self.o.service.pause(&id).is_ok()
            };
            if paused {
                held.push(id.clone());
                handled.push(id);
                changed = true;
            }
        }
        if changed {
            {
                let mut s = self.lock();
                // (a job the person paused meanwhile is theirs, not held)
                let held: Vec<String> = held.into_iter().filter(|id| !s.owner_paused.contains(id)).collect();
                s.status["heldManual"] = json!(held);
                s.status["handledManual"] = json!(handled);
            }
            self.save_state();
            self.changed();
        }
    }

    fn config_for(s: &Inner, root: &str) -> Option<Value> {
        s.settings["configs"].as_array().and_then(|a| a.iter().find(|c| c["sourceRoot"] == root).cloned())
    }

    /// the folder whose automatic job is running (or the only one)
    fn active_config(s: &Inner, root: Option<&str>) -> Option<Value> {
        let root = root.map(str::to_string).or_else(|| s.status["activeSource"].as_str().map(str::to_string));
        if let Some(c) = root.and_then(|r| Self::config_for(s, &r)) {
            return Some(c);
        }
        let configs = s.settings["configs"].as_array()?;
        if configs.len() == 1 {
            Some(configs[0].clone())
        } else {
            None
        }
    }

    fn uses_own_devices(lanes: &Value) -> bool {
        lanes.as_array().is_some_and(|a| a.iter().any(|l| !l["device"].as_str().is_some_and(is_node_device)))
    }

    /// nodesOffFor(lanes): None when the devices could not be listed
    fn nodes_off_for(&self, lanes: &Value) -> Option<Vec<String>> {
        let Some(l) = lanes.as_array() else { return Some(vec![]) };
        let devices = match &self.o.devices {
            None => return None,
            Some(f) => match f() {
                Ok(d) => d,
                Err(_) => return None,
            },
        };
        if devices.is_empty() {
            return None;
        }
        let used: Vec<String> = l.iter().filter_map(|x| x["device"].as_str().and_then(node_key_of).map(str::to_string)).collect();
        let mut out: Vec<String> = vec![];
        for d in &devices {
            let Some(id) = d["id"].as_str().filter(|i| is_node_device(i)) else { continue };
            let Some(k) = node_key_of(id) else { continue };
            if !used.iter().any(|u| u == k) && !out.iter().any(|o| o == k) {
                out.push(k.to_string());
            }
        }
        Some(out)
    }

    fn note_source(s: &mut Inner, root: &str, fields: Value) {
        let mut cur = s.status["sources"].get(root).cloned().unwrap_or(json!({}));
        if fields.get("error") == Some(&Value::Null) { cur.as_object_mut().unwrap().shift_remove("errorDetail"); }
        for (k, v) in fields.as_object().unwrap() {
            cur[k] = v.clone();
        }
        s.status["sources"][root] = cur;
    }

    /// status.blocked: why no check or job starts now ({ why, ... }; no key when nothing is in the way).
    fn set_blocked(&self, why: Option<Value>) {
        {
            let mut s = self.lock();
            let m = s.status.as_object_mut().unwrap();
            if m.get("blocked") == why.as_ref() {
                return;
            }
            match why {
                Some(w) => m.insert("blocked".into(), w),
                None => m.shift_remove("blocked"),
            };
        }
        self.changed();
    }

    fn busy_with(&self) -> Value {
        self.o.busy_with.as_ref().map(|f| f()).filter(Value::is_object).unwrap_or_else(|| json!({ "why": "busy" }))
    }

    /// The clips of a conversion the owner cancelled are put aside: only newer ones convert by
    /// themselves, until the owner starts it again (Check now, or its settings saved). Looked at
    /// right after the Cancel, also outside the hours, so a clip that comes later is a new one.
    fn put_aside_cancelled(&self) {
        let roots: Vec<String> = {
            let s = self.lock();
            s.owner_cancelled.iter().filter(|r| s.status["active"].get(r.as_str()).is_none()).cloned().collect()
        };
        for root in roots {
            let config = Self::config_for(&self.lock(), &root);
            // (a folder that cannot be read now is looked at again at the next tick)
            if config.as_ref().is_some_and(|c| self.sweep(c, true).is_err()) {
                continue;
            }
            {
                let mut s = self.lock();
                s.owner_cancelled.retain(|r| *r != root);
                if config.is_some_and(|c| Self::has_stopped(&s, &c)) {
                    Self::note_source(&mut s, &root, json!({ "stoppedByOwner": true }));
                }
            }
            self.save_state();
            self.changed();
        }
    }

    fn has_stopped(s: &Inner, config: &Value) -> bool {
        s.indexes.get(&setup_key(config)).is_some_and(|ix| !ix.stopped.is_empty())
    }

    /// The owner starts a vehicle's automatic conversion again: the clips of the one they
    /// cancelled count as new again.
    fn start_again(&self, config: &Value) {
        let key = setup_key(config);
        let root = config["sourceRoot"].as_str().unwrap_or("");
        let noted = {
            let mut s = self.lock();
            let before = s.owner_cancelled.len();
            s.owner_cancelled.retain(|r| r != root);
            if let Some(ix) = s.indexes.get_mut(&key).filter(|ix| !ix.stopped.is_empty()) {
                ix.stopped.clear();
                ix.dirty = true;
            }
            if let Some(o) = s.status["sources"].get_mut(root).and_then(Value::as_object_mut) {
                o.shift_remove("stoppedByOwner");
            }
            s.owner_cancelled.len() != before
        };
        // (asked for by the owner: the next check looks at every file)
        self.checked.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        self.save_index(&key);
        if noted {
            self.save_state();
        }
    }

    /// Checks the vehicles in the round, in order; with `only`, just those (the rest stay queued).
    fn sweep_round(&self, only: Option<&[String]>) {
        {
            let mut s = self.lock();
            s.status["checking"] = json!(true);
            s.status["error"] = Value::Null;
        }
        self.changed();
        loop {
            let next = {
                let mut s = self.lock();
                let at = s.status["round"].as_array().unwrap().iter().position(|r| only.is_none_or(|o| o.iter().any(|x| r == x.as_str())));
                match at {
                    Some(i) if s.settings["enabled"] == true => {
                        let r = s.status["round"].as_array_mut().unwrap().remove(i);
                        Some(r.as_str().unwrap_or("").to_string())
                    }
                    _ => None,
                }
            };
            let Some(root) = next else { break };
            let config = {
                let s = self.lock();
                let c = Self::config_for(&s, &root);
                // (one whose cancelled clips are not put aside yet: not before they are)
                if c.is_none() || s.status["active"].get(&root).is_some() || s.owner_cancelled.contains(&root) {
                    continue;
                }
                c.unwrap()
            };
            if let Some(check)=&self.o.folder_check {
                let report=check(&config);
                let blocked = report.root_blocked || report.storage_refusal().is_some();
                Self::note_source(&mut self.lock(), &root, json!({"folderAccess":report, "blocked":blocked, "error":null}));
                if blocked {
                    let mut s=self.lock();s.status["pending"].as_object_mut().unwrap().shift_remove(&root);
                    self.defer_catch_up(&mut s,&root);continue;
                }
            }
            self.lock().status["activeSource"] = json!(root);
            self.changed();
            // (originals that cannot be replaced are not converted first to find that out)
            let read_only = config["outputMode"] == "replace" && self.o.read_only.as_ref().is_some_and(|f| f(&root));
            let swept = if read_only { Err(super::staging::READ_ONLY.to_string()) } else { self.sweep(&config, false) };
            let (new_files, held, error) = match swept {
                Ok((n, h)) => (Some(n), h, None),
                Err(e) => (None, 0, Some(e)),
            };
            let now = (self.o.now)();
            let mut s = self.lock();
            s.status["lastCheckAt"] = json!(now);
            s.status["lastNewFiles"] = json!(new_files);
            if let Some(e) = &error {
                s.status["error"] = json!(e);
            }
            Self::note_source(&mut s, &root, json!({ "lastCheckAt": now, "lastNewFiles": new_files, "error": error }));
            if error.is_some() {
                self.defer_catch_up(&mut s, &root);
            }
            // (clips Sentry USB is still copying, so a check that starts nothing says why)
            let stopped = Self::has_stopped(&s, &config);
            if let Some(o) = s.status["sources"][&root].as_object_mut() {
                o.shift_remove("stoppedByOwner");
                if stopped {
                    o.insert("stoppedByOwner".into(), json!(true));
                }
                o.shift_remove("heldFiles");
                if held > 0 {
                    o.insert("heldFiles".into(), json!(held));
                }
            }
            if new_files.unwrap_or(0) > 0 {
                s.status["pending"][&root] = json!(new_files);
            } else {
                s.status["pending"].as_object_mut().unwrap().shift_remove(&root);
            }
            // nothing eligible left: a catch-up run is over (a check that failed tries again later)
            let ended = new_files == Some(0) && Self::end_catch_up(&mut s, &root);
            drop(s);
            if ended {
                self.save_state();
            }
        }
        self.lock().status["checking"] = json!(false);
        self.changed();
    }

    fn start_job(&self, root: &str, config: &Value) -> bool {
        let mut job_config = config.as_object().cloned().unwrap_or_default();
        job_config.shift_remove("nodesOff");
        job_config.shift_remove("deviceSettingsSource");
        job_config.insert("autoConvert".into(), json!(true));
        match self.o.service.start(&Value::Object(job_config)) {
            Ok(id) => {
                {
                    let mut s = self.lock();
                    if Self::config_for(&s, root).is_none() {
                        // the folder was taken out while this job was being created
                        drop(s);
                        let _ = self.o.service.pause(&id);
                        super::service::log_line(format!("[CONVERTER] Automatic conversion is off for {root:?}: its new job {id} is paused"));
                        return false;
                    }
                    s.status["active"][root] = json!({ "jobId": id, "lanes": config.get("lanes").cloned().unwrap_or(Value::Null), "pausedForWindow": false, "pausedForDevices": false });
                    s.status["lastJobId"] = json!(id);
                    s.status["pending"].as_object_mut().unwrap().shift_remove(root);
                }
                self.changed();
                true
            }
            Err(e) if e.is("FOLDERS_NOT_WRITABLE") || e.is("REPLACEMENT_STORAGE_UNSAFE") => {
                let report=super::folder_access::cached(config);
                let mut s=self.lock();Self::note_source(&mut s,root,json!({"blocked":true,"folderAccess":report,"error":null}));
                s.status["pending"].as_object_mut().unwrap().shift_remove(root);self.defer_catch_up(&mut s,root);false
            }
            Err(e) if e.is("JOB_ACTIVE") => {
                *self.in_the_way.lock().unwrap_or_else(|p| p.into_inner()) = Some(self.busy_with());
                false
            }
            Err(e) => {
                let detail = e.detail.as_deref().unwrap_or("reason not recorded").to_string();
                super::service::log_line(format!("[CONVERTER] Automatic source {root:?} job creation refused: {}: {detail}", code_of(&e)));
                {
                    let mut s = self.lock();
                    let code = code_of(&e);
                    s.status["error"] = json!(code);
                    Self::note_source(&mut s, root, json!({ "error": code, "errorDetail": detail }));
                    s.status["pending"].as_object_mut().unwrap().shift_remove(root);
                    self.defer_catch_up(&mut s, root);
                }
                self.changed();
                false
            }
        }
    }

    /// Starts jobs for the vehicles with clips waiting; with `only`, just those.
    fn allocate(&self, only: Option<&[String]>) -> Result<(), String> {
        self.allocate_lanes(only, false)
    }

    /// `held_only`: only the jobs held for their devices are looked at (their hold ends when
    /// the devices are back); the others' lanes stay as they are.
    fn allocate_lanes(&self, only: Option<&[String]>, held_only: bool) -> Result<(), String> {
        let (active_roots, waiting, configs) = {
            let s = self.lock();
            let active: Vec<String> = s.status["active"].as_object().unwrap().keys().cloned().collect();
            if active.iter().any(|r| !s.status["active"][r]["lanes"].is_array()) {
                return Ok(());
            }
            let configs = s.settings["configs"].as_array().cloned().unwrap_or_default();
            let waiting: Vec<String> = configs
                .iter()
                .filter_map(|c| c["sourceRoot"].as_str().map(str::to_string))
                .filter(|r| s.status["pending"][r].as_f64().unwrap_or(0.0) > 0.0 && s.status["active"].get(r).is_none() && only.is_none_or(|o| o.contains(r)))
                .collect();
            (active, waiting, configs)
        };
        if active_roots.is_empty() && waiting.is_empty() {
            return Ok(());
        }
        if active_roots.is_empty() {
            let Some(first) = Self::config_for(&self.lock(), &waiting[0]) else { return Ok(()) };
            if !first["lanes"].is_array() {
                self.start_job(&waiting[0], &first);
                return Ok(());
            }
        }
        let mut devices = self.o.devices.as_ref().and_then(|f| f().ok()).unwrap_or_default();
        let there: Vec<String> = devices.iter().filter(|d| d["online"] != false).filter_map(|d| d["id"].as_str().map(str::to_string)).collect();
        // a job whose vehicle's automatic conversion was turned off goes on as it is until it
        // ends: its lanes stay, and the nodes in them are not given to another vehicle
        let finishing: Vec<String> = active_roots.iter().filter(|r| !configs.iter().any(|c| c["sourceRoot"] == r.as_str())).cloned().collect();
        if !finishing.is_empty() {
            let s = self.lock();
            let used: Vec<String> = finishing.iter().flat_map(|r| s.status["active"][r.as_str()]["lanes"].as_array().cloned().unwrap_or_default()).filter_map(|l| l["device"].as_str().and_then(node_key_of).map(str::to_string)).collect();
            devices.retain(|d| !d["id"].as_str().filter(|i| is_node_device(i)).and_then(node_key_of).is_some_and(|k| used.iter().any(|u| u == k)));
        }
        let priorities = self.o.node_priorities.as_ref().map(|f| f()).filter(Value::is_object).unwrap_or(json!({}));
        let local = {
            let mut s = self.lock();
            let mut holder = active_roots.iter().find(|r| Self::uses_own_devices(&s.status["active"][r.as_str()]["lanes"])).cloned();
            if holder.is_none() {
                let order: Vec<String> = configs.iter().filter_map(|c| c["sourceRoot"].as_str().map(str::to_string)).collect();
                let last = s.status["lastLocal"].as_str().and_then(|l| order.iter().position(|o| o == l)).map(|i| i as i64).unwrap_or(-1);
                let candidates: Vec<String> = waiting.iter().filter(|r| Self::config_for(&s, r).is_some_and(|c| Self::uses_own_devices(&c["lanes"]))).cloned().collect();
                holder = candidates.iter().find(|r| order.iter().position(|o| o == *r).map(|i| i as i64).unwrap_or(-1) > last).cloned().or_else(|| candidates.first().cloned());
            }
            if let Some(h) = &holder {
                s.status["lastLocal"] = json!(h);
            }
            holder
        };
        let wanting: Vec<String> = active_roots.iter().chain(waiting.iter()).cloned().collect();
        let plan = plan_lanes(&configs, &wanting, local.as_deref(), &devices, &priorities);
        for root in active_roots.iter().filter(|r| !finishing.contains(r)) {
            let entry = self.lock().status["active"][root.as_str()].clone();
            if held_only && entry["pausedForDevices"] != true {
                continue;
            }
            let id = entry["jobId"].as_str().unwrap_or("").to_string();
            let lanes = plan.get(root).cloned().unwrap_or_default();
            if lanes.is_empty() {
                let taken = {
                    // (why, for pause_reason: one of its devices is there, so another vehicle has it)
                    let mut s = self.lock();
                    let taken = Self::config_for(&s, root).is_some_and(|c| {
                        c["lanes"].as_array().into_iter().flatten().filter_map(|l| l["device"].as_str()).any(|d| there.iter().any(|t| t == d || (is_node_device(d) && node_key_of(t) == node_key_of(d))))
                    });
                    s.devices_taken.retain(|x| *x != id);
                    if taken {
                        s.devices_taken.push(id.clone());
                    }
                    if entry["pausedForDevices"] == true {
                        s.resume_errors.remove(&id);
                    }
                    taken
                };
                // (a job the person paused, or is pausing, stays theirs: a device hold would resume
                // it once the device came back, and its run would carry on unasked)
                let user_paused = || {
                    if self.is_owner_paused(&id) {
                        return true;
                    }
                    if entry["pausedForWindow"] == true {
                        return false;
                    }
                    let live = self.o.service.live_jobs().and_then(|l| l.into_iter().find(|j| j["id"] == id.as_str()));
                    match live {
                        Some(j) => j["state"] == "paused" || j["pauseRequested"] == true,
                        None => self.o.service.head(&id).is_ok_and(|j| j["state"] == "paused"),
                    }
                };
                if entry["pausedForDevices"] != true && !user_paused() {
                    let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
                    self.o.rests.pausing(&id, Some(if taken { "vehicle" } else { "devices" }));
                    if !self.is_owner_paused(&id) && self.o.service.pause(&id).is_ok() {
                        self.set_entry(root, "pausedForDevices", true);
                    }
                    drop(_ctl);
                    self.save_state();
                    self.changed();
                }
                continue;
            }
            let lanes = Value::Array(lanes);
            if entry["lanes"].to_string() != lanes.to_string() {
                if self.o.service.set_lanes(&id, &lanes).is_ok() {
                    self.set_entry(root, "lanes", lanes.clone());
                }
                self.changed();
            }
            let entry = self.lock().status["active"][root.as_str()].clone();
            if entry["pausedForDevices"] == true {
                // (the devices are back after the window closed: the window holds it now, and
                // resumes it when it opens; a catch-up run ignores the window)
                let open = { let s = self.lock(); s.window_open || Self::in_catch_up(&s, root) };
                if entry["pausedForWindow"] != true && !open {
                    {
                        let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
                        // (a job the person paused meanwhile is theirs: the hold just ends)
                        if !self.is_owner_paused(&id) {
                            self.set_entry(root, "pausedForWindow", true);
                        }
                        self.set_entry(root, "pausedForDevices", false);
                    }
                    self.save_state();
                    self.changed();
                    continue;
                }
                // (a resume that fails is tried again at the next tick)
                if entry["pausedForWindow"] != true {
                    if let Err(e) = self.resume_job(&id, "devices") {
                        self.lock().status["error"] = json!(e);
                        continue;
                    }
                }
                self.set_entry(root, "pausedForDevices", false);
                self.save_state();
                self.changed();
            }
        }
        if active_roots.is_empty() && !waiting.is_empty() && waiting.iter().all(|r| plan.get(r).is_none_or(Vec::is_empty)) {
            *self.in_the_way.lock().unwrap_or_else(|p| p.into_inner()) = Some(json!({ "why": "devices", "sourceRoots": waiting }));
        }
        for root in &waiting {
            let Some(lanes) = plan.get(root).filter(|l| !l.is_empty()) else { continue };
            let (enabled, config) = {
                let s = self.lock();
                (s.settings["enabled"] == true, Self::config_for(&s, root))
            };
            // (a folder taken out while the lanes were planned starts nothing)
            let (true, Some(mut c)) = (enabled, config) else { continue };
            let lanes = Value::Array(lanes.clone());
            c["concurrency"] = json!(lanes_total(&lanes));
            c["lanes"] = lanes;
            self.start_job(root, &c);
        }
        Ok(())
    }

    /// A vehicle's folder moved from `old` to `new`: its settings go with it, unless the new
    /// folder has its own. True: dealt with (also when there is nothing to move); false: later
    /// (a job still runs on the old folder, or the settings could not be saved).
    fn move_source(&self, old: &str, new: &str) -> bool {
        let moved = |c: &Value| -> Value {
            let mut c = c.clone();
            if c["sourceRoot"] == old {
                c["sourceRoot"] = json!(new);
            }
            c
        };
        let config = {
            let mut s = self.lock();
            let configs = s.settings["configs"].as_array().cloned().unwrap_or_default();
            let of = |list: &[Value], r: &str| list.iter().find(|c| c["sourceRoot"] == r).cloned();
            if of(&configs, new).is_some() || of(&s.saved, new).is_some() {
                return true;
            }
            let Some(had) = of(&configs, old).or_else(|| of(&s.saved, old)) else { return true };
            if s.status["active"].get(old).is_some() {
                return false;
            }
            // (a separate folder may not overlap the footage: such settings stay for the owner)
            if had["destinationRoot"].as_str().is_some_and(|d| Path::new(d).starts_with(new) || Path::new(new).starts_with(d)) {
                return true;
            }
            if of(&configs, old).is_some() {
                let mut settings = s.settings.clone();
                settings["configs"] = Value::Array(configs.iter().map(moved).collect());
                if self.write_json(SETTINGS_FILE, &settings).is_err() {
                    return false;
                }
                s.settings = settings;
            }
            if of(&s.saved, old).is_some() {
                let saved: Vec<Value> = s.saved.iter().map(moved).collect();
                if self.write_json(SAVED_FILE, &Value::Array(saved.clone())).is_err() {
                    return false;
                }
                s.saved = saved;
            }
            if let Some(m) = s.status["sources"].as_object_mut() {
                m.shift_remove(old);
            }
            Self::config_for(&s, new)
        };
        if let Some(c) = &config {
            self.load_index(c);
        }
        super::say::info(format!("[CONVERTER] The encoding settings of {old:?} now go with the vehicle's new folder {new:?}"));
        self.changed();
        true
    }

    fn tick_once(&self) -> Result<(), String> {
        if let Some(f) = &self.o.moved_folders {
            f(&|old: &str, new: &str| self.move_source(old, new));
        }
        if self.unsaved.load(Ordering::SeqCst) {
            self.save_state();
        }
        let speed_waiting = self.speed_tick();
        let time = (self.o.now)();
        let inside = self.inside_window_at(time);
        if inside {
            let let_run = std::mem::take(&mut self.lock().let_run);
            if !let_run.is_empty() {
                self.save_state();
            }
        }
        self.lock().window_open = inside;
        self.forget_ended_owner_pauses();
        let benchmarking = (self.o.benchmarking)();
        self.hold_manual_jobs(inside, benchmarking);
        self.follow_active_jobs(inside, benchmarking)?;
        if speed_waiting {
            // (a speed test waits for running jobs to pause; a job held only for its devices
            // is resumed first when they are back, or the test would wait on it for good)
            let held = self.lock().status["active"].as_object().is_some_and(|a| a.values().any(|e| e["pausedForDevices"] == true));
            if held && self.lock().settings["enabled"] == true && !(self.o.is_busy)() {
                self.allocate_lanes(Some(&[]), true)?;
            }
            return Ok(());
        }
        if self.lock().settings["enabled"] != true {
            return Ok(());
        }
        self.put_aside_cancelled();
        self.retry_stranded(time);
        if !inside {
            let off_peak = self.lock().settings["window"]["follow"] == "off-peak";
            self.set_blocked(Some(json!({ "why": if off_peak { "off-peak" } else { "window" } })));
            return self.catch_up_outside();
        }
        if (self.o.is_busy)() {
            self.set_blocked(Some(self.busy_with()));
            return Ok(());
        }
        let mut opened = false;
        // (nothing in the way of the check now; "devices" stands until allocate() has looked)
        if self.lock().status.get("blocked").is_some_and(|b| b["why"] != "devices") {
            self.set_blocked(None);
        }
        let round_left = {
            let mut s = self.lock();
            let catching = Self::catching(&s);
            let known: Vec<String> = s.settings["configs"].as_array().cloned().unwrap_or_default().iter().filter_map(|c| c["sourceRoot"].as_str().map(str::to_string)).collect();
            let round: Vec<Value> = s.status["round"].as_array().unwrap().iter().filter(|r| r.as_str().is_some_and(|x| known.iter().any(|k| k == x))).cloned().collect();
            s.status["round"] = Value::Array(round);
            let stale: Vec<String> = s.status["pending"].as_object().unwrap().keys().filter(|r| !known.contains(r)).cloned().collect();
            for r in stale {
                s.status["pending"].as_object_mut().unwrap().shift_remove(&r);
            }
            let due = s.status["nextCheckAt"].as_i64().map_or(true, |n| time >= n);
            match calendar_of(&s.settings) {
                // a calendar check is due even while a job's next part waits in the round
                Some(cal) if due => {
                    let mut round = s.status["round"].as_array().cloned().unwrap_or_default();
                    for r in &known {
                        if !round.iter().any(|x| x == r.as_str()) {
                            round.push(json!(r));
                        }
                    }
                    s.status["round"] = Value::Array(round);
                    s.status["nextCheckAt"] = json!(super::schedule::next_after(&cal, time));
                    s.status["lastCheckAt"] = json!(time);
                    s.round_at = Some(time);
                    Self::open_round(&mut s, time);
                    opened = true;
                }
                Some(_) => {}
                // (vehicles queued for their catch-up run don't hold up a due check of the rest)
                None if s.status["round"].as_array().unwrap().iter().all(|r| catching.iter().any(|c| r == c.as_str())) && due => {
                    s.status["round"] = json!(known);
                    s.status["nextCheckAt"] = json!(time + s.settings["intervalMinutes"].as_i64().unwrap_or(60) * 60_000);
                }
                None => {}
            }
            !s.status["round"].as_array().unwrap().is_empty()
        };
        if opened {
            self.save_state();
        }
        if round_left {
            self.sweep_round(None);
        }
        {
            let mut s = self.lock();
            if s.status["nextCheckAt"].is_null() {
                let now = (self.o.now)();
                let n = match calendar_of(&s.settings) {
                    Some(cal) => super::schedule::next_after(&cal, now),
                    None => now + s.settings["intervalMinutes"].as_i64().unwrap_or(60) * 60_000,
                };
                s.status["nextCheckAt"] = json!(n);
            }
        }
        *self.in_the_way.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let allocated = self.allocate(None);
        let why = self.in_the_way.lock().unwrap_or_else(|p| p.into_inner()).take();
        self.set_blocked(why);
        self.note_round_done();
        allocated
    }

    /// Back off from the time a check, job or start fails, not from its dispatch: a long job
    /// may fail after the previous retry deadline. A completed batch or the run's end resets it.
    fn defer_catch_up(&self, s: &mut Inner, root: &str) {
        const FIRST: i64 = 15 * 60_000;
        const MOST: i64 = 6 * 60 * 60_000;
        if !Self::in_catch_up(s, root) {
            return;
        }
        let wait = s.catch_up_retry.get(root).map_or(FIRST, |[_, wait]| (*wait * 2).min(MOST));
        s.catch_up_retry.insert(root.to_string(), [(self.o.now)() + wait, wait]);
    }

    /// Retry failed catch-up work independently of the window or schedule. Active jobs
    /// (including user pauses), queued checks and pending starts already have work to follow.
    fn retry_stranded(&self, now: i64) {
        let mut s = self.lock();
        let catching = Self::catching(&s);
        s.catch_up_retry.retain(|r, _| catching.contains(r));
        for root in catching {
            let stranded = s.status["active"].get(&root).is_none()
                && !s.status["round"].as_array().unwrap().iter().any(|r| r == root.as_str())
                && s.status["pending"][&root].as_f64().unwrap_or(0.0) <= 0.0;
            if stranded && s.catch_up_retry.get(&root).is_some_and(|[at, _]| now >= *at) {
                s.status["round"].as_array_mut().unwrap().push(json!(root));
            }
        }
    }

    /// Outside the window only the vehicles in their catch-up run are checked and given jobs;
    /// the rest of the round waits for the window, and no scheduled check starts.
    fn catch_up_outside(&self) -> Result<(), String> {
        let catching = Self::catching(&self.lock());
        if catching.is_empty() || (self.o.is_busy)() {
            return Ok(());
        }
        let queued = self.lock().status["round"].as_array().unwrap().iter().any(|r| catching.iter().any(|c| r == c.as_str()));
        if queued {
            self.sweep_round(Some(&catching));
        }
        let allocated = self.allocate(Some(&catching));
        self.note_round_done();
        allocated
    }

    /// A calendar round has begun (a check, or a job's next part): until its jobs are done
    /// the saved nextCheckAt is `at`, already passed.
    fn under_way(s: &Inner) -> bool {
        ["round", "pending", "active"].iter().any(|k| s.status[*k].as_array().map_or_else(|| !s.status[*k].as_object().unwrap().is_empty(), |a| !a.is_empty()))
    }

    fn open_round(s: &mut Inner, at: i64) {
        s.round_open = true;
        s.calendar[1] = json!(at);
    }

    /// A calendar round is over once every vehicle it found clips for has had its jobs,
    /// next parts included: its check times are saved then. (A restart before that
    /// checks again at once; the index makes that cheap.)
    fn note_round_done(&self) {
        {
            let mut s = self.lock();
            let waiting = Self::under_way(&s);
            if !s.round_open || waiting || calendar_of(&s.settings).is_none() {
                return;
            }
            s.round_open = false;
            if let Some(at) = s.round_at.take() {
                s.calendar[0] = json!(at);
            }
            s.calendar[1] = s.status["nextCheckAt"].clone();
        }
        self.save_state();
    }

    /// tick(): one at a time; a caller while one runs waits for it
    pub fn tick(&self) {
        let guard = match self.ticking.try_lock() {
            Ok(g) => g,
            Err(_) => {
                let _wait = self.ticking.lock();
                return;
            }
        };
        self.tick_held();
        drop(guard);
    }

    /// One tick, the caller holding `ticking`
    fn tick_held(&self) {
        if let Err(e) = self.tick_once() {
            self.lock().status["error"] = json!(e);
        }
        self.tell_paused();
    }

    /// a tick of its own, after the one running now (if any) has ended
    fn tick_after_any(&self) {
        let guard = self.ticking.lock().unwrap_or_else(|p| p.into_inner());
        self.tick_held();
        drop(guard);
    }

    /// jobEnded(jobId): one of its jobs reached its end; its timer ticks now (the next job
    /// starts without waiting for the interval). Without its own timer (tests): nothing.
    pub fn job_ended(&self, id: &str) {
        if !self.o.timer {
            return;
        }
        let ours = self.lock().status["active"].as_object().is_some_and(|m| m.values().any(|e| e["jobId"] == id));
        if !ours {
            return;
        }
        *self.wake.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.wake.1.notify_all();
    }

    fn tick_soon(self: &Arc<Self>) {
        // (without its own timer, as in tests: at once)
        if !self.o.timer {
            self.tick();
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || me.tick());
    }

    /// The vehicles' saved (not automatic) settings: kept on disk first, then used, so a write
    /// that fails changes nothing and is answered as an error.
    fn write_saved(&self, list: Vec<Value>) -> Result<(), String> {
        let mut s = self.lock();
        let automatic: Vec<String> = s.settings["configs"].as_array().cloned().unwrap_or_default().iter().filter_map(|c| c["sourceRoot"].as_str().map(str::to_string)).collect();
        let next: Vec<Value> = normalize_configs(&json!({ "configs": list })).into_iter().filter(|c| !automatic.iter().any(|a| c["sourceRoot"] == a.as_str())).collect();
        if Value::Array(next.clone()).to_string() == Value::Array(s.saved.clone()).to_string() {
            return Ok(());
        }
        self.write_json(SAVED_FILE, &Value::Array(next.clone())).map_err(|e| super::owned::code_of(&e).to_string())?;
        s.saved = next;
        Ok(())
    }

    /// Read once before reconciling jobs. A missing file is normal on first use.
    /// An unreadable one could contain a person's Pause, including for a manual job.
    pub fn start_standalone(self: &Arc<Self>) -> Value {
        // Without recovery workers, park unexplained pauses if the state was damaged.
        let state = match self.read_saved(STATE_FILE) {
            Ok(Some(v)) if v.is_object() => v,
            Ok(None) => json!({}),
            _ => json!({"pausesUnknown":true}),
        };
        self.start_with_state(&state)
    }

    pub(crate) fn startup_state(&self) -> CResult<Value> {
        let bytes = match std::fs::read(self.o.directory.join(STATE_FILE)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
            Err(e) => return Err(e.into()),
        };
        let invalid = || CError::new("INVALID_AUTO_STATE", "Could not read the saved conversion pauses");
        let state: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if !state.is_object() || state.get("ownerPausedJobIds").is_some_and(|ids| {
            ids.as_array().is_none_or(|ids| ids.iter().any(|id| id.as_str().is_none_or(str::is_empty)))
        }) {
            return Err(invalid());
        }
        Ok(state)
    }

    /// The saved settings, the automatic jobs still running when the app closed, the ticks.
    pub(crate) fn start_with_state(self: &Arc<Self>, st: &Value) -> Value {
        self.load_speed();
        if let Some(stored) = self.read_json(SETTINGS_FILE) {
            let stored = self.repair_legacy_device_settings(SETTINGS_FILE, stored);
            let n = normalize_settings(&stored).unwrap_or_else(|_| default_settings());
            self.lock().settings = n;
        }
        let saved = self.read_json(SAVED_FILE).map(|v| self.repair_legacy_device_settings(SAVED_FILE, v)).and_then(|v| v.as_array().map(|_| normalize_configs(&json!({ "configs": v })))).unwrap_or_default();
        for c in &saved { self.note_speed_settings(c, false); }
        self.lock().saved = saved;
        let configs = self.lock().settings["configs"].as_array().cloned().unwrap_or_default();
        for c in &configs {
            self.note_speed_settings(c, false);
            self.load_index(c);
        }
        let mut parked: Vec<Value> = vec![];
        // the jobs whose pause was still waiting for the clips in hand: a power cut lost it
        let mut lost: Vec<String> = vec![];
        // (a file that cannot be used held the owner's pauses: which jobs they paused is not known)
        let known = st["pausesUnknown"] != true;
        let of_owner = st["ownerPausedJobIds"].as_array().cloned().unwrap_or_default();
        let listed = self.o.service.list_summaries();
        let resting: Vec<Value> = listed.iter().flatten().filter(|j| j["state"] == "paused" || j["state"] == "paused_network").cloned().collect();
        {
            let mut s = self.lock();
            s.listed = listed.is_ok();
            s.all_unsure = !known && listed.is_err();
            if listed.is_err() {
                // (kept for a start that can list them)
                s.owner_paused = of_owner.iter().filter_map(|id| id.as_str().map(str::to_string)).collect();
                s.unsure = st["pauseUnknownJobIds"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_string)).collect();
            }
        }
        if let Ok(jobs) = listed {
            let at_rest = |j: &Value| j["state"] == "paused" && !super::jobstore::normalize::truthy(&j["recovery"]);
            parked = jobs.iter().filter(|j| j["config"]["autoConvert"] != true && at_rest(j)).map(|j| j["id"].clone()).collect();
            let going = |j: &&Value| !terminal(&j["state"]) && j["id"].is_string();
            let mut theirs: Vec<String> = jobs.iter().filter(going).filter(|j| of_owner.contains(&j["id"])).filter_map(|j| j["id"].as_str().map(str::to_string)).collect();
            // (one whose file cannot be read now is not in the list, and still theirs)
            for id in of_owner.iter().filter(|id| !jobs.iter().any(|j| j["id"] == **id)).filter_map(Value::as_str) {
                if self.o.service.get(id).is_err_and(|e| !e.is("JOB_NOT_FOUND")) {
                    theirs.push(id.to_string());
                }
            }
            {
                let mut s = self.lock();
                s.owner_paused = theirs;
                s.unsure = jobs.iter().filter(|j| j["state"] == "paused" && (!known || st["pauseUnknownJobIds"].as_array().is_some_and(|a| a.contains(&j["id"])))).filter_map(|j| j["id"].as_str().map(str::to_string)).collect();
            }
            let held = [&st["ownerPausedJobIds"], &st["pausedForDevicesJobIds"], &st["heldManual"]];
            lost = jobs.iter().filter(going).filter(|j| !at_rest(j) && held.iter().any(|l| l.as_array().is_some_and(|l| l.contains(&j["id"])))).filter_map(|j| j["id"].as_str().map(str::to_string)).collect();
            let mut paused: Vec<Value> = st["pausedForWindowJobIds"].as_array().cloned().unwrap_or_default();
            if super::jobstore::normalize::truthy(&st["pausedForWindowJobId"]) {
                paused.push(st["pausedForWindowJobId"].clone());
            }
            let for_devices = st["pausedForDevicesJobIds"].as_array().cloned().unwrap_or_default();
            let kept: Vec<&str> = configs.iter().filter_map(|c| c["sourceRoot"].as_str()).collect();
            for running in jobs {
                if running["config"]["autoConvert"] != true || terminal(&running["state"]) || !running["config"]["sourceRoot"].is_string() {
                    continue;
                }
                self.load_index(&running["config"]);
                let theirs = of_owner.contains(&running["id"]);
                let root = running["config"]["sourceRoot"].as_str().unwrap().to_string();
                // a folder taken out of automatic conversion before a restart: the pause asked for
                // then lived in memory only, so its job is paused again rather than run on
                let id = running["id"].as_str().unwrap_or("");
                // (a job interrupted mid-run is listed paused with its recovery: it runs on next)
                let will_run = RUNNING_STATES.contains(&running["state"].as_str().unwrap_or(""))
                    || running.get("recovery").is_some_and(super::jobstore::normalize::truthy);
                if !kept.contains(&root.as_str()) && will_run {
                    match self.o.service.pause(id) {
                        Ok(_) => super::service::log_line(format!("[CONVERTER] Automatic conversion is off for {root:?}: its job {id} stays paused after the restart")),
                        Err(e) => super::service::log_line(format!("[CONVERTER] Automatic conversion is off for {root:?}, but its job {id} could not be paused: {}", code_of(&e))),
                    }
                }
                self.lock().status["active"][&root] = json!({
                    "jobId": running["id"], "lanes": running["config"].get("lanes").cloned().unwrap_or(Value::Null),
                    "pausedForWindow": !theirs && running["state"] == "paused" && paused.contains(&running["id"]),
                    // (also one not paused yet: its pause is asked again below)
                    "pausedForDevices": !theirs && for_devices.contains(&running["id"])
                });
            }
            self.changed();
        }
        // (asked again here, before the jobs go on and before the owner can press Resume)
        for id in &lost {
            let _ = self.o.service.pause(id);
        }
        let ids = |v: &Value| v.as_array().cloned().unwrap_or_default().into_iter().filter(Value::is_string).take(64).collect::<Vec<_>>();
        {
            let mut s = self.lock();
            for id in st["ownerPausedJobIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !s.owner_marks.contains_key(id) {
                    s.owner_epoch += 1;
                    let e = s.owner_epoch;
                    s.owner_marks.insert(id.to_string(), e);
                    if !s.owner_paused.contains(&id.to_string()) { s.owner_paused.push(id.to_string()); }
                }
            }
            for k in ["heldManual", "handledManual"] {
                let mut list: Vec<Value> = s.status[k].as_array().cloned().unwrap_or_default();
                for id in ids(&st[k]) {
                    if !list.contains(&id) {
                        list.push(id);
                    }
                }
                s.status[k] = Value::Array(list);
            }
            // catch-up runs go on where they were: a vehicle without its job is checked at once
            if catch_up_on(&s.settings) && s.settings["enabled"] == true {
                let known: Vec<String> = s.settings["configs"].as_array().cloned().unwrap_or_default().iter().filter_map(|c| c["sourceRoot"].as_str().map(str::to_string)).collect();
                for (root, e) in st["catchUp"].as_object().into_iter().flatten() {
                    if let Some(since) = e["since"].as_i64().filter(|_| known.contains(root)) {
                        Self::start_catch_up(&mut s, root, since);
                    }
                }
                Self::queue_catch_up(&mut s);
            }
            // (turned off, nothing is due: turning it back on waits for the next scheduled time)
            if let Some(cal) = calendar_of(&s.settings).filter(|_| s.settings["enabled"] == true) {
                let now = (self.o.now)();
                // times saved for another schedule (a save whose state.json write failed) don't count
                let ours = st.get("schedule").is_none_or(|x| *x == cal);
                let time = |k: &str| st[k].as_i64().filter(|_| ours);
                let (last, next) = (time("lastCheckAt"), time("nextCheckAt"));
                // one check for whatever was missed while the server was off, never one per missed time
                let missed = match (next, last) {
                    (Some(n), _) => n <= now,
                    (None, Some(l)) => super::schedule::missed(&cal, l, now),
                    (None, None) => false,
                };
                let upcoming = match next {
                    Some(n) if n > now => n,
                    _ => super::schedule::next_after(&cal, now),
                };
                // (a missed check stays saved as due until its round's jobs are done)
                let saved_next = if missed { next.map(Value::from).unwrap_or(Value::Null) } else { json!(upcoming) };
                s.calendar = [last.map(Value::from).unwrap_or(Value::Null), saved_next];
                s.status["lastCheckAt"] = s.calendar[0].clone();
                s.status["nextCheckAt"] = json!(if missed { now } else { upcoming });
                s.round_open = missed;
            }
            for id in ids(&st["ownerResumedJobIds"]) {
                let id = id.as_str().unwrap_or("").to_string();
                if !s.let_run.contains(&id) {
                    s.let_run.push(id);
                }
            }
            s.owner_cancelled = ids(&st["ownerCancelled"]).iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
            // (held outside the hours by an earlier version, which then lost it from the held ones:
            // held again, so it resumes when the hours start)
            let mut held = s.status["heldManual"].as_array().cloned().unwrap_or_default();
            for id in s.status["handledManual"].as_array().into_iter().flatten() {
                if parked.contains(id) && !held.contains(id) && !of_owner.contains(id) && !s.let_run.iter().any(|x| id == x.as_str()) {
                    held.push(id.clone());
                }
            }
            s.status["heldManual"] = Value::Array(held);
        }
        if !known {
            self.save_state();
        }
        for j in &resting {
            if let (Some(id), Some(why)) = (j["id"].as_str(), self.rest_reason(j)) {
                self.o.rests.stays(id, &j["config"], &why);
            }
        }
        if self.o.timer && self.lock().timer.is_none() {
            let stop = Arc::new(AtomicBool::new(false));
            self.lock().timer = Some(stop.clone());
            let me = Arc::downgrade(self);
            let every = Duration::from_millis(self.o.tick_ms);
            let wake = self.wake.clone();
            std::thread::spawn(move || loop {
                let woken = {
                    let mut w = wake.0.lock().unwrap_or_else(|p| p.into_inner());
                    w = wake.1.wait_timeout_while(w, every, |woken| !*woken).unwrap_or_else(|p| p.into_inner()).0;
                    std::mem::take(&mut *w)
                };
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                match me.upgrade() {
                    // (woken: a tick already running may have looked before the job ended, so
                    // this one waits for it and then looks again)
                    Some(a) if woken => a.tick_after_any(),
                    Some(a) => a.tick(),
                    None => return,
                }
            });
        }
        self.tick_soon();
        self.get_state()
    }

    /// A folder taken out of automatic conversion (or the switch turned off) stops being
    /// converted now: its running automatic job is paused, never left working on clips the
    /// setup no longer asks for. Resume or Cancel stay with the person.
    fn pause_removed_runs(&self, before: &Value, after: &Value) {
        let roots = |v: &Value| -> Vec<String> { v["configs"].as_array().into_iter().flatten().filter_map(|c| c["sourceRoot"].as_str().map(str::to_string)).collect() };
        let kept = roots(after);
        let removed: Vec<String> = roots(before).into_iter().filter(|r| !kept.contains(r)).collect();
        if removed.is_empty() {
            return;
        }
        // (their runs stay listed until they end; `follow_active_jobs` never resumes them)
        let tracked: Vec<String> = {
            let s = self.lock();
            removed.iter().filter_map(|r| s.status["active"].get(r).and_then(|e| e["jobId"].as_str()).map(str::to_string)).collect()
        };
        // (the live job list has the folder and the automatic flag at the top; the stored list
        // has them in the config)
        let field = |job: &Value, k: &str| job.get(k).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| job["config"][k].clone());
        let jobs = self.o.service.live_jobs().unwrap_or_else(|| self.o.service.list().unwrap_or_default());
        for job in jobs {
            let (id, state, root) = (job["id"].as_str().unwrap_or(""), job["state"].as_str().unwrap_or(""), field(&job, "sourceRoot"));
            let root = root.as_str().unwrap_or("");
            let ours = tracked.iter().any(|t| t == id) || (field(&job, "autoConvert") == true && removed.iter().any(|r| r == root));
            // (a job still waiting for its startup recovery runs on once let go)
            let will_run = RUNNING_STATES.contains(&state) || job.get("recovery").is_some_and(super::jobstore::normalize::truthy);
            if !ours || !will_run {
                continue;
            }
            match self.o.service.pause(id) {
                Ok(_) => super::service::log_line(format!("[CONVERTER] Automatic conversion is off for {root:?}: its running job {id} is paused")),
                Err(e) => super::service::log_line(format!("[CONVERTER] Automatic conversion is off for {root:?}, but its job {id} could not be paused: {}", code_of(&e))),
            }
        }
    }

    /// A legacy editor can send a single Quick for the whole folder. Allow it
    /// only where both the saved choice and the old UI allow Quick. A legacy
    /// Replace, or an explicit Full, means Full everywhere. Keep an empty map
    /// in that case so a later legacy save cannot silently undo it.
    pub(super) fn protect_group_verification(&self, config: &mut Map<String, Value>) {
        if config.get("verifyByGroup").is_some() { return; }
        let Some(root) = config.get("sourceRoot").and_then(Value::as_str) else { return };
        let s = self.lock();
        let stored = s.settings["configs"].as_array().into_iter().flatten().chain(&s.saved)
            .find(|c| c["sourceRoot"] == root);
        if let Some(modes) = stored.and_then(|c| c.get("verifyByGroup")) {
            let allowed = if config.get("outputMode").and_then(Value::as_str) == Some("separate")
                && config.get("verifyMode").and_then(Value::as_str) == Some("quick") {
                modes.clone()
            } else {
                json!({})
            };
            config.insert("verifyByGroup".into(), allowed);
            config.insert("verifyMode".into(), json!(super::contracts::DEFAULT_VERIFY_MODE));
        }
    }

    /// configure(next): the shared schedule and window, plus one vehicle's folder
    pub fn configure(self: &Arc<Self>, next: &Value) -> Result<Value, String> {
        self.configure_locked(next, self.settings_edit.lock().unwrap())
    }

    fn configure_locked(self: &Arc<Self>, next: &Value, edit: MutexGuard<'_, ()>) -> Result<Value, String> {
        let mut configs: Vec<Value> = self.lock().settings["configs"].as_array().cloned().unwrap_or_default();
        let mut keep: Option<Value> = None;
        if let Some(a) = next.get("configs").and_then(Value::as_array) {
            configs = a.clone();
        } else if next.get("enabled") == Some(&json!(true)) && next.get("config").is_some_and(is_config) {
            let mut sent = next["config"].as_object().unwrap().clone();
            self.protect_group_verification(&mut sent);
            sent.shift_remove("nodesOff");
            let root = sent["sourceRoot"].clone();
            let off = self.nodes_off_for(&with_valid_lanes(&Value::Object(sent.clone()))["lanes"]).unwrap_or_else(|| {
                configs.iter().find(|c| c["sourceRoot"] == root).and_then(|c| c["nodesOff"].as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
            });
            inherit_keep_recent(&mut sent, configs.iter().find(|c| c["sourceRoot"] == root));
            configs.retain(|c| c["sourceRoot"] != root);
            if !off.is_empty() {
                sent.insert("nodesOff".into(), json!(off));
            }
            configs.push(Value::Object(sent));
        } else if let Some(r) = next.get("removeSource").and_then(Value::as_str) {
            keep = configs.iter().find(|c| c["sourceRoot"] == r).cloned();
            configs.retain(|c| c["sourceRoot"] != r);
        }
        if configs.len() > MAX_SOURCES {
            return Err("TOO_MANY_AUTO_SOURCES".into());
        }
        let mut input = next.as_object().cloned().unwrap_or_default();
        input.insert("configs".into(), Value::Array(configs));
        let stored = self.lock().settings.clone();
        Self::inherit_calendar(&mut input, &stored)?;
        let normalized = normalize_settings(&Value::Object(input))?;
        let (was, calendar) = (calendar_of(&stored), calendar_of(&normalized));
        for c in normalized["configs"].as_array().unwrap() {
            self.load_index(c);
        }
        let (added, entering): (Vec<String>, Vec<String>) = {
            let s = self.lock();
            let before: IndexMap<String, Value> = s.settings["configs"].as_array().cloned().unwrap_or_default().into_iter().map(|c| (c["sourceRoot"].as_str().unwrap_or("").to_string(), c)).collect();
            let root_of = |c: &Value| c["sourceRoot"].as_str().unwrap_or("").to_string();
            let after = normalized["configs"].as_array().unwrap();
            let added = after.iter().filter(|c| before.get(&root_of(c)).map(Value::to_string) != Some(c.to_string())).map(root_of).collect();
            let entering = if catch_up_on(&normalized) { after.iter().filter(|c| more_eligible(before.get(&root_of(c)), c)).map(root_of).collect() } else { vec![] };
            (added, entering)
        };
        // (the schedule and its next check change together: a timer tick in between would
        // otherwise check at once)
        let (new_calendar, catch_up_changed) = {
            let mut s = self.lock();
            self.write_json(SETTINGS_FILE, &normalized).map_err(|e| super::owned::code_of(&e).to_string())?;
            s.settings = normalized.clone();
            let now = (self.o.now)();
            let next = Self::follow_calendar(&mut s, was.as_ref(), calendar.as_ref(), now);
            // a vehicle removed, or the switch turned off, ends its run; one re-added starts another
            let had = s.status.get("catchUp").cloned();
            let on = catch_up_on(&s.settings) && s.settings["enabled"] == true;
            for root in Self::catching(&s) {
                if !on || Self::config_for(&s, &root).is_none() {
                    Self::end_catch_up(&mut s, &root);
                }
            }
            for root in &entering {
                Self::start_catch_up(&mut s, root, now);
            }
            (next, s.status.get("catchUp").cloned() != had)
        };
        // Speed-test labels describe the settings that actually made it to disk.
        for c in normalized["configs"].as_array().unwrap() {
            self.note_speed_settings(c, false);
        }
        self.pause_removed_runs(&stored, &normalized);
        if new_calendar || catch_up_changed {
            self.save_state();
        }
        let saved = self.lock().saved.clone();
        let list = match keep {
            Some(k) => {
                let mut l: Vec<Value> = saved.into_iter().filter(|c| c["sourceRoot"] != k["sourceRoot"]).collect();
                l.push(k);
                l
            }
            None => saved,
        };
        // (its settings saved by the owner start a conversion they cancelled again)
        if next.get("enabled") == Some(&json!(true)) {
            let root = next.get("config").map(|c| c["sourceRoot"].clone()).unwrap_or(Value::Null);
            if let Some(c) = normalized["configs"].as_array().unwrap().iter().find(|c| c["sourceRoot"] == root) {
                self.start_again(c);
            }
        }
        // (the automatic settings are kept either way; the vehicle's saved ones not kept is told)
        let kept = self.write_saved(list);
        // With a calendar schedule a save starts no work by itself: changed vehicles wait for
        // the next scheduled check, except those in their catch-up run, which start now.
        let queued: Vec<String> = if calendar.is_some() {
            let catching = Self::catching(&self.lock());
            added.into_iter().filter(|r| catching.contains(r)).collect()
        } else {
            added
        };
        {
            let mut s = self.lock();
            for r in &queued {
                if !s.status["round"].as_array().unwrap().iter().any(|x| x == r.as_str()) {
                    s.status["round"].as_array_mut().unwrap().push(json!(r));
                }
            }
            if s.settings["enabled"] != true {
                s.status["round"] = json!([]);
                s.status["nextCheckAt"] = Value::Null;
            }
        }
        self.changed();
        drop(edit);
        if calendar.is_none() || !queued.is_empty() {
            self.tick_soon();
        }
        kept?;
        Ok(self.get_state())
    }

    /// The next check after a save: a new calendar schedule (or one turned back on) waits for
    /// its next time; going back to an interval checks on this save's tick. True: the saved
    /// check times changed.
    fn follow_calendar(s: &mut Inner, was: Option<&Value>, calendar: Option<&Value>, now: i64) -> bool {
        if s.settings["enabled"] != true || (was.is_some() && calendar.is_none()) {
            s.round_open = false;
            s.round_at = None;
        }
        if s.settings["enabled"] != true {
            return false;
        }
        let Some(cal) = calendar else {
            if was.is_some() {
                s.status["nextCheckAt"] = Value::Null;
            }
            return false;
        };
        // (work an interval check left under way is the calendar's to finish)
        if was.is_none() && Self::under_way(s) {
            Self::open_round(s, now);
        }
        if was == Some(cal) && !s.status["nextCheckAt"].is_null() {
            return false;
        }
        // (a round still owed, say one waiting for the window after a restart, stays due:
        // it takes the new schedule's next time when it runs)
        if s.round_open && s.status["nextCheckAt"].as_i64().is_some_and(|n| n <= now) {
            return true;
        }
        let n = super::schedule::next_after(cal, now);
        s.status["nextCheckAt"] = json!(n);
        // (a round still waiting for jobs keeps its passed time saved until it has them)
        if !s.round_open {
            s.calendar[1] = json!(n);
        }
        true
    }

    /// Original's page knows neither `schedule` nor `catchUp`. A save without `catchUp` keeps the
    /// stored one. A save without `schedule` keeps the stored calendar schedule when it sends the
    /// interval and window that schedule stores (1440 and its window); otherwise it goes back to
    /// the interval sent. `schedule: null` always clears it.
    fn inherit_calendar(input: &mut Map<String, Value>, stored: &Value) -> Result<(), String> {
        if !input.contains_key("catchUp") {
            if let Some(c) = stored.get("catchUp") {
                input.insert("catchUp".into(), c.clone());
            }
        }
        if input.contains_key("schedule") {
            return Ok(());
        }
        let Some(cal) = calendar_of(stored) else { return Ok(()) };
        let sent = Value::Object(input.clone());
        if interval_of(&sent) == 1440 && normalize_window(&sent)? == stored["window"] {
            input.insert("schedule".into(), cal);
        }
        Ok(())
    }



    /// A Pause from a page: recorded as the person's before the job is paused, between two
    /// ticks, so a tick deciding to resume it never runs in between. If saving fails,
    /// keep the live hold but report the error so the person can retry.
    pub fn owner_pause<T>(&self, id: &str, pause: impl FnOnce() -> SResult<T>) -> SResult<T> {
        let r = {
            let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
            let had = self.is_owner_paused(id);
            self.record_owner_pause(id);
            let r = pause();
            if r.is_ok() {
                // (the automatic holds on it end only once it really is the person's pause, and
                // before anything else may decide about it)
                self.clear_holds(id);
            } else if !had {
                let mut s = self.lock();
                s.owner_paused.retain(|x| x != id);
                s.owner_marks.remove(id);
                s.owner_epoch += 1;
            }
            r
        };
        if r.is_ok() {
            let saved = self.persist_state();
            self.changed();
            saved?;
        }
        r
    }

    /// A job the person paused that has ended, or is gone (also after a restart), is no
    /// longer theirs to keep paused. (Only with the live list: a stored list is not read here.)
    fn forget_ended_owner_pauses(&self) {
        // (only records that were there before the list was read: a job paused, or retried and
        // paused, while it is read keeps its new record)
        let (before, epoch) = { let s = self.lock(); (s.owner_paused.clone(), s.owner_epoch) };
        if before.is_empty() {
            return;
        }
        // (every job on disk, not only those loaded now: after a restart a paused job may
        // not be loaded yet, and its record stays)
        let Ok(jobs) = self.o.service.list_summaries() else { return };
        let live: Vec<String> = jobs.iter().filter(|j| !terminal(&j["state"])).filter_map(|j| j["id"].as_str().map(str::to_string)).collect();
        let removed = {
            let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
            let mut s = self.lock();
            // (changed meanwhile, a retried job paused again among them: the next tick decides)
            if s.owner_epoch != epoch {
                return;
            }
            let n = s.owner_paused.len();
            s.owner_paused.retain(|id| live.contains(id) || !before.contains(id));
            let kept = s.owner_paused.clone();
            s.owner_marks.retain(|id, _| kept.contains(id));
            let removed = n != s.owner_paused.len();
            if removed {
                s.owner_epoch += 1;
            }
            removed
        };
        if removed {
            self.save_state();
        }
    }

    /// A job that ended, was cancelled, discarded or started again: no longer the person's
    /// paused job.
    pub fn clear_owner_paused(&self, id: &str) {
        let mark = self.owner_mark(id);
        self.clear_owner_paused_since(id, mark);
    }

    /// Runs a page's operation on the job (Resume, a retry) with the record read just before
    /// it, both under job_control: a Pause cannot slip in between and be taken for the old one.
    /// The caller clears with the returned mark.
    pub fn owner_guarded<T, E>(&self, id: &str, op: impl FnOnce() -> Result<T, E>) -> (Result<T, E>, Option<u64>) {
        let _ctl = self.job_control.lock().unwrap_or_else(|p| p.into_inner());
        let mark = self.owner_mark(id);
        (op(), mark)
    }

    /// The record of the person's pause as it was before an operation on the job (None: none)
    pub fn owner_mark(&self, id: &str) -> Option<u64> {
        self.lock().owner_marks.get(id).copied()
    }

    /// Clears the record only if it is still the one read before the operation (a Pause that
    /// came in meanwhile is newer, and stays)
    pub fn clear_owner_paused_since(&self, id: &str, mark: Option<u64>) {
        if self.take_owner_record(id, mark) {
            self.save_state();
        }
    }

    fn take_owner_record(&self, id: &str, mark: Option<u64>) -> bool {
        let mut s = self.lock();
        if s.owner_marks.get(id).copied() != mark {
            return false;
        }
        let before = s.owner_paused.len();
        s.owner_paused.retain(|x| x != id);
        s.owner_marks.remove(id);
        s.owner_epoch += 1;
        before != s.owner_paused.len()
    }

    /// The person paused this job from a page: it stays theirs. The automatic holds on it
    /// end (none of them may resume it), until the person resumes it.
    pub fn owner_paused_job(&self, id: &str) {
        self.record_owner_pause(id);
        self.release_holds(id);
    }

    /// (no cap: ended jobs leave the list each tick, so it holds only live jobs)
    fn record_owner_pause(&self, id: &str) {
        let mut s = self.lock();
        s.owner_epoch += 1;
        let e = s.owner_epoch;
        s.owner_marks.insert(id.to_string(), e);
        if !s.owner_paused.iter().any(|x| x == id) {
            s.owner_paused.push(id.to_string());
        }
    }

    fn release_holds(&self, id: &str) {
        self.clear_holds(id);
        self.save_state();
        self.changed();
    }

    /// (in memory only: the caller saves; run under job_control by a page's Pause)
    fn clear_holds(&self, id: &str) {
        {
            let mut s = self.lock();
            s.let_run.retain(|x| x != id);
            s.unsure.retain(|x| x != id);
            s.resume_errors.remove(id);
            let roots: Vec<String> = s.status["active"].as_object().into_iter().flatten().filter(|(_, e)| e["jobId"] == id).map(|(r, _)| r.clone()).collect();
            for r in roots {
                for k in ["pausedForWindow", "pausedForDevices"] {
                    s.status["active"][r.as_str()][k] = json!(false);
                }
            }
            let held: Vec<Value> = s.status["heldManual"].as_array().cloned().unwrap_or_default().into_iter().filter(|x| x != id).collect();
            s.status["heldManual"] = Value::Array(held);
        }
    }

    /// The owner pauses a job (said before the job service does it, so nothing here resumes it
    /// meanwhile). True: noted now (pause_refused takes it back).
    pub fn owner_pauses(&self, id: &str) -> bool {
        let mut s = self.lock();
        if s.owner_paused.iter().any(|x| x == id) {
            return false;
        }
        s.owner_paused.push(id.to_string());
        drop(s);
        self.o.rests.pausing(id, None);
        true
    }

    /// The Pause that owner_pauses noted did not work.
    pub fn pause_refused(&self, id: &str) {
        self.lock().owner_paused.retain(|x| x != id);
    }

    /// The owner starts a finished job's failed clips again: a Pause from before its end is over.
    pub fn forget_pause(&self, id: &str) {
        if self.is_owner_paused(id) {
            self.pause_refused(id);
            self.save_state();
        }
    }

    /// A job the owner paused: it is theirs to resume, also when it was held for the hours or
    /// because its devices were away, or goes on with the clips in hand while those end.
    pub fn owner_paused(&self, id: &str) {
        self.owner_pauses(id);
        {
            let mut s = self.lock();
            if let Some(root) = Self::root_of(&s, id) {
                s.status["active"][root.as_str()]["pausedForDevices"] = json!(false);
                s.status["active"][root.as_str()]["pausedForWindow"] = json!(false);
            }
            let held: Vec<Value> = s.status["heldManual"].as_array().into_iter().flatten().filter(|x| *x != id).cloned().collect();
            s.status["heldManual"] = Value::Array(held);
            s.let_run.retain(|x| x != id);
            s.unsure.retain(|x| x != id);
            s.resume_errors.remove(id);
        }
        self.save_state();
        self.changed();
    }

    /// The owner cancels an automatic job (said before the job service does it): its clips do not
    /// start again by themselves. True: noted now (cancel_refused takes it back).
    pub fn owner_cancels(&self, id: &str) -> bool {
        {
            let mut s = self.lock();
            let Some(root) = Self::root_of(&s, id) else { return false };
            if s.owner_cancelled.contains(&root) {
                return false;
            }
            s.owner_cancelled.push(root);
        }
        self.save_state();
        true
    }

    /// The Cancel that owner_cancels noted did not work: the job goes on.
    pub fn cancel_refused(&self, id: &str) {
        {
            let mut s = self.lock();
            let Some(root) = Self::root_of(&s, id) else { return };
            s.owner_cancelled.retain(|r| *r != root);
        }
        self.save_state();
    }

    /// the vehicle's folder of one of its active jobs
    fn root_of(s: &Inner, id: &str) -> Option<String> {
        s.status["active"].as_object().and_then(|m| m.iter().find(|(_, e)| e["jobId"] == id).map(|(r, _)| r.clone()))
    }

    /// ownerResumed(jobId): a job the owner resumed outside the hours runs on until they start
    pub fn owner_resumed(&self, id: &str) {
        self.owner_resumed_since(id, self.owner_mark(id));
    }

    pub fn owner_resumed_since(&self, id: &str, mark: Option<u64>) {
        self.o.rests.goes_on(id, "owner");
        let held_back = {
            let s = self.lock();
            s.status["heldManual"].as_array().is_some_and(|a| a.iter().any(|x| x == id)) || Self::root_of(&s, id).is_some_and(|r| s.status["active"][r.as_str()]["pausedForWindow"] == true)
        };
        let inside = !held_back && self.inside_window_at((self.o.now)());
        let automatic = {
            let mut s = self.lock();
            if s.owner_marks.get(id).copied() != mark { return; }
            s.owner_marks.remove(id);
            s.owner_epoch += 1;
            let theirs = s.owner_paused.iter().chain(&s.unsure).any(|x| x == id);
            s.owner_paused.retain(|x| x != id);
            s.unsure.retain(|x| x != id);
            s.resume_errors.remove(id);
            let list = s.status["heldManual"].as_array().cloned().unwrap_or_default();
            let held = list.iter().any(|x| x == id);
            let root: Option<String> = s.status["active"].as_object().and_then(|m| m.iter().find(|(_, e)| e["jobId"] == id && e["pausedForWindow"] == true).map(|(r, _)| r.clone()));
            if held {
                s.status["heldManual"] = Value::Array(list.into_iter().filter(|x| x != id).collect());
            } else if let Some(r) = &root {
                s.status["active"][r.as_str()]["pausedForWindow"] = json!(false);
            } else if inside {
                drop(s);
                if theirs {
                    self.save_state();
                }
                return;
            } else if Self::root_of(&s, id).is_none() {
                // (one of their own jobs, paused by them before the hours ended: not held now)
                let mut handled = s.status["handledManual"].as_array().cloned().unwrap_or_default();
                if s.settings["holdManual"] != true || handled.iter().any(|x| x == id) {
                    drop(s);
                    if theirs {
                        self.save_state();
                    }
                    return;
                }
                handled.push(json!(id));
                s.status["handledManual"] = Value::Array(handled);
            }
            // Catch-up ignores the hours. The owner's Resume has already
            // run, so it needs neither a window override nor a second Resume.
            let catching = Self::root_of(&s, id).is_some_and(|r| Self::in_catch_up(&s, &r));
            if !catching && !s.let_run.iter().any(|x| x == id) {
                s.let_run.push(id.to_string());
            }
            !held && !catching
        };
        if automatic {
            // (a tick just now may have asked for the pause again)
            let _ = self.resume_job(id, "owner");
        }
        self.save_state();
        self.changed();
    }

    fn replace_config(&self, current: &Value, next: Value) -> Result<(), String> {
        {
            // (kept on disk first: a change that could not be saved is not used)
            let mut s = self.lock();
            let mut settings = s.settings.clone();
            let configs: Vec<Value> = settings["configs"].as_array().cloned().unwrap_or_default().into_iter().map(|c| if &c == current { next.clone() } else { c }).collect();
            settings["configs"] = Value::Array(configs);
            self.write_json(SETTINGS_FILE, &settings).map_err(|e| super::owned::code_of(&e).to_string())?;
            s.settings = settings;
        }
        self.note_speed_settings(&next, true);
        self.changed();
        Ok(())
    }

    /// setConcurrency(value, sourceRoot): later automatic jobs for that folder use the same number
    pub fn set_concurrency(&self, value: &Value, root: Option<&str>) -> Result<Value, String> {
        let _edit = self.settings_edit.lock().unwrap();
        let current = Self::active_config(&self.lock(), root);
        let Some(current) = current else { return Ok(self.get_state()) };
        if current.get("concurrency") == Some(value) && current.get("lanes").is_none() {
            return Ok(self.get_state());
        }
        let mut c = current.as_object().unwrap().clone();
        c.shift_remove("lanes");
        c.insert("concurrency".into(), value.clone());
        c.shift_remove("deviceSettingsSource");
        self.replace_config(&current, Value::Object(c))?;
        Ok(self.get_state())
    }

    /// setLanes(value, sourceRoot)
    pub fn set_lanes(&self, value: &Value, root: Option<&str>) -> Result<Value, String> {
        let _edit = self.settings_edit.lock().unwrap();
        let lanes = normalize_lanes(value).map_err(|e| e.code)?;
        let current = Self::active_config(&self.lock(), root);
        let (Some(current), Some(lanes)) = (current, lanes) else { return Ok(self.get_state()) };
        let off = self.nodes_off_for(&lanes).unwrap_or_else(|| current["nodesOff"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default());
        let current_off = current.get("nodesOff").cloned().unwrap_or(json!([]));
        if current.get("lanes").unwrap_or(&Value::Null).to_string() == lanes.to_string() && current_off.to_string() == json!(off).to_string() {
            return Ok(self.get_state());
        }
        let mut c = current.as_object().unwrap().clone();
        c.shift_remove("nodesOff");
        c.insert("concurrency".into(), json!(lanes_total(&lanes)));
        c.insert("lanes".into(), lanes);
        // ({ ...rest, lanes, concurrency }: a key already there keeps its place)
        let mut ordered = Map::new();
        for k in current.as_object().unwrap().keys() {
            if k != "nodesOff" {
                ordered.insert(k.clone(), c[k].clone());
            }
        }
        for k in ["lanes", "concurrency"] {
            if !ordered.contains_key(k) {
                ordered.insert(k.into(), c[k].clone());
            }
        }
        if !off.is_empty() {
            ordered.insert("nodesOff".into(), json!(off));
        }
        ordered.shift_remove("deviceSettingsSource");
        self.replace_config(&current, Value::Object(ordered))?;
        Ok(self.get_state())
    }

    /// The owner set how many clips a node converts at once (Nodes > Benchmark): every vehicle's
    /// saved settings, automatic or not, that use it (`ids`: its lanes) follow, so later jobs
    /// keep that number.
    pub fn set_node_count(&self, ids: &[String], n: i64) -> Result<(), String> {
        let with = |list: &[Value]| -> Vec<Value> {
            list.iter().map(|c| {
                let mut c = c.clone();
                if c["profileId"] != SMALLEST_PROFILE_ID {
                    if let Some(lanes) = c.get("lanes").and_then(|l| lanes_with_count(l, ids, n)) {
                        c["concurrency"] = json!(lanes_total(&lanes));
                        c["lanes"] = lanes;
                    }
                }
                c
            }).collect()
        };
        {
            // (kept on disk first, as in replace_config)
            let mut s = self.lock();
            let mut settings = s.settings.clone();
            settings["configs"] = Value::Array(with(s.settings["configs"].as_array().map(Vec::as_slice).unwrap_or(&[])));
            if settings != s.settings {
                self.write_json(SETTINGS_FILE, &settings).map_err(|e| super::owned::code_of(&e).to_string())?;
                s.settings = settings;
            }
            let saved = with(&s.saved);
            if saved != s.saved {
                self.write_json(SAVED_FILE, &Value::Array(saved.clone())).map_err(|e| super::owned::code_of(&e).to_string())?;
                s.saved = saved;
            }
        }
        self.changed();
        Ok(())
    }

    /// saveVehicle(config): one vehicle's settings saved without automatic conversion
    pub fn save_vehicle(self: &Arc<Self>, config: &Value) -> Result<Value, String> {
        if !is_config(config) {
            return Err("INVALID_AUTO_SETTINGS".into());
        }
        let edit = self.settings_edit.lock().unwrap();
        let (automatic, schedule, saved) = {
            let s = self.lock();
            let automatic = s.settings["configs"].as_array().is_some_and(|a| a.iter().any(|c| c["sourceRoot"] == config["sourceRoot"]));
            let mut sched = s.settings.as_object().unwrap().clone();
            sched.shift_remove("configs");
            (automatic, sched, s.saved.clone())
        };
        if automatic {
            let mut next = schedule;
            next.insert("enabled".into(), json!(true));
            next.insert("config".into(), config.clone());
            return self.configure_locked(&Value::Object(next), edit);
        }
        if !saved.iter().any(|c| c["sourceRoot"] == config["sourceRoot"]) && saved.len() >= MAX_SOURCES {
            return Err("TOO_MANY_AUTO_SOURCES".into());
        }
        let mut sent = config.as_object().unwrap().clone();
        self.protect_group_verification(&mut sent);
        sent.shift_remove("nodesOff");
        inherit_keep_recent(&mut sent, saved.iter().find(|c| c["sourceRoot"] == config["sourceRoot"]));
        let mut list: Vec<Value> = saved.into_iter().filter(|c| c["sourceRoot"] != config["sourceRoot"]).collect();
        sent.shift_remove("deviceSettingsSource");
        list.push(Value::Object(sent));
        self.write_saved(list)?;
        self.note_speed_settings(config, false);
        self.changed();
        Ok(self.get_state())
    }

    /// forgetVehicle(sourceRoot)
    pub fn forget_vehicle(&self, root: &str) -> Result<Value, String> {
        let _edit = self.settings_edit.lock().unwrap();
        let list: Vec<Value> = self.lock().saved.iter().filter(|c| c["sourceRoot"] != root).cloned().collect();
        self.write_saved(list)?;
        self.changed();
        Ok(self.get_state())
    }

    /// checkNow(): a check of its own, after the one running now (if any) has ended; asked
    /// several times meanwhile, one check answers them all
    pub fn check_now(&self) -> Value {
        let begun = self.checks.load(Ordering::SeqCst);
        let guard = self.ticking.lock().unwrap_or_else(|p| p.into_inner());
        if self.checks.load(Ordering::SeqCst) != begun {
            drop(guard);
            return self.get_state();
        }
        self.checks.fetch_add(1, Ordering::SeqCst);
        {
            let mut s = self.lock();
            s.status["nextCheckAt"] = Value::Null;
            s.status["round"] = json!([]);
            // (outside the window a check now still checks the vehicles catching up)
            Self::queue_catch_up(&mut s);
        }
        // (asked for by the owner: also the clips of a conversion they cancelled)
        let configs = self.lock().settings["configs"].as_array().cloned().unwrap_or_default();
        configs.iter().for_each(|c| self.start_again(c));
        self.tick_held();
        drop(guard);
        self.get_state()
    }

    pub fn stop(&self) {
        if let Some(t) = self.lock().timer.take() {
            t.store(true, Ordering::SeqCst);
            *self.wake.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
            self.wake.1.notify_all();
        }
        if let Some(a) = self.sweep_abort.lock().unwrap().as_ref() {
            a.store(true, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests;
