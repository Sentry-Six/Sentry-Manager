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

/// The vehicle's policy: the default with what was saved over it (an error when it could not be read).
pub fn get(app: &App, vid: &str) -> Res<Value> {
    let mut out = default_policy().as_object().cloned().unwrap_or_default();
    if let Some(Value::Object(saved)) = app.core.db().get(&format!("policy:{vid}"))? {
        out.extend(saved);
    }
    if let Some(Value::Object(run)) = app.core.db().get(&format!("policy-result:{vid}"))? {
        for key in ["lastRunAt","lastResult"] {
            if let Some(value) = run.get(key) { out.insert(key.into(),value.clone()); }
        }
    }
    Ok(Value::Object(out))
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
    let prev = get(app, vid)?;
    let mut next = normalize(input, &prev)?;
    next["revision"] = json!(prev["revision"].as_u64().unwrap_or(0) + 1);
    if deletes_more(&prev, &next) {
        who.require_confirmed()?;
    }
    let mut settings = next.clone();
    for field in ["lastRunAt","lastResult"] { settings.as_object_mut().unwrap().remove(field); }
    // Migrate old inline statistics before removing them from the editable settings.
    if !prev["lastRunAt"].is_null() && app.core.db().get(&format!("policy-result:{vid}"))?.is_none() {
        app.core.db().set(&format!("policy-result:{vid}"), &json!({"lastRunAt":prev["lastRunAt"],"lastResult":prev["lastResult"]}))?;
    }
    app.core.db().set(&format!("policy:{vid}"), &settings)?;
    if rule_key(&prev) != rule_key(&next) || js::truthy(prev.get("enabled")) != js::truthy(next.get("enabled")) {
        let show = |p: &Value| json!({ "enabled": js::truthy(p.get("enabled")), "keepDays": p.get("keepDays"), "binDays": p.get("binDays"), "maxGB": p.get("maxGB") }).to_string();
        app.core.audit(Level::Info, &format!("Cleanup policy of {vid} changed: {} -> {}: {}", show(&prev), show(&next), who.by()));
    }
    Ok(next)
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
    let (vehicle, _, _) = super::bin::ready(app, vid)?;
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
            Some(PurgeStop::RuleChanged) => last["error"] = json!(changed().message),
            Some(PurgeStop::File(message)) => last["deleteError"] = json!(message),
            None => {}
        }
    }
    let saved = json!({"lastRunAt":js::now() as i64,"lastResult":last});
    if let Err(e) = app.core.db().set(&format!("policy-result:{vid}"), &saved) {
        app.core.log(
            "policies",
            Level::Warn,
            &format!("The cleanup of {vid} ran, but its last run was not noted (tried again in 15 minutes): {e}"),
        );
        app.footage.policy_retry.lock().unwrap().insert(vid.to_string(), js::now() + RETRY_MS);
        return Err(e.into());
    }
    let mut out = result.json();
    out["lastResult"] = last;
    Ok(out)
}

pub fn empty_old(app: &App, vid: &str, days: f64, now_ms: f64) -> Res<(usize, u64)> {
    purge(app, vid, days, now_ms, false, || Ok(true)).map(|(n, b, _)| (n, b))
}

enum PurgeStop {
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
    for item in app.core.db().bin_items(Some(vid))? {
        if item.held() || item.trashed_at >= before {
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

/// Called every minute: run the policies whose time has come (the server's local time, as Node).
/// Whether one ran (or tried to).
pub fn tick(app: &Arc<App>, now: chrono::DateTime<chrono::Local>) -> bool {
    let mut ran = false;
    for v in app.vehicles.list() {
        let key = format!("policy:{}", v.id);
        let p = match get(app, &v.id) {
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
        let hhmm = now.format("%H:%M").to_string();
        let ran_today = p.get("lastRunAt").and_then(Value::as_f64).filter(|t| *t != 0.0).is_some_and(|t| {
            use chrono::TimeZone;
            chrono::Local.timestamp_millis_opt(t as i64).single().is_some_and(|d| d.date_naive() == now.date_naive())
        });
        let run_at = p.get("runAt").map(js::string).unwrap_or_default();
        let waiting = app.footage.policy_retry.lock().unwrap().get(&v.id).is_some_and(|t| js::now() < *t);
        if hhmm.as_str() >= run_at.as_str() && !ran_today && !waiting {
            ran = true;
            if let Err(e) = run_policy(app, &v.id, Some(&p), true) {
                app.core.log("policies", Level::Warn, &format!("Policy for {} did not run: {}", v.name, e.message));
                let mut saved = Map::new();
                if e.status == 503 {
                    // (footage that cannot be reached now: tried again in 15 minutes, not tomorrow)
                    app.footage.policy_retry.lock().unwrap().insert(v.id.clone(), js::now() + RETRY_MS);
                } else {
                    saved.insert("lastRunAt".into(), json!(js::now() as i64));
                }
                saved.insert("lastResult".into(), json!({ "error": e.message }));
                // (not noted, it would run again at the next minute: in 15)
                if let Err(e) = app.core.db().set(&format!("policy-result:{}", v.id), &Value::Object(saved)) {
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
        set(&f.app, &admin(), "car", &json!({ "enabled": true, "runAt": "00:00" })).unwrap();
        f.db.conn().execute_batch("CREATE TEMP TRIGGER refused BEFORE INSERT ON settings WHEN NEW.key = 'policy-result:car' BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;").unwrap();
        let now = chrono::Local::now();
        assert!(tick(&f.app, now), "the day's run");
        assert_eq!(f.logged("its last run was not noted"), 1);
        assert!(!tick(&f.app, now), "not again at the next minute");
    }
}
