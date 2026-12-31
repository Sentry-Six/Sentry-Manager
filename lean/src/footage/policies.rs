//! Cleanup policies per vehicle (a port of server/policies.js): "keep Recent
//! clips N days" and the like, and "keep the footage under N GB". A policy
//! MOVES old recordings to the Recycle Bin; protected ones stay. Nothing is
//! deleted for good unless "empty the Recycle Bin after N days" (binDays) is
//! set: then, at the policy's run, what sat in the bin longer goes.

use super::ctx::{Caller, Fail, Level, Res};
use super::inventory::Recording;
use super::js;
use crate::app::App;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::collections::{HashMap,HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub const CATEGORIES: [&str; 4] = ["Recent", "Sentry", "Saved", "Other"];

pub fn default_policy() -> Value {
    json!({ "enabled": false, "runAt": "03:30", "keepDays": { "Recent": null, "Sentry": null, "Saved": null, "Other": null },
        "binDays": null, "maxGB": null, "lastRunAt": null, "lastResult": null, "revision": 0 })
}

/// ruleKey: what decides what a run moves or deletes (equal keys: the same rule).
pub fn rule_key(p: &Value) -> String {
    let n = |v: Option<&Value>| -> Value {
        match v {
            None | Some(Value::Null) => Value::Null,
            Some(Value::String(s)) if s.is_empty() => Value::Null,
            Some(v) => js::num(js::number(Some(v))),
        }
    };
    let keep = p.get("keepDays").filter(|k| js::truthy(Some(k)));
    json!({ "keepDays": CATEGORIES.iter().map(|c| n(keep.and_then(|k| k.get(*c)))).collect::<Vec<_>>(), "binDays": n(p.get("binDays")), "maxGB": n(p.get("maxGB")) }).to_string()
}

fn bad(m: impl Into<String>) -> Fail {
    Fail::new(400, m)
}

fn run_at_ok(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5 && b[2] == b':' && b.iter().enumerate().all(|(i, c)| i == 2 || c.is_ascii_digit()) && (b[0] < b'2' || (b[0] == b'2' && b[1] <= b'3')) && b[3] <= b'5'
}

/// normalizePolicy: `input` over `prev`, every field checked.
pub fn normalize(input: &Value, prev: &Value) -> Res<Value> {
    let mut out = prev.as_object().cloned().unwrap_or_default();
    let mut keep = prev.get("keepDays").and_then(Value::as_object).cloned().unwrap_or_default();
    let present = |k: &str| input.get(k).is_some();
    if present("enabled") {
        out.insert("enabled".into(), json!(js::truthy(input.get("enabled"))));
    }
    if present("runAt") {
        let s = js::string(&input["runAt"]);
        if !run_at_ok(&s) {
            return Err(bad("Run time must be HH:MM."));
        }
        out.insert("runAt".into(), json!(s));
    }
    // keep the footage under this many GB: the oldest unprotected recordings beyond it go at the run
    if present("maxGB") {
        let v = &input["maxGB"];
        if v.is_null() || v.as_str() == Some("") {
            out.insert("maxGB".into(), Value::Null);
        } else {
            let n = js::number(Some(v));
            if !n.is_finite() || !(1.0..=1_000_000.0).contains(&n) {
                return Err(bad("Keep the footage under 1 GB or more, or leave it empty for no limit."));
            }
            out.insert("maxGB".into(), js::num((n * 10.0).round() / 10.0));
        }
    }
    if present("binDays") {
        let v = &input["binDays"];
        if v.is_null() || v.as_str() == Some("") {
            out.insert("binDays".into(), Value::Null);
        } else {
            let n = js::number(Some(v));
            if !js::is_integer(n) || !(1.0..=365.0).contains(&n) {
                return Err(bad("Empty the Recycle Bin after 1 to 365 days, or leave empty to keep it until you empty it."));
            }
            out.insert("binDays".into(), js::num(n));
        }
    }
    for c in CATEGORIES {
        let Some(v) = input.get("keepDays").and_then(|k| k.get(c)) else { continue };
        if v.is_null() || v.as_str() == Some("") {
            keep.insert(c.into(), Value::Null);
        } else {
            let n = js::number(Some(v));
            if !js::is_integer(n) || !(1.0..=3650.0).contains(&n) {
                return Err(bad(format!("{c}: keep between 1 and 3650 days, or leave empty to keep forever.")));
            }
            keep.insert(c.into(), js::num(n));
        }
    }
    out.insert("keepDays".into(), Value::Object(keep));
    Ok(Value::Object(out))
}

fn day_ms(day: &str) -> f64 {
    js::day_ms(day)
}

/// daysBetween(a, b): whole days from a to b (NaN for a day that is not one)
fn days_between(a: &str, b: &str) -> f64 {
    ((day_ms(b) - day_ms(a)) / 86_400_000.0).round()
}

/// For a recording whose name cannot be its date: when it reached the share, in the car's time, as
/// a clip is named. None for any other, however late it was copied here: it goes by its name.
pub(super) fn arrived_stamp(r: &Recording, tz: &str) -> Option<String> {
    r.named_before_tesla().then(|| super::tz::stamp_in_zone(r.arrived_ms(), tz))
}

/// When a recording's newest clip is from, as a clip is named: one that runs over days is as new
/// as its end ("null", after every date, when it is not known).
fn newest_stamp(r: &Recording, tz: &str) -> String {
    arrived_stamp(r, tz).or_else(|| r.end.as_ref().map(|e| e.replace(' ', "_").replace(':', "-"))).unwrap_or_else(|| "null".into())
}

/// selectExpired: recordings older than their category's keepDays by the day of their newest
/// clip (a session that ran past midnight is kept as long as its last clips are).
pub fn select_expired<'a>(recs: &'a [Recording], policy: &Value, now_ms: f64, tz: &str) -> Vec<&'a Recording> {
    let today = super::tz::day_in_zone(now_ms, tz);
    recs.iter()
        .filter(|r| {
            let keep = js::number(policy.get("keepDays").and_then(|k| k.get(r.category)));
            if !(keep.is_finite() && keep != 0.0) || r.protected || r.day.is_empty() {
                return false;
            }
            let arrived = arrived_stamp(r, tz);
            let day = arrived.as_deref().map(|s| &s[..10]).unwrap_or(if r.last_day.is_empty() { &r.day } else { &r.last_day });
            days_between(day, &today) >= keep
        })
        .collect()
}

/// When the policy was turned on, or its rule or time last changed (ms): kept with it, never in
/// an answer. Its first run is the next time the clock reaches its time after this.
const ARMED: &str = "armedAt";

/// Held while a policy is read, changed and written: a save and a run's note never undo each other.
static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn saving() -> std::sync::MutexGuard<'static, ()> {
    SAVING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The policy as kept (with ARMED): the default with what was saved over it.
fn stored(app: &App, vid: &str) -> Res<Value> {
    let mut out = default_policy().as_object().cloned().unwrap_or_default();
    if let Some(Value::Object(saved)) = app.core.db().get(&format!("policy:{vid}"))? {
        out.extend(saved);
    }
    if let Some(Value::Object(run)) = app.core.db().get(&format!("policy-result:{vid}"))? {
        for key in ["lastRunAt","lastResult","lastTryAt"] {
            if let Some(value) = run.get(key) { out.insert(key.into(),value.clone()); }
        }
    }
    Ok(Value::Object(out))
}

/// A policy as answered: without ARMED.
fn shown(mut p: Value) -> Value {
    if let Some(o) = p.as_object_mut() {
        o.shift_remove(ARMED);
    }
    p
}

/// The vehicle's policy: the default with what was saved over it (an error when it could not be read).
pub fn get(app: &App, vid: &str) -> Res<Value> {
    Ok(shown(stored(app, vid)?))
}

/// Whether the policy is on and moves recordings to the Recycle Bin by itself.
pub fn moves(p: &Value) -> bool {
    js::truthy(p.get("enabled")) && (js::truthy(p.get("maxGB")) || CATEGORIES.iter().any(|c| js::truthy(p.get("keepDays").and_then(|k| k.get(*c)))))
}

/// Note a run on the policy as it is now: only its last run and result change, never what was
/// saved while it ran. `ran_at` None: not the day's run (it is tried again).
fn note_run(app: &App, vid: &str, ran_at: Option<f64>, result: Value) -> Res<()> {
    let _saving = saving();
    if app.vehicles.try_get(vid)?.is_none() {
        return Ok(());
    }
    let mut p = app.core.db().get(&format!("policy-result:{vid}"))?.unwrap_or_else(|| json!({}));
    if let Some(o) = p.as_object_mut() {
        match ran_at {
            Some(t) => {
                o.insert("lastRunAt".into(), json!(t as i64));
                o.shift_remove("lastTryAt");
            }
            // (kept only while the rule waits: a page can say since when its last run is not the last try)
            None => {
                o.insert("lastTryAt".into(), json!(js::now() as i64));
            }
        }
        o.insert("lastResult".into(), result);
    }
    app.core.db().set(&format!("policy-result:{vid}"), &p)?;
    Ok(())
}

/// Whether `next` lets cleanup take or delete more than `prev` did: a limit added or
/// lowered (days kept, the Recycle Bin's days, the GB), or a policy with limits turned on.
pub fn deletes_more(prev: &Value, next: &Value) -> bool {
    let limit = |p: &Value, k: &str, c: Option<&str>| {
        let v = match c {
            Some(c) => p.get("keepDays").and_then(|x| x.get(c)),
            None => p.get(k),
        };
        let n = js::number(v);
        (js::truthy(v) && n.is_finite()).then_some(n)
    };
    let tighter = |k: &str, c: Option<&str>| match (limit(prev, k, c), limit(next, k, c)) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(a), Some(b)) => b < a,
    };
    let any_limit = ["binDays", "maxGB"].iter().any(|k| limit(next, k, None).is_some()) || CATEGORIES.iter().any(|c| limit(next, "", Some(c)).is_some());
    let enabled = |p: &Value| js::truthy(p.get("enabled"));
    tighter("binDays", None) || tighter("maxGB", None) || CATEGORIES.iter().any(|c| tighter("", Some(c))) || (!enabled(prev) && enabled(next) && any_limit)
}

/// PUT /policy: a change that lets cleanup take or delete more needs the password again,
/// as emptying the Recycle Bin does (a policy run deletes for good after binDays).
pub fn set(app: &App, who: &Caller, vid: &str, input: &Value) -> Res<Value> {
    // (a vehicle list that cannot be read is an error, not "no such vehicle")
    if app.vehicles.try_get(vid)?.is_none() {
        return Err(Fail::new(404, "No such vehicle."));
    }
    let lock = app.footage.bin_lock(vid);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let _saving = saving();
    let prev = stored(app, vid)?;
    let mut next = normalize(input, &prev)?;
    next["revision"] = json!(prev["revision"].as_u64().unwrap_or(0) + 1);
    if deletes_more(&prev, &next) {
        who.require_confirmed()?;
    }
    // (turned on or changed after its time today: it first runs tomorrow, not within the minute)
    let on = |p: &Value| js::truthy(p.get("enabled"));
    if on(&next) && (!on(&prev) || prev.get("runAt") != next.get("runAt") || rule_key(&prev) != rule_key(&next)) {
        next[ARMED] = json!(js::now() as i64);
    }
    // (turned on again: why it did not run before, or was turned off, is past)
    if on(&next) && !on(&prev) && next["lastResult"].get("error").is_some() {
        next["lastResult"] = Value::Null;
        next.as_object_mut().unwrap().remove("lastTryAt");
        app.core.db().set(&format!("policy-result:{vid}"), &json!({"lastRunAt":prev["lastRunAt"], "lastResult":null}))?;
    }
    let mut settings = next.clone();
    for field in ["lastRunAt","lastResult","lastTryAt"] { settings.as_object_mut().unwrap().remove(field); }
    // Migrate old inline statistics before removing them from the editable settings.
    if !prev["lastRunAt"].is_null() && app.core.db().get(&format!("policy-result:{vid}"))?.is_none() {
        app.core.db().set(&format!("policy-result:{vid}"), &json!({"lastRunAt":prev["lastRunAt"],"lastResult":prev["lastResult"]}))?;
    }
    app.core.db().set(&format!("policy:{vid}"), &settings)?;
    if rule_key(&prev) != rule_key(&next) || js::truthy(prev.get("enabled")) != js::truthy(next.get("enabled")) {
        let show = |p: &Value| json!({ "enabled": js::truthy(p.get("enabled")), "keepDays": p.get("keepDays"), "binDays": p.get("binDays"), "maxGB": p.get("maxGB") }).to_string();
        app.core.audit(Level::Info, &format!("Cleanup policy of {vid} changed: {} -> {}: {}", show(&prev), show(&next), who.by()));
    }
    Ok(shown(next))
}

/// What a run would move now: { recordings, bytes, byCategory, overLimit, ids }
pub fn preview(app: &App, vid: &str) -> Res<Value> {
    preview_at(app, vid, js::now())
}

pub fn preview_at(app: &App, vid: &str, now_ms: f64) -> Res<Value> {
    preview_of(app, vid, &get(app, vid)?, now_ms)
}

/// POST /policy/preview: what a run of the policy with `input` over it would move, and that policy
/// as it would be kept. Nothing is saved.
pub fn preview_unsaved(app: &App, vid: &str, input: &Value) -> Res<Value> {
    let policy = shown(normalize(input, &stored(app, vid)?)?);
    let preview = preview_of(app, vid, &policy, js::now())?;
    Ok(json!({ "policy": policy, "preview": preview }))
}

fn preview_of(app: &App, vid: &str, policy: &Value, now_ms: f64) -> Res<Value> {
    let v = app.vehicles.try_get(vid)?;
    let st = app.state_of(vid);
    // (no scan of this footage finished yet: not a preview that moves nothing)
    let source = v.as_ref().map(|v| v.source_key());
    let (Some(v), Some(inv)) = (v, st.clone().filter(|s| s.scanned && Some(&s.root) == source.as_ref())) else {
        let mut out = json!({ "recordings": 0, "bytes": 0, "byCategory": {}, "known": false });
        let why = st.and_then(|s| s.last_error).or_else(|| app.vehicles.share(vid).filter(|s| !s.is_healthy()).and_then(|s| s.state().last_error));
        if let Some(why) = why {
            out["reason"] = json!(why);
        }
        return Ok(out);
    };
    let recs = &inv.recordings;
    let mut hit: Vec<&Recording> = select_expired(recs, policy, now_ms, &v.timezone);
    let mut over_limit = 0;
    let max_gb = js::number(policy.get("maxGB"));
    if js::truthy(policy.get("maxGB")) && max_gb.is_finite() {
        let limit = max_gb * 1024f64.powi(3);
        let chosen: std::collections::HashSet<&str> = hit.iter().map(|r| r.id.as_str()).collect();
        let mut total = recs.iter().map(|r| r.bytes as f64).sum::<f64>() - hit.iter().map(|r| r.bytes as f64).sum::<f64>();
        let mut oldest: Vec<(String, &Recording)> = recs
            .iter()
            .filter(|r| !chosen.contains(r.id.as_str()) && !r.protected)
            .map(|r| (newest_stamp(r, &v.timezone), r))
            .collect();
        oldest.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, r) in oldest {
            if total <= limit {
                break;
            }
            hit.push(r);
            total -= r.bytes as f64;
            over_limit += 1;
        }
    }
    let mut by = Map::new();
    for r in &hit {
        let e = by.entry(r.category).or_insert_with(|| json!({ "recordings": 0, "bytes": 0 }));
        e["recordings"] = json!(e["recordings"].as_u64().unwrap_or(0) + 1);
        e["bytes"] = json!(e["bytes"].as_u64().unwrap_or(0) + r.bytes);
    }
    let expiry = policy["binDays"].as_f64().map(|days| now_ms - days * 86_400_000.0);
    let deletes = if let Some(before) = expiry {
        app.core.db().bin_items(Some(vid))?.iter().filter(|i| i.trashed_at < before && !i.held()).count()
    } else { 0 };
    Ok(json!({ "permanentDeletes":deletes, "recordings": hit.len(), "bytes": hit.iter().map(|r| r.bytes).sum::<u64>(), "byCategory": by, "overLimit": over_limit, "ids": hit.iter().map(|r| r.id.clone()).collect::<Vec<_>>() }))
}

pub(super) fn confirm_rule(expected: Option<&Value>, current: &Value) -> Res<()> {
    if expected.is_some_and(|old| rule_key(old) != rule_key(current) || old.get("revision").is_some_and(|r| r != &current["revision"])) {
        return Err(changed());
    }
    Ok(())
}

fn changed() -> Fail {
    Fail::new(409, "The cleanup rule changed after you confirmed. Check it and run it again.")
}

/// A chmod/chown changes ctime even when the directory entries did not change.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct FolderStamp {
    dev: u64,
    ino: u64,
    sec: i64,
    ns: i64,
    mode: u32,
}

fn stamp(path: &Path) -> Option<FolderStamp> {
    let m = std::fs::metadata(path).ok()?;
    Some(FolderStamp { dev: m.dev(), ino: m.ino(), sec: m.ctime(), ns: m.ctime_nsec(), mode: m.mode() })
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Refusal {
    folder: String,
    stamp: Option<FolderStamp>,
    message: String,
    retry_at: f64,
}

pub(super) struct MovePlan {
    pub required: HashSet<String>,
    pub deficit: u64,
    blocked: HashMap<String, Refusal>,
    saved: Value,
    scheduled: bool,
}

impl MovePlan {
    pub fn current(&self, app: &App, vid: &str) -> Res<bool> {
        let p = get(app, vid)?;
        Ok(p["revision"] == self.saved["revision"] && rule_key(&p) == rule_key(&self.saved) && (!self.scheduled || p["enabled"] == true))
    }

    pub fn refusal(&self, root: &Path, r: &Recording) -> Option<String> {
        let b = self.blocked.get(&r.id)?;
        (self.scheduled && b.folder == r.folder && b.retry_at > js::now() && b.stamp == stamp(&root.join(&r.folder)))
            .then(|| b.message.clone())
    }

    pub fn tried(&mut self, root: &Path, r: &Recording, why: Option<&str>) {
        self.blocked.remove(&r.id);
        if let Some(why) = why.filter(|s| ["EACCES", "EPERM", "EROFS", "EXDEV", "EBUSY"].iter().any(|code| s.contains(code))) {
            self.blocked.insert(
                r.id.clone(),
                Refusal {
                    folder: r.folder.clone(),
                    stamp: stamp(&root.join(&r.folder)),
                    message: why.into(),
                    retry_at: js::now() + 6.0 * 3_600_000.0,
                },
            );
    }
}

}

const DAY_MS: f64 = 86_400_000.0;
const HOUR_MS: f64 = 3_600_000.0;

/// The setting with the latest time the server's clock showed ("at", written a few times a day), and
/// once it was found to have jumped ahead, for how long the server ran since ("ran", ms).
const CLOCK: &str = "clock-seen";

/// Whether `now_ms` can be trusted to delete for good what is old: false after the clock is found
/// more than two days ahead of when it was last looked at (a wrong clock, or a server that was
/// off), until the server has run for a day in all without the clock being set back. (The running
/// time adds up over restarts: a server that is off most days still empties its Recycle Bin.)
fn clock_settled(app: &App, now_ms: f64) -> Res<bool> {
    let kept = app.core.db().get(CLOCK)?.unwrap_or(Value::Null);
    let at = kept["at"].as_f64();
    // ("jumped": as a build before kept it, a time)
    let was = kept["ran"].as_f64().or(kept["jumped"].as_f64().map(|_| 0.0));
    let passed = at.map_or(0.0, |at| now_ms - at);
    let mut ran = was;
    if passed > 2.0 * DAY_MS {
        ran = Some(was.unwrap_or(0.0));
    } else if passed < -HOUR_MS {
        // (set back: what it jumped to was wrong)
        ran = None;
    } else if (0.0..=HOUR_MS).contains(&passed) {
        // (looked at every minute while it runs: longer than this, it was off)
        ran = was.map(|r| r + passed);
    }
    if ran.is_some_and(|r| r >= DAY_MS) {
        ran = None;
    }
    let every = if was.is_some() { HOUR_MS / 6.0 } else { 6.0 * HOUR_MS };
    if ran.is_some() != was.is_some() || at.is_none() || passed.abs() >= every {
        let mut next = json!({ "at": now_ms as i64 });
        if let Some(r) = ran {
            next["ran"] = json!(r as i64);
        }
        app.core.db().set(CLOCK, &next)?;
    }
    Ok(ran.is_none())
}

/// 2025-01-01: no version of this app moved anything to a Recycle Bin before it, so an item dated
/// earlier was moved while the server's clock was wrong.
const FIRST_BIN_MS: f64 = 1_735_689_600_000.0;

/// The setting with such items of a vehicle: { item id: when a cleanup first met it }.
pub fn undated_key(vid: &str) -> String {
    format!("bin-undated:{vid}")
}

/// An item's newest clip, by its name.
fn newest_clip(item: &super::mdb::BinItem) -> Option<f64> {
    item.files.iter().filter_map(|f| crate::footage::ts_from(super::inventory::basename(&f.rel))).map(crate::footage::key_seconds).max().map(|s| s as f64 * 1000.0)
}

/// Whether an item's date cannot be when it was moved to the bin: before any version did that,
/// more than a day ahead, or more than two days before its own newest clip (the server's clock was
/// wrong; a car's that ran ahead looks the same, and only makes its days count from later).
pub(super) fn wrong_date(item: &super::mdb::BinItem, now_ms: f64) -> bool {
    let at = item.trashed_at;
    at < FIRST_BIN_MS
        || at > now_ms + DAY_MS
        || newest_clip(item).is_some_and(|newest| at + 2.0 * DAY_MS < newest)
}

/// Whether a time kept by `undated` can be one: noted while the clock itself was wrong, also one
/// before the item's newest clip, it is not. (A clip named after now tells nothing: the car's clock
/// ran ahead, and the item would be met anew for ever.)
pub(super) fn met_in_time(t: &Value, item: &super::mdb::BinItem, now_ms: f64) -> bool {
    t.as_f64().is_some_and(|t| t >= FIRST_BIN_MS && t <= now_ms + DAY_MS && !newest_clip(item).is_some_and(|newest| newest <= now_ms && t + 2.0 * DAY_MS < newest))
}

/// When each item whose date is wrong (wrong_date) was first met: its days in the bin count from
/// then. (One without files has nothing to lose: it goes by its date.)
fn undated(app: &App, vid: &str, items: &[super::mdb::BinItem], now_ms: f64) -> Res<Map<String, Value>> {
    let (db, key) = (app.core.db(), undated_key(vid));
    let was = db.get(&key)?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let met: Map<String, Value> = items
        .iter()
        .filter(|i| !i.files.is_empty() && wrong_date(i, now_ms))
        .map(|i| (i.id.clone(), was.get(&i.id).filter(|t| met_in_time(t, i, now_ms)).cloned().unwrap_or(json!(now_ms as i64))))
        .collect();
    if met != was {
        if met.is_empty() { db.del(&key)? } else { db.set(&key, &Value::Object(met.clone()))? }
    }
    Ok(met)
}

/// Run the confirmed rule and report the number of bin items deleted and failed.
pub fn run(app: &Arc<App>, vid: &str, expect: Option<&Value>) -> Res<Value> {
    run_policy(app, vid, expect, false)
}

fn run_policy(app: &Arc<App>, vid: &str, expect: Option<&Value>, scheduled: bool) -> Res<Value> {
    let policy = get(app, vid)?;
    confirm_rule(expect,&policy)?;
    if scheduled && policy["enabled"] != true {
        return Err(changed());
    }
    let inv = app.scan_now(vid, false)?;
    if inv.kept > 0 || inv.error_count > 0 {
        return Err(Fail::new(503, "Part of the footage could not be read, so the cleanup waits until it can."));
    }
    let vehicle = app.vehicles.try_get(vid)?.ok_or_else(|| Fail::new(404, "No such vehicle."))?;
    if inv.root != vehicle.source_key() {
        return Err(Fail::new(409, "The footage folder changed and has not been scanned yet."));
    }
    let mut candidates: Vec<_> = inv.recordings.iter().filter(|r| !r.protected).collect();
    candidates.sort_by(|a, b| a.start_key.cmp(&b.start_key));
    let total: u64 = inv.recordings.iter().map(|r| r.bytes).sum();
    let deficit = policy["maxGB"].as_f64().map_or(0, |gb| total.saturating_sub((gb * 1024f64.powi(3)) as u64));
    let key = format!("policy-blocked:{vid}");
    let blocked =
        app.core.db().get(&key)?.map(serde_json::from_value).transpose().map_err(|e| Fail::internal(e.to_string()))?.unwrap_or_default();
    let mut plan = MovePlan {
        required: select_expired(&inv.recordings, &policy, js::now(), &vehicle.timezone).iter().map(|r| r.id.clone()).collect(),
        deficit,
        blocked,
        saved: policy.clone(),
        scheduled,
    };
    if !plan.current(app, vid)? {
        return Err(changed());
    }
    let ids = candidates.into_iter().filter(|r| deficit > 0 || plan.required.contains(&r.id)).map(|r| r.id.clone()).collect::<Vec<_>>();
    // A full share cannot accept a move, but can still free space under the
    // current expiry rule. An expiry-only run reports each refused delete
    // through purge, which rechecks the rule and write access under the lock.
    if !ids.is_empty() && app.vehicles.share(vid).is_some_and(|s| !s.is_writable() && s.can_delete()) {
        if let Some(days) = policy["binDays"].as_f64() {
            purge(app, vid, days, js::now(), scheduled, || plan.current(app, vid))?;
        }
    }
    let result = if ids.is_empty() { super::bin::Trashed::default() } else { super::bin::trash_policy(app, vid, &ids, &mut plan)? };
    let present: HashSet<_> = inv.recordings.iter().map(|r| r.id.as_str()).collect();
    plan.blocked.retain(|id, _| present.contains(id.as_str()));
    app.core.db().set(&key, &json!(plan.blocked))?;
    let mut last = json!({"moved":result.moved.len(),"skipped":result.skipped.len(),"partial":result.partial.len(),"bytes":result.bytes,
        "overLimitBytes":deficit.saturating_sub(result.bytes),"blocked":plan.blocked.len()});
    if !plan.blocked.is_empty() {
        let mut reasons: Vec<_> = plan.blocked.values().map(|b| b.message.as_str()).collect();
        reasons.sort_unstable();
        reasons.dedup();
        last["blockedReasons"] = json!(reasons);
    }
    if let Some(stop) = &result.stopped {
        last["error"] = json!(stop);
    }
    if let Some(days) = policy["binDays"].as_f64().filter(|_| result.stopped.is_none() && result.partial.is_empty()) {
        let (n, b, error) = purge(app, vid, days, js::now(), scheduled, || plan.current(app, vid))?;
        last["emptied"] = json!(n);
        last["freed"] = json!(b);
        last["failedDeletes"] = json!(usize::from(matches!(&error,Some(PurgeStop::File(_)))));
        match error {
            Some(PurgeStop::Clock) => last["binWaits"] = json!(true),
            Some(PurgeStop::RuleChanged) => last["error"] = json!(changed().message),
            Some(PurgeStop::File(message)) => last["deleteError"] = json!(message),
            None => {}
        }
    }
    if let Err(e) = note_run(app, vid, Some(js::now()), last.clone()) {
        app.core.log(
            "policies",
            Level::Warn,
            &format!("The cleanup of {vid} ran, but its last run was not noted (tried again in 15 minutes): {e}"),
        );
        app.footage.policy_retry.lock().unwrap().insert(vid.to_string(), js::now() + RETRY_MS);
        return Err(e.into());
    }
    let mut out = result.json();
    if last["binWaits"] == true { out["binWaits"] = json!(true); }
    out["emptied"] = json!(last["emptied"].as_u64().unwrap_or(0));
    out["binFailed"] = json!(last["failedDeletes"].as_u64().unwrap_or(0));
    out["lastResult"] = last;
    Ok(out)
}

pub fn empty_old(app: &App, vid: &str, days: f64, now_ms: f64) -> Res<(usize, u64)> {
    purge(app, vid, days, now_ms, false, || Ok(true)).map(|(n, b, _)| (n, b))
}

enum PurgeStop {
    Clock,
    RuleChanged,
    File(String),
}

fn purge(app: &App, vid: &str, days: f64, now: f64, scheduled: bool, current: impl Fn() -> Res<bool>) -> Res<(usize, u64, Option<PurgeStop>)> {
    let before = now - days * 86_400_000.0;
    let (mut n, mut bytes, mut error) = (0, 0, None);
    let key = format!("policy-delete-refusal:{vid}");
    let prior: Option<Refusal> =
        app.core.db().get(&key)?.map(serde_json::from_value).transpose().map_err(|e| Fail::internal(e.to_string()))?;
    let root = app.vehicles.try_get(vid)?.ok_or_else(|| Fail::new(404, "No such vehicle."))?.root;
    let mut saved = false;
    let items = app.core.db().bin_items(Some(vid))?;
    if !clock_settled(app, now)? && !items.is_empty() { return Ok((0, 0, Some(PurgeStop::Clock))); }
    let met = undated(app, vid, &items, now)?;
    for item in items {
        if item.held() || met.get(&item.id).and_then(Value::as_f64).unwrap_or(item.trashed_at) >= before {
            continue;
        }
        let folder =
            item.files.first().and_then(|f| Path::new(&f.bin_rel).parent()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let directory = root.join(&folder);
        if let Some(block) = prior.as_ref().filter(|b| scheduled && b.folder == folder && b.retry_at > now && b.stamp == stamp(&directory))
        {
            error = Some(PurgeStop::File(block.message.clone()));
            saved = true;
            break;
        }
        let result = super::bin::with_lock(app, vid, || {
            if !current()? {
                return Err(changed());
            }
            super::bin::delete_for_policy(app, vid, &item.id)
        });
        match result {
            Ok((b, kept)) => {
                kept?;
                n += 1;
                bytes += b;
            }
            Err(e) if e == changed() => { error = Some(PurgeStop::RuleChanged); break; }
            Err(e) if e.status == 0 => return Err(e),
            Err(e) => {
                app.core.log("policies", Level::Warn, &format!("Could not delete {}: {}", item.label, e.message));
                let block = Refusal { folder, stamp: stamp(&directory), message: e.message.clone(), retry_at: now + 6.0 * 3_600_000.0 };
                app.core.db().set(&key, &json!(block))?;
                error = Some(PurgeStop::File(e.message));
                saved = true;
                break;
            }
        }
    }
    if prior.is_some() && !saved {
        app.core.db().del(&key)?;
    }
    Ok((n, bytes, error))
}

/// A run that met footage that cannot be reached now is tried again after this long.
const RETRY_MS: f64 = 15.0 * 60_000.0;

/// Whether the policy's time has come: not run since its time today, and neither turned on nor
/// changed after it (one that missed its time, the server being off, still runs). Before its time
/// today, only a run of yesterday that is still being tried (its footage could not be reached).
fn due(p: &Value, now: chrono::DateTime<chrono::Local>) -> bool {
    use chrono::{Duration, NaiveTime, TimeZone};
    let Ok(run_at) = NaiveTime::parse_from_str(&p.get("runAt").map(js::string).unwrap_or_default(), "%H:%M") else { return false };
    // (a time on a later day was noted while the clock was wrong)
    let at = |k: &str| {
        let t = p.get(k).and_then(Value::as_f64).filter(|t| *t != 0.0)?;
        chrono::Local.timestamp_millis_opt(t as i64).single().map(|d| d.naive_local()).filter(|d| d.date() <= now.date_naive())
    };
    let open_since = |its_time: chrono::NaiveDateTime| !at("lastRunAt").is_some_and(|t| t >= its_time) && !at(ARMED).is_some_and(|t| t >= its_time + Duration::minutes(1));
    let today = now.date_naive().and_time(run_at);
    if now.naive_local() >= today {
        return open_since(today);
    }
    let yesterday = today - Duration::days(1);
    at("lastTryAt").is_some_and(|t| t >= yesterday) && open_since(yesterday)
}

/// The server's every minute: `tick`, and the open pages told only when a policy ran (a run changes
/// the vehicle's state too, its error if it met unreachable footage). Told at every minute, each
/// open page would load everything again all day long for nothing.
pub fn minute(app: &Arc<App>, now: chrono::DateTime<chrono::Local>) {
    if tick(app, now) {
        app.core.announce("inventory");
        app.core.announce("bin");
    }
}

/// Called every minute: run the policies whose time has come (the server's local time, as Node).
/// Whether one ran (or tried to).
pub fn tick(app: &Arc<App>, now: chrono::DateTime<chrono::Local>) -> bool {
    let mut ran = false;
    // (the clock is looked at all the time, so a jump is seen whenever it comes; one that cannot be
    // noted is asked again before anything is deleted)
    let settled = clock_settled(app, now.timestamp_millis() as f64).unwrap_or(false);
    for v in app.vehicles.list() {
        let key = format!("policy:{}", v.id);
        let p = match stored(app, &v.id) {
            Ok(p) => {
                app.footage.unread.first(&key, false);
                p
            }
            Err(e) => {
                // (not run while it cannot be read; logged once until it can)
                if app.footage.unread.first(&key, true) {
                    app.core.log("policies", Level::Warn, &format!("Policy for {} could not be read, so it does not run: {}", v.name, e.message));
                }
                continue;
            }
        };
        if !js::truthy(p.get("enabled")) {
            continue;
        }
        let waiting = app.footage.policy_retry.lock().unwrap().get(&v.id).is_some_and(|t| js::now() < *t);
        // (the last run left old items in the Recycle Bin until the date could be trusted: now it can.
        // Not for a rule changed since: that one runs at its own time)
        let ms = |k: &str| p.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let bin_waited = settled && p["lastResult"]["binWaits"] == true && ms("lastRunAt") > ms(ARMED);
        if (due(&p, now) || bin_waited) && !waiting {
            ran = true;
            let started = js::now();
            if let Err(e) = run_policy(app, &v.id, Some(&p), true) {
                if e == changed() {
                    // (someone turned it off or changed it meanwhile: the new rule runs at its own time)
                    app.core.log("policies", Level::Info, &format!("Policy for {}: changed while it ran, so the run stopped", v.name));
                    continue;
                }
                app.core.log("policies", Level::Warn, &format!("Policy for {} did not run: {}", v.name, e.message));
                let mut ran_at = Some(started);
                if e.status == 503 {
                    // (footage that cannot be reached now: tried again in 15 minutes, not tomorrow)
                    app.footage.policy_retry.lock().unwrap().insert(v.id.clone(), js::now() + RETRY_MS);
                    ran_at = None;
                }
                // (not noted, it would run again at the next minute: in 15)
                if let Err(e) = note_run(app, &v.id, ran_at, json!({ "error": e.message })) {
                    app.core.log("policies", Level::Warn, &format!("Policy for {}: the failed run was not noted (tried again in 15 minutes): {e}", v.name));
                    app.footage.policy_retry.lock().unwrap().insert(v.id.clone(), js::now() + RETRY_MS);
                }
            }
        }
    }
    ran
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_rule_key() {
        let p = normalize(&json!({ "enabled": 1, "runAt": "04:05", "maxGB": "12.34", "binDays": 30, "keepDays": { "Recent": "7", "Saved": "" } }), &default_policy()).unwrap();
        assert_eq!(p.to_string(), r#"{"enabled":true,"runAt":"04:05","keepDays":{"Recent":7,"Sentry":null,"Saved":null,"Other":null},"binDays":30,"maxGB":12.3,"lastRunAt":null,"lastResult":null,"revision":0}"#);
        let err = |i: Value| normalize(&i, &default_policy()).unwrap_err().message;
        assert_eq!(err(json!({ "runAt": "24:00" })), "Run time must be HH:MM.");
        assert_eq!(err(json!({ "keepDays": { "Sentry": 1.5 } })), "Sentry: keep between 1 and 3650 days, or leave empty to keep forever.");
        assert_eq!(err(json!({ "binDays": 0 })), "Empty the Recycle Bin after 1 to 365 days, or leave empty to keep it until you empty it.");
        assert_eq!(err(json!({ "maxGB": 0.5 })), "Keep the footage under 1 GB or more, or leave it empty for no limit.");
        assert_eq!(rule_key(&p), rule_key(&json!({ "keepDays": { "Recent": "7" }, "binDays": "30", "maxGB": 12.3, "enabled": false })));
        assert_ne!(rule_key(&p), rule_key(&json!({ "keepDays": { "Recent": 8 }, "binDays": 30, "maxGB": 12.3 })));
        assert_eq!(days_between("2025-03-01", "2025-03-08"), 7.0);
    }

    #[test]
    fn a_policy_that_deletes_more_needs_the_password_again() {
        let d = default_policy();
        let with = |x: Value| normalize(&x, &d).unwrap();
        assert!(!deletes_more(&d, &d));
        assert!(!deletes_more(&d, &with(json!({ "runAt": "04:00" }))));
        assert!(!deletes_more(&d, &with(json!({ "enabled": true }))), "on, with nothing to take");
        assert!(deletes_more(&d, &with(json!({ "binDays": 1 }))));
        assert!(deletes_more(&d, &with(json!({ "maxGB": 10 }))));
        assert!(deletes_more(&d, &with(json!({ "keepDays": { "Saved": 30 } }))));
        let kept = with(json!({ "keepDays": { "Recent": 7 }, "binDays": 30 }));
        assert!(deletes_more(&kept, &normalize(&json!({ "enabled": true }), &kept).unwrap()));
        assert!(deletes_more(&kept, &normalize(&json!({ "binDays": 1 }), &kept).unwrap()));
        assert!(deletes_more(&kept, &normalize(&json!({ "keepDays": { "Recent": 6 } }), &kept).unwrap()));
        assert!(!deletes_more(&kept, &normalize(&json!({ "keepDays": { "Recent": 8 }, "binDays": null }), &kept).unwrap()), "keeping longer");

        let f = with_a_clip("policy-confirm");
        let mut who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: false };
        assert_eq!(set(&f.app, &who, "car", &json!({ "runAt": "04:00" })).unwrap()["runAt"], json!("04:00"));
        let err = set(&f.app, &who, "car", &json!({ "enabled": true, "binDays": 1 })).unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(get(&f.app, "car").unwrap()["binDays"], Value::Null, "not kept");
        who.confirmed = true;
        assert_eq!(set(&f.app, &who, "car", &json!({ "enabled": true, "binDays": 1 })).unwrap()["binDays"], json!(1));
        assert_eq!(f.core.audits.lock().unwrap().iter().filter(|l| l.contains("Cleanup policy of car changed")).count(), 1, "the run time alone is not audited");
    }

    #[test]
    fn a_session_past_midnight_is_aged_by_its_newest_clip() {
        use crate::scanner::{FileEntry, FileList};
        let rels = ["TeslaCam/RecentClips/2025-03-01_23-59-00-front.mp4", "TeslaCam/RecentClips/2025-03-02_00-00-00-front.mp4", "TeslaCam/RecentClips/2025-03-02_00-01-00-front.mp4"];
        let files: Vec<FileEntry> = rels
            .iter()
            .map(|rel| {
                let c = crate::footage::classify(rel).unwrap();
                FileEntry { identity: None, rel: (*rel).into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2025-03-01".into(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        let recs = super::super::inventory::build_recordings(&std::sync::Arc::new(FileList::from(files)), "car");
        assert_eq!(recs.len(), 1);
        assert_eq!((recs[0].day.as_str(), recs[0].last_day.as_str()), ("2025-03-01", "2025-03-02"));
        let policy = json!({ "keepDays": { "Recent": 1 } });
        let at = |day: &str| js::day_ms(day) + 12.0 * 3_600_000.0;
        assert!(select_expired(&recs, &policy, at("2025-03-02"), "UTC").is_empty(), "its clips after midnight are a day old only tomorrow");
        assert_eq!(select_expired(&recs, &policy, at("2025-03-03"), "UTC").len(), 1);
    }

    fn admin() -> Caller {
        Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true }
    }

    fn with_a_clip(name: &str) -> crate::footage::testing::OnCore {
        let f = crate::footage::testing::on_core(name);
        let clip = f.dir.join("footage/car/TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4");
        std::fs::create_dir_all(clip.parent().unwrap()).unwrap();
        std::fs::write(clip, b"clip").unwrap();
        f.app.scan_now("car", false).unwrap();
        f
    }

    #[test]
    fn a_policy_that_cannot_be_read_is_not_written_over_nor_run_and_is_said_once() {
        let f = with_a_clip("policy-read");
        set(&f.app, &admin(), "car", &json!({ "enabled": true, "runAt": "00:00", "keepDays": { "Recent": 30 }, "maxGB": 100 })).unwrap();
        let before = f.kept("policy:car");
        f.db.fail_setting_reads("policy:car");
        assert_eq!(set(&f.app, &admin(), "car", &json!({ "keepDays": { "Sentry": 7 } })).unwrap_err().status, 0);
        assert_eq!(f.kept("policy:car"), before, "the rest of the policy is not lost");
        assert_eq!(preview(&f.app, "car").unwrap_err().status, 0);
        let now = chrono::Local::now();
        assert!(!tick(&f.app, now) && !tick(&f.app, now), "not run while it cannot be read");
        assert_eq!(f.logged("Policy for Car could not be read"), 1);
        assert_eq!(f.kept("policy:car"), before);
    }

    #[test]
    fn a_vehicle_list_that_cannot_be_read_is_an_error_for_a_policy_save_and_preview_never_no_such_vehicle() {
        let f = with_a_clip("policy-vehicles");
        set(&f.app, &admin(), "car", &json!({ "enabled": true, "keepDays": { "Recent": 1 } })).unwrap();
        let before = f.kept("policy:car");
        assert_eq!(preview(&f.app, "car").unwrap()["recordings"], 1);
        f.db.fail_setting_reads("vehicles");
        assert_eq!(set(&f.app, &admin(), "car", &json!({ "enabled": false })).unwrap_err().status, 0, "not a 404");
        assert_eq!(preview(&f.app, "car").unwrap_err().status, 0, "not a preview that moves nothing");
        assert_eq!(f.kept("policy:car"), before);
        f.db.mend_reads();
        assert_eq!(set(&f.app, &admin(), "nope", &json!({})).unwrap_err().status, 404);
    }

    #[test]
    fn a_cleanup_whose_run_cannot_be_noted_is_tried_again_in_15_minutes_not_at_every_minute() {
        let f = with_a_clip("policy-noted");
        on_since_long(&f, json!({}));
        f.db.conn().execute_batch("CREATE TEMP TRIGGER refused BEFORE INSERT ON settings WHEN NEW.key = 'policy-result:car' BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;").unwrap();
        let now = chrono::Local::now();
        assert!(tick(&f.app, now), "the day's run");
        assert_eq!(f.logged("its last run was not noted"), 1);
        assert!(!tick(&f.app, now), "not again at the next minute");
    }

    #[test]
    fn the_pages_are_told_of_a_cleanup_that_ran_and_not_at_every_minute() {
        let f = with_a_clip("policy-minute");
        let told = |topic: &str| f.core.topics.lock().unwrap().iter().filter(|t| *t == topic).count();
        let now = chrono::Local::now();
        f.core.topics.lock().unwrap().clear();
        minute(&f.app, now);
        assert_eq!(told("bin"), 0, "no policy is due");
        on_since_long(&f, json!({ "keepDays": { "Recent": 30 } }));
        minute(&f.app, now);
        // (a scan's codec reads may tell of the inventory too)
        assert!(told("bin") == 1 && told("inventory") >= 1);
        minute(&f.app, now);
        assert_eq!(told("bin"), 1, "ran already today");
    }

    /// A policy with `rule`, on at 00:00 as a server from before ARMED kept it: due now.
    fn on_since_long(f: &crate::footage::testing::OnCore, rule: Value) {
        let mut p = json!({ "enabled": true, "runAt": "00:00" });
        p.as_object_mut().unwrap().extend(rule.as_object().cloned().unwrap());
        f.app.core.db().set("policy:car", &p).unwrap();
    }

    const CLIP: &str = "footage/car/TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4";

    // Exercise expiry with the same proof and storage binding as a move.
    fn dated_item(f: &crate::footage::testing::OnCore, id: &str, at: f64) -> std::path::PathBuf {
        use super::super::{bin::BIN_DIR, bin_journal::{Intent, Location, Member, Proof, Root}, mdb::{BinFile, BinItem}};
        let rel = "TeslaCam/RecentClips/2020-01-01_07-00-00-front.mp4";
        let bin_rel = format!("{BIN_DIR}/{id}/{rel}.binned");
        let file = f.dir.join("footage/car").join(&bin_rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"clip").unwrap();
        let root = Root::open(&f.app.vehicle("car").unwrap()).unwrap();
        let proof = Proof::from_stat(&std::fs::metadata(&file).unwrap(), false).unwrap();
        let mut j = Member::planned(&root.store, rel, proof);
        j.location = Location::Bin;
        j.intent = Intent::Idle;
        let member = BinFile { journal: Some(j), rel: rel.into(), bin_rel, size: 4, pending: false, conflict: false };
        f.app.core.db().add_bin_item(&BinItem { id: id.into(), vehicle_id: "car".into(), label: id.into(), category: "Recent".into(),
            start_at: None, bytes: 4, files: vec![member], trashed_at: at, reason: "manual".into() }).unwrap();
        file
    }

    fn old_item(f: &crate::footage::testing::OnCore) {
        dated_item(f, "old-00000000", js::now() - 30.0 * DAY_MS);
    }


    #[test]
    fn a_recording_made_before_the_car_set_its_clock_goes_by_when_it_arrived() {
        use crate::scanner::{FileEntry, FileList};
        let now = js::day_ms("2026-11-30") + 12.0 * 3_600_000.0;
        let f = crate::footage::testing::on_core("policy-clock");
        let names = ["1970-01-01_00-03-00", "2026-10-01_08-00-00", "2025-03-01_08-00-00"];
        let files: Vec<FileEntry> = names
            .iter()
            .map(|n| {
                let rel = format!("TeslaCam/RecentClips/{n}-front.mp4");
                let c = crate::footage::classify(&rel).unwrap();
                // (all three reached the share today)
                FileEntry { identity: None, rel: rel.into(), size: 1 << 30, mtime_ms: 1.0, ctime_ms: now, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2026-11-30".into(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        let list = Arc::new(FileList::from(files));
        let recs = super::super::inventory::build_recordings(&list, "car");
        assert_eq!(recs.len(), 3);
        let named = |ids: Vec<String>| -> Vec<String> { ids.iter().map(|id| recs.iter().find(|r| r.id == *id).unwrap().start_key.clone().unwrap()).collect() };
        let expired = |at: f64| named(select_expired(&recs, &json!({ "keepDays": { "Recent": 30 } }), at, "UTC").iter().map(|r| r.id.clone()).collect());
        assert_eq!(expired(now), ["2026-10-01_08-00-00", "2025-03-01_08-00-00"], "copied in today, but old by their own date");
        assert_eq!(expired(now + 30.0 * DAY_MS).len(), 3);
        let root = f.app.vehicle("car").unwrap().source_key();
        f.app.state.write().unwrap().insert("car".into(), crate::app::VehicleState { recordings: Arc::new(recs.clone()), scanned: true, file_list: list, root, ..Default::default() });
        f.app.core.db().set("policy:car", &json!({ "maxGB": 1 })).unwrap();
        let ids = preview_at(&f.app, "car", now).unwrap()["ids"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        assert_eq!(named(ids), ["2025-03-01_08-00-00", "2026-10-01_08-00-00"], "the oldest first, the one of today kept");
    }

    #[test]
    fn a_wrong_server_date_never_empties_the_recycle_bin_early() {
        let f = with_a_clip("policy-date");
        let now = js::now();
        let item = |id: &str, at: f64| dated_item(&f, id, at);
        let empty = |at: f64| empty_old(&f.app, "car", 30.0, at).unwrap().0;
        // moved in 2015 by the server's clock, and one moved today
        let (odd, new) = (item("odd-00000000", js::day_ms("2015-01-01")), item("new-00000000", now));
        assert_eq!(empty(now), 0);
        // the clock jumps 60 days ahead: nothing for a day, not even at a second look
        assert_eq!(empty(now + 60.0 * DAY_MS), 0);
        assert_eq!(empty(now + 60.2 * DAY_MS), 0);
        assert!(odd.exists() && new.exists());
        // set right again, then 31 days pass
        assert_eq!(empty(now + 0.5 * DAY_MS), 0);
        for d in 1..=30 {
            assert_eq!(empty(now + (d as f64 - 0.1) * DAY_MS), 0, "day {d}");
        }
        assert_eq!(empty(now + 31.0 * DAY_MS), 2);
        assert!(!odd.exists() && !new.exists());
        assert_eq!(empty(now + 31.1 * DAY_MS), 0);
        assert_eq!(f.kept(&undated_key("car")), None);
    }

    #[test]
    fn an_item_moved_while_the_clock_was_wrong_counts_its_days_from_when_it_was_met() {
        use super::super::mdb::{BinFile, BinItem};
        let now = js::day_ms("2026-12-19");
        let item = |clip: &str, at: f64| {
            let files = vec![BinFile { journal: None, rel: format!("TeslaCam/RecentClips/{clip}-front.mp4"), bin_rel: format!("{}/it-00000000/{clip}-front.mp4.binned", super::super::bin::BIN_DIR), size: 4, pending: false, conflict: false }];
            BinItem { id: "it-00000000".into(), vehicle_id: "car".into(), label: "x".into(), category: "Recent".into(), start_at: None, bytes: 4, files, trashed_at: at, reason: "manual".into() }
        };
        let day = |d: &str| js::day_ms(d);
        assert!(!wrong_date(&item("2026-11-01_08-00-00", day("2026-11-20")), now));
        assert!(!wrong_date(&item("2026-11-20_08-00-00", day("2026-11-19")), now), "the car's own time zone");
        assert!(wrong_date(&item("2026-11-01_08-00-00", day("2026-03-01")), now), "before its own clip");
        assert!(wrong_date(&item("2026-11-01_08-00-00", day("2027-03-01")), now), "ahead");
        assert!(wrong_date(&item("2020-11-01_08-00-00", day("2015-03-01")), now));
        // kept from when it was met; a time noted by a wrong clock is not one
        let f = crate::footage::testing::on_core("policy-met");
        let one = [item("2026-11-01_08-00-00", day("2026-03-01"))];
        let met = |at: f64| undated(&f.app, "car", &one, at).unwrap()["it-00000000"].as_f64().unwrap();
        assert_eq!((met(day("2015-06-01")), met(now), met(now + 5.0 * DAY_MS)), (day("2015-06-01"), now, now));
        // also one after 2025 but before the item's own clip: met again once the clock is right
        let early = day("2026-03-02");
        assert_eq!((met(early), met(early + DAY_MS)), (early, early));
        assert!(!met_in_time(&json!(early), &one[0], now));
        assert_eq!((met(now), met(now + 29.0 * DAY_MS)), (now, now));
        // a car whose clock ran ahead: met once, not every day anew
        let ahead = item("2028-01-01_08-00-00", now);
        assert!(wrong_date(&ahead, now) && met_in_time(&json!(now), &ahead, now + 31.0 * DAY_MS));
        // and the list says so, with no time a wrong clock noted
        f.app.core.db().set(&undated_key("car"), &json!({ "it-00000000": early as i64 })).unwrap();
        f.app.core.db().add_bin_item(&one[0]).unwrap();
        let listed = super::super::bin::list(&f.app, Some("car")).unwrap();
        assert_eq!(listed[0]["dateWrong"], true);
        if js::now() >= day("2026-11-01") + DAY_MS {
            assert_eq!(listed[0].get("countedFrom"), None);
        }
    }

    #[test]
    fn a_server_that_is_off_most_days_still_empties_its_recycle_bin_and_says_why_it_waits() {
        let f = with_a_clip("policy-sessions");
        let (start, minute) = (js::now(), 60_000.0);
        // five hours on, three days off, again and again
        let session = |n: u32| {
            let from = start + n as f64 * 3.0 * DAY_MS;
            (0..300).map(|m| clock_settled(&f.app, from + m as f64 * minute).unwrap()).last().unwrap()
        };
        assert!(session(0));
        assert_eq!((1..=5).map(session).collect::<Vec<bool>>(), [false, false, false, false, true], "once it ran for a day in all");
        // a run while it waits says so, when an old item is in the bin
        on_since_long(&f, json!({ "binDays": 7 }));
        f.app.core.db().set(CLOCK, &json!({ "at": (js::now() - 5.0 * DAY_MS) as i64 })).unwrap();
        assert!(run(&f.app, "car", None).unwrap().get("binWaits").is_none(), "nothing waits in an empty bin");
        old_item(&f);
        assert_eq!(run(&f.app, "car", None).unwrap()["binWaits"], true);
        assert_eq!(get(&f.app, "car").unwrap()["lastResult"], json!({ "moved": 0, "skipped": 0, "partial": 0, "bytes": 0, "emptied": 0, "freed": 0, "binWaits": true, "failedDeletes": 0, "blocked": 0, "overLimitBytes": 0 }));
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_some());
        // and the item goes once the server has run for a day, not at a later run that waits again
        let now = chrono::Local::now();
        assert!(!tick(&f.app, now), "it ran today");
        f.app.core.db().set(CLOCK, &json!({ "at": js::now() as i64 - 60_000, "ran": DAY_MS as i64 })).unwrap();
        assert!(tick(&f.app, chrono::Local::now()));
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_none());
        assert!(get(&f.app, "car").unwrap()["lastResult"].get("binWaits").is_none());
        assert!(!tick(&f.app, chrono::Local::now()));
    }

    #[test]
    fn the_size_limit_takes_a_recording_that_runs_over_days_by_its_newest_clip() {
        use crate::scanner::{FileEntry, FileList};
        let f = crate::footage::testing::on_core("policy-long");
        let mut rels: Vec<String> = Vec::new();
        for day in 10..=18 {
            for m in 0..1440 {
                rels.push(format!("TeslaCam/RecentClips/2025-12-{day}_{:02}-{:02}-00-front.mp4", m / 60, m % 60));
            }
        }
        for e in ["2025-12-12_10-00-00", "2025-12-15_10-00-00"] {
            rels.push(format!("TeslaCam/SentryClips/{e}/{e}-front.mp4"));
        }
        let files: Vec<FileEntry> = rels
            .iter()
            .map(|rel| {
                let c = crate::footage::classify(rel).unwrap();
                FileEntry { identity: None, rel: rel.into(), size: 1 << 20, mtime_ms: 1.0, ctime_ms: 1.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2025-12-10".into(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        let list = Arc::new(FileList::from(files));
        let recs = super::super::inventory::build_recordings(&list, "car");
        assert_eq!(recs.len(), 3);
        let first = recs.iter().find(|r| r.day == "2025-12-12").unwrap().id.clone();
        let root = f.app.vehicle("car").unwrap().source_key();
        f.app.state.write().unwrap().insert("car".into(), crate::app::VehicleState { recordings: Arc::new(recs), scanned: true, file_list: list, root, ..Default::default() });
        // (a megabyte too much)
        f.app.core.db().set("policy:car", &json!({ "maxGB": (rels.len() - 1) as f64 / 1024.0 })).unwrap();
        assert_eq!(preview(&f.app, "car").unwrap()["ids"], json!([first]));
    }

    #[test]
    fn a_policy_late_in_the_evening_runs_every_night_and_is_tried_past_midnight() {
        use chrono::TimeZone;
        let at = |d: u32, h: u32, m: u32| chrono::Local.with_ymd_and_hms(2026, 1, d, h, m, 0).unwrap();
        let p = |run_at: &str, noted: Value| {
            let mut p = json!({ "enabled": true, "runAt": run_at });
            p.as_object_mut().unwrap().extend(noted.as_object().cloned().unwrap());
            p
        };
        let ms = |t: chrono::DateTime<chrono::Local>| t.timestamp_millis();
        // begun at 23:55; or noted at its end after midnight, as a version before did
        for ran in [at(10, 23, 55), at(11, 0, 10)] {
            let p = p("23:55", json!({ "lastRunAt": ms(ran) }));
            assert!(!due(&p, at(11, 0, 10)) && !due(&p, at(11, 23, 54)) && due(&p, at(11, 23, 55)));
        }
        // the share was away at its time: tried on past midnight until it ran
        let away = p("23:30", json!({ "lastTryAt": ms(at(10, 23, 45)) }));
        assert!(due(&away, at(11, 0, 15)) && due(&away, at(11, 8, 0)));
        assert!(!due(&away, at(13, 8, 0)), "the server was off for days: at its time");
        assert!(!due(&p("23:30", json!({ "lastTryAt": ms(at(10, 23, 45)), "lastRunAt": ms(at(11, 8, 0)) })), at(11, 8, 15)));
        assert!(!due(&p("23:30", json!({ "armedAt": ms(at(10, 23, 40)) })), at(11, 0, 15)), "turned on after its time");
        assert!(!due(&p("23:30", json!({})), at(11, 8, 0)), "not tried yesterday");
        assert!(due(&p("23:30", json!({ "lastRunAt": ms(at(20, 23, 30)) })), at(11, 23, 30)), "noted while the clock was wrong");
    }

    #[test]
    fn a_preview_before_the_footage_was_read_says_it_is_not_known() {
        let f = crate::footage::testing::on_core("policy-unknown");
        let clip = f.dir.join(CLIP);
        std::fs::create_dir_all(clip.parent().unwrap()).unwrap();
        std::fs::write(&clip, b"clip").unwrap();
        set(&f.app, &admin(), "car", &json!({ "keepDays": { "Recent": 30 } })).unwrap();
        let p = preview(&f.app, "car").unwrap();
        assert_eq!((&p["known"], &p["recordings"]), (&json!(false), &json!(0)));
        f.app.scan_now("car", false).unwrap();
        let p = preview(&f.app, "car").unwrap();
        assert!(p.get("known").is_none() && p["recordings"] == 1, "{p}");
    }

    #[test]
    fn a_preview_of_a_policy_not_saved_changes_nothing() {
        let f = with_a_clip("policy-unsaved");
        on_since_long(&f, json!({ "keepDays": { "Recent": 3650 } }));
        let before = f.kept("policy:car");
        let out = preview_unsaved(&f.app, "car", &json!({ "keepDays": { "Recent": "10" }, "binDays": 7 })).unwrap();
        assert_eq!((&out["preview"]["recordings"], &out["policy"]["keepDays"]["Recent"], &out["policy"]["binDays"], &out["policy"]["enabled"]), (&json!(1), &json!(10), &json!(7), &json!(true)));
        assert!(out["policy"].get(ARMED).is_none());
        assert_eq!(preview_unsaved(&f.app, "car", &json!({ "binDays": 0 })).unwrap_err().status, 400);
        assert_eq!(f.kept("policy:car"), before);
    }

    #[test]
    fn a_rule_that_never_ran_keeps_why_and_when_it_was_last_tried() {
        let f = with_a_clip("policy-never");
        on_since_long(&f, json!({}));
        note_run(&f.app, "car", None, json!({ "error": "x" })).unwrap();
        let p = get(&f.app, "car").unwrap();
        assert!(p["lastRunAt"].is_null() && p["lastTryAt"].is_number() && p["lastResult"]["error"] == "x", "{p}");
        // turned off and on again: a new start
        set(&f.app, &admin(), "car", &json!({ "enabled": false })).unwrap();
        assert_eq!(get(&f.app, "car").unwrap()["lastResult"]["error"], "x");
        set(&f.app, &admin(), "car", &json!({ "enabled": true })).unwrap();
        assert!(get(&f.app, "car").unwrap()["lastResult"].is_null());
        note_run(&f.app, "car", Some(5.0), json!({ "moved": 0 })).unwrap();
        assert!(get(&f.app, "car").unwrap().get("lastTryAt").is_none());
    }

    #[test]
    fn a_policy_first_runs_at_its_time_after_it_was_turned_on_or_changed() {
        use chrono::TimeZone;
        let at = |d: u32, h: u32, m: u32| chrono::Local.with_ymd_and_hms(2026, 1, d, h, m, 0).unwrap();
        let p = |armed: Option<chrono::DateTime<chrono::Local>>, ran: Option<chrono::DateTime<chrono::Local>>| json!({ "enabled": true, "runAt": "03:30", "armedAt": armed.map(|t| t.timestamp_millis()), "lastRunAt": ran.map(|t| t.timestamp_millis()) });
        assert!(!due(&p(Some(at(10, 20, 0)), None), at(10, 20, 1)), "on at 20:00: not within the minute");
        assert!(!due(&p(Some(at(10, 20, 0)), None), at(11, 3, 29)));
        assert!(due(&p(Some(at(10, 20, 0)), None), at(11, 3, 30)), "the next day at its time");
        assert!(due(&p(Some(at(10, 20, 0)), None), at(11, 9, 0)), "the server was off at its time");
        assert!(due(&p(Some(at(10, 2, 0)), None), at(10, 3, 30)), "on before its time: the same day");
        assert!(due(&p(None, None), at(10, 20, 1)), "one kept before this was noted runs as it did");
        assert!(!due(&p(None, Some(at(10, 3, 30))), at(10, 20, 1)), "once a day");
        // noted when it is turned on, its rule or its time changes; never in an answer
        let f = with_a_clip("policy-armed");
        let armed = || f.kept("policy:car").unwrap().get(ARMED).cloned();
        set(&f.app, &admin(), "car", &json!({ "keepDays": { "Recent": 30 } })).unwrap();
        assert_eq!(armed(), None, "off");
        let out = set(&f.app, &admin(), "car", &json!({ "enabled": true })).unwrap();
        assert!(armed().is_some_and(|t| t.is_number()) && out.get(ARMED).is_none() && get(&f.app, "car").unwrap().get(ARMED).is_none());
        let mut p = f.kept("policy:car").unwrap();
        p[ARMED] = json!(5);
        f.app.core.db().set("policy:car", &p).unwrap();
        set(&f.app, &admin(), "car", &json!({ "enabled": true, "keepDays": { "Recent": "30" } })).unwrap();
        assert_eq!(armed(), Some(json!(5)), "saved again with nothing changed");
        set(&f.app, &admin(), "car", &json!({ "runAt": "04:00" })).unwrap();
        assert_ne!(armed(), Some(json!(5)));
    }

    #[test]
    fn a_policy_turned_off_while_its_run_scans_moves_and_empties_nothing_and_stays_off() {
        let f = with_a_clip("policy-off");
        on_since_long(&f, json!({ "keepDays": { "Recent": 30 }, "binDays": 7 }));
        old_item(&f);
        // the run's scan waits to write while the policy is turned off
        let lock = f.app.footage.scan_lock("car");
        let writing = lock.writing.lock().unwrap();
        let app = f.app.clone();
        let run = std::thread::spawn(move || tick(&app, chrono::Local::now()));
        for _ in 0..400 {
            if f.app.state_of("car").is_some_and(|s| s.scanning) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(f.app.state_of("car").unwrap().scanning);
        set(&f.app, &admin(), "car", &json!({ "enabled": false, "binDays": null })).unwrap();
        drop(writing);
        assert!(run.join().unwrap());
        assert!(f.dir.join(CLIP).exists(), "nothing moved");
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_some(), "nothing emptied");
        let p = get(&f.app, "car").unwrap();
        assert_eq!((&p["enabled"], &p["binDays"], &p["keepDays"]["Recent"]), (&json!(false), &Value::Null, &json!(30)));
    }

    #[test]
    fn noting_a_run_changes_only_the_run_on_the_policy_as_it_is_now() {
        let f = with_a_clip("policy-note");
        on_since_long(&f, json!({ "binDays": 7 }));
        set(&f.app, &admin(), "car", &json!({ "enabled": false, "binDays": null })).unwrap();
        note_run(&f.app, "car", Some(123.0), json!({ "moved": 2 })).unwrap();
        let p = get(&f.app, "car").unwrap();
        assert_eq!((&p["enabled"], &p["binDays"], &p["lastRunAt"], &p["lastResult"]), (&json!(false), &Value::Null, &json!(123), &json!({ "moved": 2 })));
        note_run(&f.app, "car", None, json!({ "error": "x" })).unwrap();
        assert_eq!(get(&f.app, "car").unwrap()["lastRunAt"], 123, "a run to be tried again is not the day's");
        // a vehicle removed meanwhile gets no policy again
        note_run(&f.app, "gone", Some(1.0), json!({})).unwrap();
        assert_eq!(f.kept("policy:gone"), None);
        // emptying stops at the next item once the rule changed
        old_item(&f);
        let (deleted, bytes, stop) = purge(&f.app, "car", 7.0, js::now(), false, || Ok(false)).unwrap();
        assert_eq!((deleted, bytes), (0, 0));
        assert!(matches!(stop, Some(PurgeStop::RuleChanged)));
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_some());
        assert_eq!(empty_old(&f.app, "car", 7.0, js::now()).unwrap().0, 1);
    }

    #[test]
    fn what_cleanup_moved_and_someone_restored_is_protected_and_stays() {
        let f = with_a_clip("policy-restored");
        on_since_long(&f, json!({ "keepDays": { "Recent": 30 } }));
        assert_eq!(run(&f.app, "car", None).unwrap()["moved"].as_array().unwrap().len(), 1);
        assert!(!f.dir.join(CLIP).exists());
        let item = f.app.core.db().bin_items(Some("car")).unwrap()[0].id.clone();
        let out = super::super::bin::restore(&f.app, &item).unwrap();
        assert_eq!((&out["restored"], &out["protected"]), (&json!(1), &json!(true)));
        assert!(run(&f.app, "car", None).unwrap()["moved"].as_array().unwrap().is_empty());
        assert!(f.dir.join(CLIP).exists(), "not moved back");
    }

    #[test]
    fn a_run_says_how_many_old_bin_items_were_deleted_and_could_not_be() {
        let f = with_a_clip("policy-bin-failed");
        let told = |v: Value| (v["moved"].as_array().unwrap().len(), v["emptied"].clone(), v["binFailed"].clone());
        on_since_long(&f, json!({}));
        assert_eq!(told(run(&f.app, "car", None).unwrap()), (0, json!(0), json!(0)), "the bin is not emptied by this rule");
        on_since_long(&f, json!({ "binDays": 7 }));
        old_item(&f);
        let writable = |on: bool| f.app.vehicles.share("car").unwrap().set_state(|s| s.writable = Some(on));
        writable(false);
        assert_eq!(told(run(&f.app, "car", None).unwrap()), (0, json!(0), json!(1)));
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_some(), "still listed");
        writable(true);
        assert_eq!(told(run(&f.app, "car", None).unwrap()), (0, json!(1), json!(0)));
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_none());
    }

    #[test]
    fn a_full_disk_still_has_its_old_bin_items_emptied() {
        let f = with_a_clip("policy-full");
        on_since_long(&f, json!({ "keepDays": { "Recent": 30 }, "binDays": 7 }));
        old_item(&f);
        let state = |full: bool| f.app.vehicles.share("car").unwrap().set_state(|s| (s.writable, s.full) = (Some(false), full));
        state(false);
        assert_eq!(run(&f.app, "car", None).unwrap_err().status, 503);
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_some(), "not writable for another reason: nothing is deleted");
        state(true);
        let err = run(&f.app, "car", None).unwrap_err();
        assert!(err.status == 503 && err.message.contains("is full"), "the move waits: {}", err.message);
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_none(), "the bin is emptied");
        assert!(f.dir.join(CLIP).exists());
    }

    #[test]
    fn a_vehicle_added_under_a_removed_one_s_name_starts_without_its_cleanup_rule() {
        let f = with_a_clip("policy-readd");
        let rule = json!({ "keepDays": { "Recent": 7 }, "binDays": 7 });
        let source = json!({ "id": "car", "name": "Car", "source": { "type": "path", "path": f.dir.join("footage/car").to_string_lossy() } });
        // (left by a server that did not forget it)
        on_since_long(&f, rule);
        f.app.core.db().set("footageMount:car", &json!({ "source": "x", "mounts": [] })).unwrap();
        f.app.vehicles.remove("car").unwrap();
        f.app.vehicles.add(&source).unwrap();
        assert_eq!(get(&f.app, "car").unwrap(), default_policy());
        assert_eq!(f.kept("footageMount:car"), None);
        assert!(!tick(&f.app, chrono::Local::now()));
        assert!(f.dir.join(CLIP).exists());
    }
}
