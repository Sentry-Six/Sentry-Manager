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

pub const CATEGORIES: [&str; 4] = ["Recent", "Sentry", "Saved", "Other"];

pub fn default_policy() -> Value {
    json!({ "enabled": false, "runAt": "03:30", "keepDays": { "Recent": null, "Sentry": null, "Saved": null, "Other": null },
        "binDays": null, "maxGB": null, "lastRunAt": null, "lastResult": null })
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
            days_between(if r.last_day.is_empty() { &r.day } else { &r.last_day }, &today) >= keep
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
    let mut p = stored(app, vid)?;
    if let Some(o) = p.as_object_mut() {
        if let Some(t) = ran_at {
            o.insert("lastRunAt".into(), json!(t as i64));
        }
        o.insert("lastResult".into(), result);
    }
    app.core.db().set(&format!("policy:{vid}"), &p)?;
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
    let _saving = saving();
    let prev = stored(app, vid)?;
    let mut next = normalize(input, &prev)?;
    if deletes_more(&prev, &next) {
        who.require_confirmed()?;
    }
    // (turned on or changed after its time today: it first runs tomorrow, not within the minute)
    let on = |p: &Value| js::truthy(p.get("enabled"));
    if on(&next) && (!on(&prev) || prev.get("runAt") != next.get("runAt") || rule_key(&prev) != rule_key(&next)) {
        next[ARMED] = json!(js::now() as i64);
    }
    app.core.db().set(&format!("policy:{vid}"), &next)?;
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
    let (Some(v), Some(inv)) = (app.vehicles.try_get(vid)?, app.state_of(vid).filter(|s| s.scanned)) else {
        return Ok(json!({ "recordings": 0, "bytes": 0, "byCategory": {} }));
    };
    let policy = get(app, vid)?;
    let recs = &inv.recordings;
    let mut hit: Vec<&Recording> = select_expired(recs, &policy, now_ms, &v.timezone);
    let mut over_limit = 0;
    let max_gb = js::number(policy.get("maxGB"));
    if js::truthy(policy.get("maxGB")) && max_gb.is_finite() {
        let limit = max_gb * 1024f64.powi(3);
        let chosen: std::collections::HashSet<&str> = hit.iter().map(|r| r.id.as_str()).collect();
        let mut total = recs.iter().map(|r| r.bytes as f64).sum::<f64>() - hit.iter().map(|r| r.bytes as f64).sum::<f64>();
        let mut oldest: Vec<&Recording> = recs.iter().filter(|r| !chosen.contains(r.id.as_str()) && !r.protected).collect();
        oldest.sort_by(|a, b| a.start_key.as_deref().unwrap_or("null").cmp(b.start_key.as_deref().unwrap_or("null")));
        for r in oldest {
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
    Ok(json!({ "recordings": hit.len(), "bytes": hit.iter().map(|r| r.bytes).sum::<u64>(), "byCategory": by, "overLimit": over_limit, "ids": hit.iter().map(|r| r.id.clone()).collect::<Vec<_>>() }))
}

fn changed() -> Fail {
    Fail::new(409, "The cleanup rule changed after you confirmed. Check it and run it again.")
}

/// Run the vehicle's policy now. `expect`: the policy the person confirmed; when the saved
/// one has changed since, nothing runs. The answer is the Recycle Bin move's.
pub fn run(app: &Arc<App>, vid: &str, expect: Option<&Value>) -> Res<Value> {
    run_as(app, vid, expect, false)
}

/// `run`; `daily`: the day's run, which also stops once the policy is turned off.
fn run_as(app: &Arc<App>, vid: &str, expect: Option<&Value>, daily: bool) -> Res<Value> {
    // (without one to expect, the rule as it is when the run starts)
    let rule = match expect {
        Some(e) => rule_key(e),
        None => rule_key(&get(app, vid)?),
    };
    let unchanged = || -> Res<bool> {
        let p = get(app, vid)?;
        Ok(rule_key(&p) == rule && (!daily || js::truthy(p.get("enabled"))))
    };
    if !unchanged()? {
        return Err(changed());
    }
    app.scan_now(vid, false)?;
    // (footage kept as the last scan saw it may be gone: what is there is not known to the limits)
    if app.state_of(vid).is_some_and(|s| s.kept > 0) {
        return Err(Fail::new(503, "Part of the footage could not be read, so the cleanup waits until it can."));
    }
    let ids: Vec<String> = preview(app, vid)?["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    // (checked once what would move is known: that came from the rule as it is now)
    if !unchanged()? {
        return Err(changed());
    }
    let moved = if ids.is_empty() { Ok(super::bin::Trashed::default()) } else { super::bin::trash(app, vid, &ids, "policy") };
    // (a full disk refuses the move, not the emptying of the bin below, which is what makes room)
    if let Err(e) = &moved {
        if e.status != 503 {
            return Err(e.clone());
        }
    }
    let policy = get(app, vid)?;
    // checked again right before anything is deleted for good
    if !unchanged()? {
        return Err(changed());
    }
    let bin_days = js::number(policy.get("binDays"));
    let emptied = if js::truthy(policy.get("binDays")) && bin_days.is_finite() { Some(empty_old(app, vid, bin_days, js::now(), &unchanged)?) } else { None };
    let result = moved?;
    let mut last = json!({ "moved": result.moved.len(), "skipped": result.skipped.len(), "bytes": result.bytes });
    if let Some((deleted, freed)) = emptied {
        last["emptied"] = json!(deleted);
        last["freed"] = json!(freed);
    }
    // (the run is done either way; not noted, it would run again at the next minute: in 15)
    if let Err(e) = note_run(app, vid, Some(js::now()), last) {
        app.core.log("policies", Level::Warn, &format!("The cleanup of {vid} ran, but its last run was not noted (tried again in 15 minutes): {e}"));
        app.footage.policy_retry.lock().unwrap().insert(vid.to_string(), js::now() + RETRY_MS);
    }
    Ok(result.json())
}

/// Delete for good what has been in the vehicle's Recycle Bin longer than `days`: (deleted, bytes).
/// An error when manager.db failed (what is left stays in the bin). `still`: whether the rule is
/// the one this began with, asked before each item: what is left stays once it is not.
fn empty_old(app: &App, vid: &str, days: f64, now_ms: f64, still: &dyn Fn() -> Res<bool>) -> Res<(usize, u64)> {
    let before = now_ms - days * 86_400_000.0;
    let mut deleted = 0;
    let mut bytes = 0;
    let mut stopped = None;
    for item in app.core.db().bin_items(Some(vid))? {
        if !(item.trashed_at < before) {
            continue;
        }
        if !still()? {
            app.core.log("policies", Level::Info, &format!("Recycle Bin of {vid}: the cleanup rule changed, so the rest stays"));
            break;
        }
        match super::bin::delete_files(app, &item.id) {
            Ok((b, kept)) => {
                bytes += b;
                if let Err(e) = kept {
                    stopped = Some(e);
                    break;
                }
                deleted += 1;
            }
            Err(e) => app.core.log("policies", Level::Warn, &format!("Recycle Bin: could not empty {}: {}", item.label, e.message)),
        }
    }
    if deleted > 0 {
        app.core.log("policies", Level::Info, &format!("Recycle Bin of {vid}: {deleted} item(s) older than {} days deleted", js::num_string(days)));
    }
    if let Some(e) = stopped {
        return Err(e.into());
    }
    Ok((deleted, bytes))
}

/// A run that met footage that cannot be reached now is tried again after this long.
const RETRY_MS: f64 = 15.0 * 60_000.0;

/// Whether the policy's time has come today: not run yet today, and neither turned on nor changed
/// today after its time (one that missed its time, the server being off, still runs).
fn due(p: &Value, now: chrono::DateTime<chrono::Local>) -> bool {
    use chrono::TimeZone;
    let at = |k: &str| p.get(k).and_then(Value::as_f64).filter(|t| *t != 0.0).and_then(|t| chrono::Local.timestamp_millis_opt(t as i64).single());
    let today = |d: &chrono::DateTime<chrono::Local>| d.date_naive() == now.date_naive();
    let run_at = p.get("runAt").map(js::string).unwrap_or_default();
    now.format("%H:%M").to_string() >= run_at && !at("lastRunAt").is_some_and(|d| today(&d)) && !at(ARMED).is_some_and(|d| today(&d) && d.format("%H:%M").to_string() > run_at)
}

/// Called every minute: run the policies whose time has come (the server's local time, as Node).
/// Whether one ran (or tried to).
pub fn tick(app: &Arc<App>, now: chrono::DateTime<chrono::Local>) -> bool {
    let mut ran = false;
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
        if due(&p, now) && !waiting {
            ran = true;
            if let Err(e) = run_as(app, &v.id, Some(&p), true) {
                if e == changed() {
                    // (someone turned it off or changed it meanwhile: the new rule runs at its own time)
                    app.core.log("policies", Level::Info, &format!("Policy for {}: changed while it ran, so the run stopped", v.name));
                    continue;
                }
                app.core.log("policies", Level::Warn, &format!("Policy for {} did not run: {}", v.name, e.message));
                let mut ran_at = Some(js::now());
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
        assert_eq!(p.to_string(), r#"{"enabled":true,"runAt":"04:05","keepDays":{"Recent":7,"Sentry":null,"Saved":null,"Other":null},"binDays":30,"maxGB":12.3,"lastRunAt":null,"lastResult":null}"#);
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
                FileEntry { rel: (*rel).into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2025-03-01".into(), camera: c.camera, event_id: c.event_id }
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
        f.db.conn().execute_batch("CREATE TEMP TRIGGER refused BEFORE UPDATE ON settings WHEN NEW.key = 'policy:car' BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;").unwrap();
        let now = chrono::Local::now();
        assert!(tick(&f.app, now), "the day's run");
        assert_eq!(f.logged("its last run was not noted"), 1);
        assert!(!tick(&f.app, now), "not again at the next minute");
    }

    /// A policy with `rule`, on at 00:00 as a server from before ARMED kept it: due now.
    fn on_since_long(f: &crate::footage::testing::OnCore, rule: Value) {
        let mut p = json!({ "enabled": true, "runAt": "00:00" });
        p.as_object_mut().unwrap().extend(rule.as_object().cloned().unwrap());
        f.app.core.db().set("policy:car", &p).unwrap();
    }

    const CLIP: &str = "footage/car/TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4";

    /// An item that has been in the Recycle Bin since 1970.
    fn old_item(f: &crate::footage::testing::OnCore) {
        let item = super::super::mdb::BinItem { id: "old-00000000".into(), vehicle_id: "car".into(), label: "old".into(), category: "Recent".into(), start_at: None, bytes: 1, files: vec![], trashed_at: 1.0, reason: "manual".into() };
        f.app.core.db().add_bin_item(&item).unwrap();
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
        assert_eq!(empty_old(&f.app, "car", 7.0, js::now(), &|| Ok(false)).unwrap(), (0, 0));
        assert!(f.app.core.db().bin_item("old-00000000").unwrap().is_some());
        assert_eq!(empty_old(&f.app, "car", 7.0, js::now(), &|| Ok(true)).unwrap().0, 1);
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
