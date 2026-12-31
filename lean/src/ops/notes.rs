//! Notifications (server/activity.js `Notifications`): raise, resolve,
//! dismiss, mark read, list, the notification rules (muted kinds), and the
//! share / disk alerts kept in step with a vehicle's share status. Every
//! change is announced on the live-update hub as `notifications`, except a
//! warning raised again unchanged. What manager.db did not keep is an error.

use super::ctx::{Level, OpsCtx, ShareStatus, VehicleInfo};
use super::health::{size, SPACE_HINT};
use super::store::{self, DbResult, Note};
use crate::core::db::level_rank;
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// index.js NOTIFY_KINDS: the kinds the rules list, in this order.
pub const NOTIFY_KINDS: [&str; 7] = ["share", "storage", "server", "health", "conversion", "update", "archive"];

/// A share that drops for a moment is retried quietly; only one still down
/// after this long raises an alert.
pub const SHARE_GRACE_MS: i64 = 10 * 60 * 1000;

/// A share's space alerts are raised below 10% free (critical below 5%) and, once open, cleared
/// only above these marks.
const SPACE_CLEAR_LOW: f64 = 0.11;
const SPACE_CLEAR_CRITICAL: f64 = 0.06;

/// The alerts raised again at every check while their condition holds (the vehicle's id follows
/// the colon): one dismissed stays away until the condition clears or turns worse.
const CONDITIONS: [&str; 3] = ["share:", "readonly:", "space:"];

/// A vehicle's other alerts: what the self-check found on its share.
const VEHICLE_CHECKS: [&str; 4] = ["health:share-", "health:write-", "health:space-", "health:warning-"];

/// Raised again at every start (or check) while they hold: a dismissal is kept for them too.
const LASTING: [&str; 2] = ["health:", FS_FULL];

/// The server's alert of a disk that is nearly full (the disk's label follows).
pub const FS_FULL: &str = "server:fs-full:";

/// The update notices: one dismissed stays away for that build only (the message names it).
const NOTICES: [&str; 2] = ["image-update", "image-update-critical"];

/// { key: level } of the dismissed alerts whose condition still holds (the settings table);
/// an update notice's is { level, message }.
const DISMISSED: &str = "notify-dismissed";

/// { notification id: when } of what a watch-only account read: its own, never the admins'.
fn read_key(user: &str) -> String {
    format!("notify-read:{user}")
}

/// Whether a dismissal of `key` is remembered.
fn is_condition(key: &str) -> bool {
    CONDITIONS.iter().chain(&LASTING).any(|p| key.starts_with(p)) || NOTICES.contains(&key)
}

fn dismissed(db: &Connection) -> DbResult<Map<String, Value>> {
    Ok(match store::get(db, DISMISSED)? {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    })
}

/// The condition of `key` is over (or worse than what was dismissed): it may be raised again.
fn forget_dismissed(db: &Connection, key: &str) -> DbResult<()> {
    if !is_condition(key) {
        return Ok(());
    }
    let mut m = dismissed(db)?;
    if m.shift_remove(key).is_some() {
        store::set(db, DISMISSED, &Value::Object(m))?;
    }
    Ok(())
}

struct Down {
    since: i64,
    timer: bool,
    vehicle: VehicleInfo,
    status: ShareStatus,
    generation: u64,
}

pub struct Notes {
    ctx: Arc<dyn OpsCtx>,
    share_grace_ms: i64,
    share_down: Mutex<HashMap<String, Down>>,
    generation: Mutex<u64>,
}

fn muted(ctx: &dyn OpsCtx) -> DbResult<Vec<String>> {
    let v = store::get_or(&ctx.read_db(), "notify-muted", json!([]))?;
    Ok(v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default())
}

impl Notes {
    pub fn new(ctx: Arc<dyn OpsCtx>) -> Arc<Notes> {
        Notes::with_grace(ctx, SHARE_GRACE_MS)
    }

    pub fn with_grace(ctx: Arc<dyn OpsCtx>, share_grace_ms: i64) -> Arc<Notes> {
        Arc::new(Notes { ctx, share_grace_ms, share_down: Mutex::new(HashMap::new()), generation: Mutex::new(0) })
    }

    /// A notification, unless its kind is muted, or it was dismissed and nothing got worse since
    /// (then None; it is still logged by the caller).
    pub fn raise(&self, n: &Note) -> DbResult<Option<i64>> {
        if muted(&*self.ctx)?.iter().any(|k| *k == n.kind) {
            return Ok(None);
        }
        let (id, changed) = {
            let db = self.ctx.db();
            if let Some(key) = n.dedupe_key.as_deref().filter(|k| is_condition(k)) {
                let mut m = dismissed(&db)?;
                if let Some(was) = m.get(key).cloned() {
                    let rank = level_rank(was["level"].as_str().or(was.as_str()).unwrap_or(""));
                    let same = !NOTICES.contains(&key) || was["message"].as_str() == n.message.as_deref();
                    if same && rank >= level_rank(&n.level) {
                        // (it eased: turning worse again is news)
                        if rank > level_rank(&n.level) && was.is_string() {
                            m.insert(key.to_string(), json!(n.level));
                            store::set(&db, DISMISSED, &Value::Object(m))?;
                        }
                        return Ok(None);
                    }
                    forget_dismissed(&db, key)?;
                }
            }
            store::notify(&db, n)?
        };
        if changed {
            self.ctx.announce("notifications");
        }
        Ok(Some(id))
    }

    /// As raise, but an open one that says something else (a newer build) is closed first, so the
    /// new one is unread again.
    pub fn raise_anew(&self, n: &Note) -> DbResult<Option<i64>> {
        if let Some(key) = &n.dedupe_key {
            let closed = {
                let db = self.ctx.db();
                if store::open_message(&db, key)?.is_some_and(|m| Some(&m) != n.message.as_ref()) { store::resolve(&db, key)? } else { 0 }
            };
            // (told here: the new one may not be raised, its kind is turned off)
            if closed > 0 {
                self.ctx.announce("notifications");
            }
        }
        self.raise(n)
    }

    /// Announced only when one was open: every share check (each 30 s) resolves what is in order,
    /// and each time the open pages are told, they load again. (A dismissal forgotten changes
    /// nothing they show.)
    pub fn resolve(&self, key: &str) -> DbResult<()> {
        let (closed, forgotten) = {
            let db = self.ctx.db();
            let closed = store::resolve(&db, key)?;
            (closed, forget_dismissed(&db, key))
        };
        if closed > 0 {
            self.ctx.announce("notifications");
        }
        forgotten
    }

    /// Closes the open ones under `prefix` whose key is not in `keep` (and forgets the dismissed ones).
    pub fn resolve_others(&self, prefix: &str, keep: &[String]) -> DbResult<()> {
        let mut keys = self.dismissed_keys(prefix)?;
        let open = store::open_keys(&self.ctx.read_db(), prefix)?;
        keys.extend(open);
        keys.iter().filter(|k| !keep.contains(k)).try_for_each(|k| self.resolve(k))
    }

    /// The dismissed alerts under `prefix` whose condition still holds, as far as is known.
    pub fn dismissed_keys(&self, prefix: &str) -> DbResult<Vec<String>> {
        let m = dismissed(&self.ctx.read_db())?;
        Ok(m.into_iter().map(|(k, _)| k).filter(|k| k.starts_with(prefix)).collect())
    }

    pub fn dismiss(&self, id: f64) -> DbResult<()> {
        {
            let db = self.ctx.db();
            let open = store::open_key(&db, id)?.filter(|(k, _)| is_condition(k));
            let message = match &open {
                Some((k, _)) if NOTICES.contains(&k.as_str()) => Some(store::open_message(&db, k)?),
                _ => None,
            };
            store::resolve_id(&db, id)?;
            if let Some((key, level)) = open {
                let mut m = dismissed(&db)?;
                let kept = match message {
                    Some(message) => json!({ "level": level, "message": message }),
                    None => json!(level),
                };
                m.insert(key, kept);
                store::set(&db, DISMISSED, &Value::Object(m))?;
            }
        }
        self.ctx.announce("notifications");
        Ok(())
    }

    /// A vehicle was removed: its alerts go, and an offline alert still waiting for its grace
    /// time is never raised.
    pub fn forget_vehicle(&self, id: &str) -> DbResult<()> {
        self.share_down.lock().unwrap().remove(id);
        {
            let db = self.ctx.db();
            for prefix in CONDITIONS.iter().chain(&VEHICLE_CHECKS) {
                let key = format!("{prefix}{id}");
                store::resolve(&db, &key)?;
                forget_dismissed(&db, &key)?;
            }
            // (and those with a key of another form, such as its failed conversions)
            store::resolve_vehicle(&db, id)?;
        }
        self.ctx.announce("notifications");
        Ok(())
    }

    /// The alerts left open by vehicles that are not among `ids` any more (removed before
    /// forget_vehicle was there).
    pub fn forget_missing(&self, ids: &[String]) -> DbResult<()> {
        let mut gone: Vec<String> = Vec::new();
        {
            let db = self.ctx.read_db();
            for prefix in CONDITIONS {
                for key in store::open_keys(&db, prefix)? {
                    let id = key[prefix.len()..].to_string();
                    if !ids.contains(&id) && !gone.contains(&id) {
                        gone.push(id);
                    }
                }
            }
            for id in store::open_vehicles(&db)? {
                if !ids.contains(&id) && !gone.contains(&id) {
                    gone.push(id);
                }
            }
        }
        gone.iter().try_for_each(|id| self.forget_vehicle(id))
    }

    pub fn mark_read(&self, ids: &[f64]) -> DbResult<()> {
        store::mark_read(&self.ctx.db(), ids)?;
        self.ctx.announce("notifications");
        Ok(())
    }

    pub fn list(&self, open: bool, vehicle: Option<&str>) -> DbResult<Vec<Value>> {
        store::list(&self.ctx.read_db(), open, 200, vehicle)
    }

    /// What a watch-only account read is noted for that account alone: an admin still sees it as new.
    pub fn mark_read_for(&self, user: &str, ids: &[f64]) -> DbResult<()> {
        {
            let db = self.ctx.db();
            let mut mine = store::get_or(&db, &read_key(user), json!({}))?.as_object().cloned().unwrap_or_default();
            // (only those still listed are kept, so it never grows)
            let listed: Vec<String> = store::list(&db, false, 200, None)?.iter().map(|n| n["id"].to_string()).collect();
            mine.retain(|id, _| listed.contains(id));
            for id in ids.iter().filter(|x| x.is_finite()).map(|x| (*x as i64).to_string()).filter(|id| listed.contains(id)) {
                mine.entry(id).or_insert_with(|| json!(store::now_ms()));
            }
            store::set(&db, &read_key(user), &Value::Object(mine))?;
        }
        self.ctx.announce("notifications");
        Ok(())
    }

    /// `list` for a watch-only account: what it read itself is read too.
    pub fn list_for(&self, user: &str, open: bool, vehicle: Option<&str>) -> DbResult<Vec<Value>> {
        let mut out = self.list(open, vehicle)?;
        let mine = store::get_or(&self.ctx.read_db(), &read_key(user), json!({}))?;
        for n in &mut out {
            let at = mine[n["id"].to_string().as_str()].clone();
            if n["readAt"].is_null() && !at.is_null() {
                n["readAt"] = at;
            }
        }
        Ok(out)
    }

    /// GET and PUT /api/notification-rules
    pub fn rules(&self) -> DbResult<Value> {
        let m = muted(&*self.ctx)?;
        Ok(json!({ "rules": NOTIFY_KINDS.iter().map(|k| json!({ "kind": k, "on": !m.iter().any(|x| x == k) })).collect::<Vec<_>>() }))
    }

    /// The kinds sent as true or false are turned on or off, the others stay as they are (a page
    /// opened earlier never undoes another one's change); returns the muted list.
    pub fn set_rules(&self, body: &Value) -> DbResult<Vec<String>> {
        let db = self.ctx.db();
        let was = store::get_or(&db, "notify-muted", json!([]))?;
        let was_off = |k: &str| was.as_array().is_some_and(|a| a.iter().any(|x| x == k));
        let muted: Vec<String> = NOTIFY_KINDS.iter().filter(|k| body["rules"][**k].as_bool().map_or_else(|| was_off(**k), |on| !on)).map(|k| k.to_string()).collect();
        store::set(&db, "notify-muted", &json!(muted))?;
        Ok(muted)
    }

    fn raise_share_down(self: &Arc<Self>, id: &str) -> DbResult<()> {
        let (vehicle, status, since) = {
            let map = self.share_down.lock().unwrap();
            let Some(d) = map.get(id) else { return Ok(()) };
            (d.vehicle.clone(), d.status.clone(), d.since)
        };
        let mins = ((store::now_ms() - since) as f64 / 60000.0).round() as i64;
        let mut parts = vec![format!("Not reachable for {mins} minute{}; still retrying.", if mins == 1 { "" } else { "s" })];
        parts.extend(status.last_error.clone().filter(|s| !s.is_empty()));
        parts.extend(status.hint.clone().filter(|s| !s.is_empty()));
        self.raise(
            &Note::new("share", "critical", format!("{}: footage share is offline", vehicle.name))
                .vehicle(&vehicle.id)
                .key(format!("share:{}", vehicle.id))
                .message(parts.join(" ")),
        )?;
        Ok(())
    }

    /// Keeps the share and disk alerts in step with a vehicle's share status. An error when an
    /// alert could not be kept (the later one of the grace timer is logged).
    pub fn sync_share(self: &Arc<Self>, vehicle: &VehicleInfo, status: Option<&ShareStatus>) -> DbResult<()> {
        let Some(status) = status else { return Ok(()) };
        let key = format!("share:{}", vehicle.id);
        if !status.healthy {
            let now = store::now_ms();
            let (since, has_timer, generation) = {
                let mut map = self.share_down.lock().unwrap();
                let gen = {
                    let mut g = self.generation.lock().unwrap();
                    *g += 1;
                    *g
                };
                let d = map.entry(vehicle.id.clone()).or_insert_with(|| Down { since: now, timer: false, vehicle: vehicle.clone(), status: status.clone(), generation: gen });
                d.vehicle = vehicle.clone();
                d.status = status.clone();
                (d.since, d.timer, d.generation)
            };
            if now - since >= self.share_grace_ms {
                self.raise_share_down(&vehicle.id)?;
            } else if !has_timer {
                if let Some(d) = self.share_down.lock().unwrap().get_mut(&vehicle.id) {
                    d.timer = true;
                }
                let me = Arc::clone(self);
                let id = vehicle.id.clone();
                let wait = (self.share_grace_ms - (now - since)).max(0) as u64;
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(wait));
                    // still the same outage (not cleared and down again in between)
                    let same = me.share_down.lock().unwrap().get(&id).map(|d| d.generation) == Some(generation);
                    if same {
                        if let Err(e) = me.raise_share_down(&id) {
                            me.ctx.log("server", Level::Error, &format!("The offline alert of {id} could not be kept: {e}"));
                        }
                    }
                });
            }
        } else {
            self.share_down.lock().unwrap().remove(&vehicle.id);
            self.resolve(&key)?;
        }

        let ro_key = format!("readonly:{}", vehicle.id);
        if status.healthy && status.read_only {
            self.raise(&Note::new("share", "info", format!("{}: footage is mounted read-only", vehicle.name)).vehicle(&vehicle.id).key(&ro_key).message(
                "It is only read: conversions, the Recycle Bin, cleanup and restore are off until it is mounted read-write.",
            ))?;
        } else if status.healthy && status.writable == Some(false) && status.full {
            // (a full share is no matter of permissions)
            let hint = status.hint.as_deref().filter(|h| !h.is_empty()).unwrap_or("Empty the Recycle Bin, or free some space on it.");
            self.raise(
                &Note::new("share", "warning", format!("{}: share is full", vehicle.name))
                    .vehicle(&vehicle.id)
                    .key(&ro_key)
                    .message(format!("Nothing more can be saved on it. {hint}")),
            )?;
        } else if status.healthy && status.writable == Some(false) {
            self.raise(
                &Note::new("share", "warning", format!("{}: share is read-only", vehicle.name))
                    .vehicle(&vehicle.id)
                    .key(&ro_key)
                    .message(status.last_error.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "Conversions, trash and restore need write access.".into())),
            )?;
        } else if status.writable == Some(true) {
            self.resolve(&ro_key)?;
        }

        let space_key = format!("space:{}", vehicle.id);
        if let (Some(total), Some(free)) = (status.total_bytes.filter(|t| *t != 0.0), status.free_bytes) {
            let ratio = free / total;
            let pct = super::js::to_fixed(ratio * 100.0, 1);
            // (an alert open stays open until there is clearly more room again: free space that
            // hovers around a mark never opens a new unread alert on every crossing)
            // (one dismissed counts as open: its marks stay the same)
            let (open, said) = {
                let db = self.ctx.read_db();
                let mut level = store::open_level(&db, &space_key)?;
                if level.is_none() {
                    level = dismissed(&db)?.get(&space_key).and_then(Value::as_str).map(String::from);
                }
                (level, store::open_message(&db, &space_key)?)
            };
            // (none of the advice can be followed on a share that is only read)
            let advice = if status.read_only { String::new() } else { format!(" {SPACE_HINT}") };
            // (the open alert's words stay until the percent changes: the free size alone moves at
            // nearly every check while footage arrives, and each change is told to every open page)
            let rest = format!(" free of {} ({pct}%).{advice}", size(total));
            let message = said.filter(|m| m.ends_with(&rest)).unwrap_or_else(|| format!("{}{rest}", size(free)));
            let critical = ratio < 0.05 || (open.as_deref() == Some("critical") && ratio < SPACE_CLEAR_CRITICAL);
            let low = ratio < 0.1 || (open.is_some() && ratio < SPACE_CLEAR_LOW);
            if critical {
                self.raise(&Note::new("storage", "critical", format!("{}: share almost full", vehicle.name)).vehicle(&vehicle.id).key(&space_key).message(message))?;
            } else if low {
                self.raise(&Note::new("storage", "warning", format!("{}: share running low on space", vehicle.name)).vehicle(&vehicle.id).key(&space_key).message(message))?;
            } else {
                self.resolve(&space_key)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::testing::FakeCtx;

    #[test]
    fn muted_kinds_are_not_raised_and_rules_answer_in_order() {
        let ctx = FakeCtx::new();
        let notes = Notes::new(ctx.clone());
        assert_eq!(notes.rules().unwrap()["rules"].as_array().unwrap().len(), 7);
        assert_eq!(notes.set_rules(&json!({ "rules": { "update": false, "share": true, "bogus": false } })).unwrap(), vec!["update".to_string()]);
        assert_eq!(notes.rules().unwrap()["rules"][5], json!({ "kind": "update", "on": false }));
        assert_eq!(notes.raise(&Note::new("update", "info", "x").key("image-update")).unwrap(), None);
        assert!(notes.raise(&Note::new("share", "info", "x")).unwrap().is_some());
        assert_eq!(notes.list(false, None).unwrap().len(), 1);
        assert!(ctx.announced().contains(&"notifications".to_string()));
    }

    #[test]
    fn a_rule_not_sent_stays_as_it_is() {
        let notes = Notes::new(FakeCtx::new());
        notes.set_rules(&json!({ "rules": { "update": false } })).unwrap();
        assert_eq!(notes.set_rules(&json!({ "rules": { "storage": false } })).unwrap(), ["storage", "update"]);
        assert_eq!(notes.set_rules(&json!({ "rules": { "update": true } })).unwrap(), ["storage"]);
        assert_eq!(notes.set_rules(&json!({ "rules": { "update": "no" } })).unwrap(), ["storage"]);
        // every kind sent (an older page): as before
        let all: Map<String, Value> = NOTIFY_KINDS.iter().map(|k| (k.to_string(), json!(*k != "share"))).collect();
        assert_eq!(notes.set_rules(&json!({ "rules": all })).unwrap(), ["share"]);
    }

    #[test]
    fn share_alerts_follow_the_status() {
        let ctx = FakeCtx::new();
        let notes = Notes::with_grace(ctx.clone(), 0);
        let v = VehicleInfo { id: "car".into(), name: "Car".into(), ..Default::default() };
        let down = ShareStatus { healthy: false, last_error: Some("Host is down".into()), ..Default::default() };
        notes.sync_share(&v, Some(&down)).unwrap();
        let open = notes.list(true, None).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0]["title"], "Car: footage share is offline");
        assert_eq!(open[0]["message"], "Not reachable for 0 minutes; still retrying. Host is down");
        let up = ShareStatus { healthy: true, writable: Some(true), free_bytes: Some(4.0), total_bytes: Some(100.0), ..Default::default() };
        notes.sync_share(&v, Some(&up)).unwrap();
        let open = notes.list(true, None).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0]["title"], "Car: share almost full");
        assert_eq!(open[0]["message"], "0 MB free of 0 MB (4.0%). Empty the Recycle Bin, convert footage, or set a policy to move old footage out.");
        let ro = ShareStatus { healthy: true, read_only: true, writable: Some(false), free_bytes: Some(8.0), total_bytes: Some(100.0), ..Default::default() };
        notes.sync_share(&v, Some(&ro)).unwrap();
        let titles: Vec<String> = notes.list(true, None).unwrap().iter().map(|n| n["title"].as_str().unwrap().to_string()).collect();
        assert!(titles.contains(&"Car: footage is mounted read-only".to_string()));
        assert!(titles.contains(&"Car: share running low on space".to_string()));
    }

    #[test]
    fn a_low_share_says_how_much_is_left_and_is_told_again_only_when_the_percent_changes() {
        const GB: f64 = 1024.0 * 1024.0 * 1024.0;
        let ctx = FakeCtx::new();
        let notes = Notes::with_grace(ctx.clone(), 0);
        let told = || std::mem::take(&mut *ctx.announced.lock().unwrap()).len();
        let at = |gb: f64, read_only: bool| {
            notes.sync_share(&car(), Some(&ShareStatus { healthy: true, read_only, writable: Some(!read_only), free_bytes: Some(gb * GB), total_bytes: Some(2000.0 * GB), ..Default::default() })).unwrap();
            notes.list(true, None).unwrap().into_iter().find(|n| n["dedupeKey"] == "space:car").unwrap()["message"].as_str().unwrap().to_string()
        };
        let first = "160.0 GB free of 2000.0 GB (8.0%). Empty the Recycle Bin, convert footage, or set a policy to move old footage out.";
        assert_eq!((at(160.0, false).as_str(), told()), (first, 1));
        assert_eq!((at(159.5, false).as_str(), told()), (first, 0), "a little less is no news");
        assert!(at(150.0, false).starts_with("150.0 GB free of 2000.0 GB (7.5%). "));
        assert!(at(80.0, false).starts_with("80.0 GB free of 2000.0 GB (4.0%). "));
        assert_eq!(rows(&notes, true), 1);
        // only read: nothing of the advice can be done there
        assert_eq!(at(80.0, true), "80.0 GB free of 2000.0 GB (4.0%).");
    }

    #[test]
    fn the_pages_are_told_of_an_alert_that_closed_and_not_at_every_share_check() {
        let ctx = FakeCtx::new();
        let notes = Notes::with_grace(ctx.clone(), 0);
        let told = || std::mem::take(&mut *ctx.announced.lock().unwrap()).len();
        for _ in 0..3 {
            notes.sync_share(&car(), Some(&free(50.0))).unwrap();
        }
        assert_eq!(told(), 0, "nothing was open");
        notes.sync_share(&car(), Some(&free(8.0))).unwrap();
        assert_eq!(told(), 1);
        notes.sync_share(&car(), Some(&free(50.0))).unwrap();
        assert_eq!((told(), rows(&notes, true)), (1, 0), "closed");
        notes.sync_share(&car(), Some(&free(50.0))).unwrap();
        assert_eq!(told(), 0);
        // one dismissed was told then; that it may come back is no news
        notes.sync_share(&car(), Some(&free(8.0))).unwrap();
        dismiss_all(&notes);
        told();
        notes.sync_share(&car(), Some(&free(50.0))).unwrap();
        assert_eq!(told(), 0);
        notes.sync_share(&car(), Some(&free(8.0))).unwrap();
        assert_eq!(rows(&notes, true), 1, "forgotten all the same");
    }

    #[test]
    fn a_notice_closed_for_one_that_is_turned_off_is_told() {
        let ctx = FakeCtx::new();
        let notes = Notes::new(ctx.clone());
        let build = |n: &str| Note::new("update", "info", "An update").key("image-update").message(format!("Build {n}"));
        notes.raise(&build("131")).unwrap();
        notes.set_rules(&json!({ "rules": { "update": false } })).unwrap();
        ctx.announced.lock().unwrap().clear();
        assert_eq!(notes.raise_anew(&build("132")).unwrap(), None);
        assert_eq!((rows(&notes, true), ctx.announced().len()), (0, 1));
    }

    #[test]
    fn space_hovering_near_a_mark_keeps_one_alert() {
        let ctx = FakeCtx::new();
        let notes = Notes::with_grace(ctx.clone(), 0);
        let v = VehicleInfo { id: "car".into(), name: "Car".into(), ..Default::default() };
        let at = |free: f64| ShareStatus { healthy: true, writable: Some(true), free_bytes: Some(free), total_bytes: Some(1000.0), ..Default::default() };
        let open = |notes: &Notes| notes.list(true, None).unwrap().iter().map(|n| (n["level"].as_str().unwrap().to_string(), n["title"].as_str().unwrap().to_string())).collect::<Vec<_>>();
        notes.sync_share(&v, Some(&at(500.0))).unwrap();
        notes.sync_share(&v, Some(&at(98.0))).unwrap();
        assert_eq!(open(&notes), vec![("warning".to_string(), "Car: share running low on space".to_string())]);
        for free in [102.0, 99.0, 105.0, 101.0] {
            notes.sync_share(&v, Some(&at(free))).unwrap();
            assert_eq!(open(&notes).len(), 1, "{free}: still the one alert");
        }
        assert_eq!(notes.list(false, None).unwrap().len(), 1, "no new row for each crossing");
        notes.sync_share(&v, Some(&at(40.0))).unwrap();
        assert_eq!(open(&notes)[0].0, "critical");
        notes.sync_share(&v, Some(&at(55.0))).unwrap();
        assert_eq!(open(&notes)[0].0, "critical", "critical until clearly above 5%");
        notes.sync_share(&v, Some(&at(70.0))).unwrap();
        assert_eq!(open(&notes)[0].0, "warning");
        notes.sync_share(&v, Some(&at(115.0))).unwrap();
        assert!(open(&notes).is_empty(), "cleared above 11%");
        notes.sync_share(&v, Some(&at(105.0))).unwrap();
        assert!(open(&notes).is_empty(), "between the marks nothing opens");
    }

    fn car() -> VehicleInfo {
        VehicleInfo { id: "car".into(), name: "Car".into(), ..Default::default() }
    }

    fn free(pct: f64) -> ShareStatus {
        ShareStatus { healthy: true, writable: Some(true), free_bytes: Some(pct), total_bytes: Some(100.0), ..Default::default() }
    }

    fn rows(notes: &Notes, open: bool) -> usize {
        notes.list(open, None).unwrap().len()
    }

    fn dismiss_all(notes: &Notes) {
        for n in notes.list(true, None).unwrap() {
            notes.dismiss(n["id"].as_f64().unwrap()).unwrap();
        }
    }

    #[test]
    fn a_dismissed_share_alert_stays_away_until_its_condition_clears_or_worsens() {
        let ctx = FakeCtx::new();
        let notes = Notes::with_grace(ctx.clone(), 0);
        let v = car();
        // mounted read-only
        let ro = ShareStatus { healthy: true, read_only: true, writable: Some(false), ..Default::default() };
        notes.sync_share(&v, Some(&ro)).unwrap();
        dismiss_all(&notes);
        for _ in 0..3 {
            notes.sync_share(&v, Some(&ro)).unwrap();
        }
        assert_eq!((rows(&notes, true), rows(&notes, false)), (0, 1), "not raised again at each check");
        // (a restart keeps it)
        let notes = Notes::with_grace(ctx.clone(), 0);
        notes.sync_share(&v, Some(&ro)).unwrap();
        assert_eq!(rows(&notes, false), 1);
        // low on space: dismissed, then almost full is news
        notes.sync_share(&v, Some(&free(8.0))).unwrap();
        dismiss_all(&notes);
        for pct in [8.0, 10.5, 9.0] {
            notes.sync_share(&v, Some(&free(pct))).unwrap();
        }
        assert_eq!((rows(&notes, true), rows(&notes, false)), (0, 2));
        notes.sync_share(&v, Some(&free(4.0))).unwrap();
        assert_eq!(notes.list(true, None).unwrap()[0]["level"], "critical");
        dismiss_all(&notes);
        notes.sync_share(&v, Some(&free(4.0))).unwrap();
        assert_eq!((rows(&notes, true), rows(&notes, false)), (0, 3));
        // cleared, then low again: a new one
        notes.sync_share(&v, Some(&free(50.0))).unwrap();
        notes.sync_share(&v, Some(&free(8.0))).unwrap();
        assert_eq!((rows(&notes, true), rows(&notes, false)), (1, 4));
        // offline: dismissed, back up, down again
        let down = ShareStatus::default();
        notes.sync_share(&v, Some(&down)).unwrap();
        dismiss_all(&notes);
        notes.sync_share(&v, Some(&down)).unwrap();
        assert_eq!(rows(&notes, true), 0);
        notes.sync_share(&v, Some(&ShareStatus { healthy: true, ..Default::default() })).unwrap();
        notes.sync_share(&v, Some(&down)).unwrap();
        assert_eq!(rows(&notes, true), 1);
    }

    #[test]
    fn a_dismissed_alert_that_eased_is_news_when_it_turns_worse_again() {
        let notes = Notes::with_grace(FakeCtx::new(), 0);
        let at = |pct: f64| notes.sync_share(&car(), Some(&free(pct))).unwrap();
        at(4.0);
        dismiss_all(&notes);
        for pct in [5.5, 4.0] {
            at(pct);
            assert_eq!(rows(&notes, false), 1, "{pct}: hovering at the mark is no news");
        }
        at(8.0);
        assert_eq!(rows(&notes, false), 1, "better is no news");
        at(3.0);
        let open = notes.list(true, None).unwrap();
        assert_eq!((open.len(), &open[0]["level"], &open[0]["title"]), (1, &json!("critical"), &json!("Car: share almost full")));
    }

    #[test]
    fn a_dismissed_update_notice_stays_away_for_its_build_only() {
        let ctx = FakeCtx::new();
        let notes = Notes::new(ctx.clone());
        for (key, level) in [("image-update", "info"), ("image-update-critical", "critical")] {
            let build = |n: &str| Note::new("update", level, "An update").key(key).message(format!("Build {n}"));
            let before = rows(&notes, false);
            notes.raise_anew(&build("131")).unwrap();
            dismiss_all(&notes);
            // (after a restart too)
            let again = Notes::new(ctx.clone());
            assert_eq!(again.raise_anew(&build("131")).unwrap(), None);
            assert_eq!(again.raise(&build("131")).unwrap(), None);
            assert_eq!((rows(&notes, true), rows(&notes, false)), (0, before + 1), "{key}");
            assert!(notes.raise_anew(&build("132")).unwrap().is_some(), "{key}: a newer build is news");
            dismiss_all(&notes);
            notes.resolve(key).unwrap();
            assert!(notes.raise_anew(&build("132")).unwrap().is_some(), "{key}: installed, then out again");
            dismiss_all(&notes);
        }
    }

    #[test]
    fn a_full_share_is_called_full_not_read_only() {
        let notes = Notes::with_grace(FakeCtx::new(), 0);
        let st = |full: bool| ShareStatus { healthy: true, writable: Some(false), full, hint: full.then(|| "Empty the Recycle Bin.".to_string()), ..Default::default() };
        let one = || notes.list(true, None).unwrap()[0].clone();
        notes.sync_share(&car(), Some(&st(false))).unwrap();
        assert_eq!(one()["title"], "Car: share is read-only");
        notes.sync_share(&car(), Some(&st(true))).unwrap();
        assert_eq!(rows(&notes, true), 1, "the same alert, with its new reason");
        assert_eq!(one()["title"], "Car: share is full");
        assert_eq!(one()["message"], "Nothing more can be saved on it. Empty the Recycle Bin.");
    }

    #[test]
    fn a_read_warning_that_turns_critical_is_unread_again() {
        let notes = Notes::with_grace(FakeCtx::new(), 0);
        let one = || notes.list(true, None).unwrap()[0].clone();
        notes.sync_share(&car(), Some(&free(8.0))).unwrap();
        let first = one()["id"].as_i64().unwrap();
        notes.mark_read(&[first as f64]).unwrap();
        notes.sync_share(&car(), Some(&free(4.0))).unwrap();
        let worse = one();
        assert_eq!((rows(&notes, true), &worse["level"], &worse["readAt"]), (1, &json!("critical"), &Value::Null));
        assert!(worse["id"].as_i64().unwrap() > first);
        notes.mark_read(&[worse["id"].as_f64().unwrap()]).unwrap();
        notes.sync_share(&car(), Some(&free(4.1))).unwrap();
        assert!(one()["id"] == worse["id"] && one()["readAt"].is_i64(), "only its text changed");
        notes.sync_share(&car(), Some(&free(7.0))).unwrap();
        assert!(one()["level"] == "warning" && one()["readAt"].is_i64(), "better is no news");
    }

    #[test]
    fn a_removed_vehicle_takes_its_alerts_with_it() {
        let notes = Notes::with_grace(FakeCtx::new(), 150);
        notes.sync_share(&car(), Some(&ShareStatus::default())).unwrap();
        notes.forget_vehicle("car").unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(rows(&notes, false), 0, "the offline alert waiting for its time never comes");
        for id in ["car", "two"] {
            for p in CONDITIONS.iter().chain(&VEHICLE_CHECKS) {
                notes.raise(&Note::new("share", "warning", "x").key(format!("{p}{id}"))).unwrap();
            }
        }
        let open = || notes.list(true, None).unwrap().iter().map(|n| n["dedupeKey"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        notes.forget_vehicle("car").unwrap();
        let left = open();
        assert!(left.len() == 7 && left.iter().all(|k| k.ends_with("two")), "{left:?}");
        // left over from before: closed at the start
        notes.raise(&Note::new("storage", "warning", "Gone").key("space:gone")).unwrap();
        for id in ["gone", "gone2", "two"] {
            notes.raise(&Note::new("conversion", "warning", "x").vehicle(id).key(format!("conversion-failed:auto:{id}"))).unwrap();
        }
        notes.forget_missing(&["two".to_string()]).unwrap();
        let left = open();
        assert!(left.len() == 8 && left.iter().all(|k| k.ends_with("two")), "{left:?}");
        notes.forget_vehicle("two").unwrap();
        assert!(open().is_empty());
    }

    #[test]
    fn a_short_drop_waits_for_the_grace_time() {
        let ctx = FakeCtx::new();
        let notes = Notes::with_grace(ctx.clone(), 60_000);
        let v = VehicleInfo { id: "car".into(), name: "Car".into(), ..Default::default() };
        notes.sync_share(&v, Some(&ShareStatus { healthy: false, ..Default::default() })).unwrap();
        assert!(notes.list(true, None).unwrap().is_empty(), "nothing yet");
        notes.sync_share(&v, Some(&ShareStatus { healthy: true, ..Default::default() })).unwrap();
        assert!(notes.list(true, None).unwrap().is_empty());
    }

    #[test]
    fn rules_that_cannot_be_read_raise_nothing_and_are_an_error() {
        let ctx = FakeCtx::new();
        let notes = Notes::new(ctx.clone());
        ctx.db().execute_batch("CREATE TABLE gone (x); ALTER TABLE settings RENAME TO settings_kept; CREATE VIEW settings AS SELECT * FROM gone; DROP TABLE gone;").unwrap();
        assert!(notes.raise(&Note::new("share", "warning", "x").key("k")).is_err(), "never raised past rules it could not read");
        assert!(notes.rules().is_err() && notes.set_rules(&json!({ "rules": {} })).is_err());
        assert!(store::list(&ctx.db(), true, 200, None).unwrap().is_empty());
    }
}
