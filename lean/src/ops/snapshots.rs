//! Database snapshots (server/snapshots.js): once a day a consistent copy of
//! manager.db goes to data/snapshots/manager-YYYY-MM-DD.db (VACUUM INTO, safe
//! while the app runs); the newest 7 are kept. A copy made by hand on a day
//! that has one already gets a name of its own, manager-YYYY-MM-DD-HHMMSS.db
//! (the newest 7 of those are kept apart). Restoring puts the chosen one
//! next to the database as manager.db.restore and restarts; at the next
//! start, before the database is opened, `apply_pending_restore` moves the
//! current one aside (manager.db.before-restore) and puts the snapshot in
//! its place.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const KEEP: usize = 7;

/// Room a copy needs beside the database's own size.
const SPARE: f64 = 64.0 * 1024.0 * 1024.0;
/// Daily copies that always stay when room is made for a new one.
const ALWAYS: usize = 2;

/// A snapshot's name as (day, time): the time (HHMMSS, UTC) only for one made by hand
/// beside the day's own, else "".
fn snapshot_parts(name: &str) -> Option<(&str, &str)> {
    let stamp = name.strip_prefix("manager-")?.strip_suffix(".db")?;
    let b = stamp.as_bytes();
    let dash = |i: usize| matches!(i, 4 | 7 | 10);
    let ok = matches!(b.len(), 10 | 17) && b.iter().enumerate().all(|(i, c)| if dash(i) { *c == b'-' } else { c.is_ascii_digit() });
    // (all ASCII by now, so the cuts are on characters)
    ok.then(|| (&stamp[..10], stamp.get(11..).unwrap_or("")))
}

fn snapshot_day(name: &str) -> Option<&str> {
    snapshot_parts(name).map(|(day, _)| day)
}

/// Why a restored cleanup policy is off (its last result, which the Policies pages show).
const HELD: &str = "Cleanup was turned off because the database was restored from a snapshot. Check the rule, then turn it on again.";

/// The settings whose tokens let another device in without an account: its key, the list in it
/// and the token's hash in an entry (or in the setting itself: one token).
const LINKS: [(&str, &str, &str, &str); 4] = [
    ("can", "tokens", "hash", "CAN Bridge tokens"),
    ("can-now", "", "tokenHash", "the Stream Deck link"),
    ("nodeWorker", "mains", "tokenHash", "paired main servers"),
    ("metrics", "", "tokenHash", "the metrics token"),
];

/// The security rules and the addresses shut out: they stay as they are now.
const RULES: [&str; 2] = [crate::core::access::KEY_SETTINGS, crate::core::access::KEY_BANS];
/// What an account's two-step sign-in is made of, taken together.
const TWO_STEP: [&str; 3] = ["totp", "recovery", "recoveryV"];
const NODES: &str = crate::nodes::main_side::SETTINGS_KEY;

/// Each account with when it was made and its record (empty: none yet). One whose record cannot
/// be read is left out.
type AccountList = HashMap<String, (i64, Map<String, Value>)>;

fn accounts(db: &rusqlite::Connection) -> rusqlite::Result<AccountList> {
    let mut q = db.prepare("SELECT u.username, u.created_at, s.value FROM users u LEFT JOIN settings s ON s.key = 'account:' || u.username")?;
    let rows: Vec<(String, i64, Option<String>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(name, made, text)| {
            let record = match text.map(|t| serde_json::from_str::<Value>(&t)) {
                None | Some(Ok(Value::Null)) => Map::new(),
                Some(Ok(Value::Object(m))) => m,
                _ => return None,
            };
            Some((name, (made, record)))
        })
        .collect())
}

/// The setting as it is stored; None when there is none or it cannot be read.
fn setting(db: &rusqlite::Connection, key: &str) -> Option<Value> {
    let text: String = db.query_row("SELECT value FROM settings WHERE key = ?", [key], |r| r.get(0)).ok()?;
    serde_json::from_str(&text).ok()
}

/// The token hashes a link setting holds (a `can` from before its list: one token).
fn hashes(v: &Value, list: &str, hash: &str) -> Vec<String> {
    let one = v["tokenHash"].as_str().map(String::from);
    v[list].as_array().into_iter().flatten().filter_map(|t| t[hash].as_str().map(String::from)).chain(one).collect()
}

/// What is true now, in the database a snapshot replaces.
#[derive(Default)]
struct Today {
    /// the devices signed in; none when the database cannot be read (then everyone signs in again)
    signed_in: Vec<String>,
    /// for each of LINKS, the tokens that work now; None when this database never had that
    /// setting or cannot be read: nothing then says that one was revoked, so the snapshot's stay
    links: [Option<Vec<String>>; 4],
    /// the letters in this server's cookie names: the snapshot's would sign everyone out
    cookie_name: Option<Value>,
    /// the accounts, RULES and the paired nodes; None as for `links`
    accounts: Option<AccountList>,
    rules: [Option<Value>; 2],
    nodes: Option<Vec<Value>>,
}

fn today(db_file: &Path) -> Today {
    let Ok(db) = rusqlite::Connection::open_with_flags(db_file, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE) else { return Today::default() };
    Today {
        signed_in: tokens(&db).unwrap_or_default(),
        links: LINKS.map(|(key, list, hash, _)| setting(&db, key).map(|v| hashes(&v, list, hash))),
        cookie_name: setting(&db, crate::core::auth::COOKIE_KEY),
        accounts: accounts(&db).ok(),
        rules: RULES.map(|key| setting(&db, key)),
        nodes: setting(&db, NODES).and_then(|v| v.as_array().cloned()),
    }
}

/// A link setting of a snapshot without the tokens that do not work now; None when all still do.
fn without_revoked(v: &Value, list: &str, hash: &str, now: &[String]) -> Option<Value> {
    let works = |h: &Value| h.as_str().is_some_and(|h| now.iter().any(|x| x == h));
    if hashes(v, list, hash).iter().all(|h| now.contains(h)) {
        return None;
    }
    let mut v = v.clone();
    if let Some(a) = v.get_mut(list).and_then(Value::as_array_mut) {
        a.retain(|t| works(&t[hash]));
    }
    if !works(&v["tokenHash"]) {
        if let Some(o) = v.as_object_mut() {
            // (one token is the whole setting: without it, it is off; a list keeps its switch)
            if o.remove("tokenHash").is_some() {
                o.insert("enabled".into(), json!(false));
            }
        }
    }
    Some(v)
}

/// Turn off the cleanup policies in a snapshot about to be restored: their rules and the protected
/// clips are of an earlier day, and one that runs a minute after the start could move footage, or
/// empty the Recycle Bin of it, before anyone has looked. How many were on.
/// Its sessions are cleaned too: only those signed in now (in the database it replaces) stay, so
/// a device signed out since the snapshot (a lost phone) is not signed in again. The same for
/// the tokens of LINKS: one revoked since stays revoked, and a node removed since stays removed.
/// Two-step sign-in is as it is now for an account in both (made at the same time: one made again
/// under the name is another's), and so are RULES. Roles are the snapshot's: carrying over a lower
/// one could leave no admin who can sign in.
fn hold_policies(file: &Path, now: &Today) -> rusqlite::Result<usize> {
    let mut db = rusqlite::Connection::open(file)?;
    let tx = db.transaction()?;
    let mut held = 0;
    if tx.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'settings'", [], |r| r.get::<_, i64>(0))? > 0 {
        let rows: Vec<(String, String)> = {
            let mut q = tx.prepare("SELECT key, value FROM settings WHERE key LIKE 'policy:%'")?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        for (key, text) in rows {
            let Ok(Value::Object(mut policy)) = serde_json::from_str::<Value>(&text) else { continue };
            if policy.get("enabled").is_none_or(|e| e.is_null() || *e == Value::Bool(false)) {
                continue;
            }
            policy.insert("enabled".into(), json!(false));
            policy.insert("lastResult".into(), json!({ "error": HELD }));
            tx.execute("UPDATE settings SET value = ? WHERE key = ?", [Value::Object(policy).to_string(), key])?;
            held += 1;
        }
        for ((key, list, hash, _), works) in LINKS.iter().zip(&now.links) {
            let (Some(works), Some(v)) = (works, setting(&tx, key)) else { continue };
            if let Some(v) = without_revoked(&v, list, hash, works) {
                tx.execute("UPDATE settings SET value = ? WHERE key = ?", [v.to_string(), key.to_string()])?;
            }
        }
        for (name, (made, record)) in now.accounts.as_ref().and_then(|_| accounts(&tx).ok()).unwrap_or_default() {
            let Some((_, today)) = now.accounts.as_ref().and_then(|a| a.get(&name)).filter(|(m, _)| *m == made) else { continue };
            let mut next = record.clone();
            for k in TWO_STEP {
                match today.get(k) {
                    Some(v) => next.insert(k.into(), v.clone()),
                    None => next.shift_remove(k),
                };
            }
            if next != record {
                tx.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)", [format!("account:{name}"), Value::Object(next).to_string()])?;
            }
        }
        for (key, v) in RULES.iter().zip(&now.rules) {
            if let Some(v) = v {
                tx.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)", [key.to_string(), v.to_string()])?;
            }
        }
        if let (Some(paired), Some(Value::Array(then))) = (&now.nodes, setting(&tx, NODES)) {
            // (as it is paired now: one paired again since has a new token)
            let left: Vec<Value> = then.iter().filter_map(|n| paired.iter().find(|x| x["id"].is_string() && x["id"] == n["id"]).cloned()).collect();
            if left != then {
                tx.execute("UPDATE settings SET value = ? WHERE key = ?", [Value::Array(left).to_string(), NODES.to_string()])?;
            }
        }
        if let Some(name) = &now.cookie_name {
            tx.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)", [crate::core::auth::COOKIE_KEY.to_string(), name.to_string()])?;
        }
    }
    if tx.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'sessions'", [], |r| r.get::<_, i64>(0))? > 0 {
        for token in tokens(&tx)?.iter().filter(|t| !now.signed_in.contains(t)) {
            tx.execute("DELETE FROM sessions WHERE token_hash = ?", [token])?;
        }
    }
    tx.commit()?;
    db.close().map_err(|(_, e)| e)?;
    Ok(held)
}

/// The session tokens (hashes) a database holds.
fn tokens(db: &rusqlite::Connection) -> rusqlite::Result<Vec<String>> {
    let mut q = db.prepare("SELECT token_hash FROM sessions")?;
    let rows = q.query_map([], |r| r.get(0))?.collect();
    rows
}

/// Before the database is opened: put a snapshot chosen for restoring in place, its cleanup
/// policies turned off (one whose policies cannot be is not restored: the database stays as it is)
/// and every device signed out, and every token revoked, since the snapshot still so.
/// Returns whether one was (the caller logs the warning line).
pub fn apply_pending_restore(db_file: &Path) -> std::io::Result<bool> {
    let pending = PathBuf::from(format!("{}.restore", db_file.display()));
    if !pending.exists() {
        return Ok(false);
    }
    hold_policies(&pending, &today(db_file)).map_err(|e| std::io::Error::other(format!("its cleanup policies could not be turned off, so it was not restored: {e}")))?;
    for ext in ["", "-wal", "-shm"] {
        let _ = fs::rename(format!("{}{ext}", db_file.display()), format!("{}.before-restore{ext}", db_file.display()));
    }
    fs::rename(&pending, db_file)?;
    Ok(true)
}

/// The warning apply_pending_restore's caller logs.
pub fn restored_line(db_file: &Path) -> String {
    let before = today(&PathBuf::from(format!("{}.before-restore", db_file.display())));
    let here = today(db_file);
    // (brought back without knowing whether they were revoked since: the owner looks)
    let mut unsure: Vec<&str> = LINKS.iter().zip(before.links.iter().zip(&here.links)).filter(|(_, (b, h))| b.is_none() && h.as_ref().is_some_and(|h| !h.is_empty())).map(|(l, _)| l.3).collect();
    if before.nodes.is_none() && here.nodes.as_ref().is_some_and(|n| !n.is_empty()) {
        unsure.push("helper servers");
    }
    if before.accounts.is_none() && here.accounts.as_ref().is_some_and(|a| !a.is_empty()) {
        unsure.push("two-step sign-in");
    }
    if before.rules.iter().zip(&here.rules).any(|(b, h)| b.is_none() && h.is_some()) {
        unsure.push("the security rules and bans");
    }
    format!(
        "Database restored from a snapshot, with its cleanup policies turned off (devices signed out, tokens revoked and helper servers removed since then stay so, and two-step sign-in, the security rules and bans stay as they were just before; accounts, their roles and passwords are those of the snapshot's day: check them); the one it replaced is kept as {}.before-restore{}",
        db_file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        if unsure.is_empty() { String::new() } else { format!(". The database it replaced did not tell whether any of these were changed or revoked since, so they are as in the snapshot: {}. Check them, and revoke what you no longer use", unsure.join(", ")) }
    )
}

pub struct Snapshots {
    pub db_file: PathBuf,
    pub dir: PathBuf,
    pub keep: usize,
}

#[derive(Debug)]
pub enum RestoreError {
    /// Not a snapshot name, or not one that is kept.
    NoSuch,
    /// The copy next to the database could not be made (a full disk, say).
    Io(String),
}

/// A temp file an earlier process left in the snapshots folder: `.manager-DAY.db.PID.tmp`
/// whose PID is not this process's (this one's are handled by take itself).
fn stale_tmp(name: &str, pid: u32) -> bool {
    let Some(rest) = name.strip_prefix(".manager-").and_then(|r| r.strip_suffix(".tmp")) else { return false };
    let Some((day, their)) = rest.rsplit_once('.') else { return false };
    snapshot_day(&format!("manager-{day}")).is_some() && their.parse::<u32>().is_ok_and(|p| p != pid)
}

impl Snapshots {
    pub fn new(data: &Path) -> Snapshots {
        Snapshots { db_file: data.join("manager.db"), dir: data.join("snapshots"), keep: KEEP }
    }

    /// Newest first: { name, day, bytes, at }.
    pub fn list(&self) -> Vec<Value> {
        let Ok(rd) = fs::read_dir(&self.dir) else { return Vec::new() };
        let mut names: Vec<String> = rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| snapshot_day(n).is_some()).collect();
        // (by day, then time: the day's own copy is older than one made by hand beside it)
        names.sort_by(|a, b| snapshot_parts(b).cmp(&snapshot_parts(a)));
        names
            .into_iter()
            .map(|name| {
                let st = fs::metadata(self.dir.join(&name)).ok();
                let day = snapshot_day(&name).unwrap().to_string();
                let at = st.as_ref().map(mtime_ms);
                json!({ "name": name, "day": day, "bytes": st.map(|m| m.len()), "at": super::js::num_or_null(at) })
            })
            .collect()
    }

    /// The oldest daily copies that must go for a new one to fit on a disk with `free` bytes left
    /// (none when it fits), or why none can be made: removing them all but two would not be enough.
    /// Those made by hand are never among them.
    pub fn room(&self, free: Option<f64>) -> Result<Vec<String>, String> {
        let size = |ext: &str| fs::metadata(format!("{}{ext}", self.db_file.display())).map_or(0.0, |m| m.len() as f64);
        let need = size("") + size("-wal") + SPARE;
        let Some(free) = free.filter(|f| *f < need) else { return Ok(Vec::new()) };
        let daily: Vec<(String, f64)> = self
            .list()
            .iter()
            .filter_map(|x| Some((x["name"].as_str()?.to_string(), x["bytes"].as_f64().unwrap_or(0.0))))
            .filter(|(n, _)| snapshot_parts(n).is_some_and(|(_, time)| time.is_empty()))
            .collect();
        let (mut have, mut out) = (free, Vec::new());
        for (name, bytes) in daily.into_iter().skip(ALWAYS).rev() {
            if have >= need {
                break;
            }
            have += bytes;
            out.push(name);
        }
        if have < need {
            let mb = |b: f64| (b / (1024.0 * 1024.0)).ceil() as i64;
            return Err(format!("not enough free space for a snapshot ({} MB needed, {} MB free)", mb(need), mb(free)));
        }
        Ok(out)
    }

    /// Why no snapshot can be made now for want of space.
    pub fn no_room(&self) -> Option<String> {
        self.room(super::sys::disk_space(&self.dir).map(|s| s.free)).err()
    }

    /// Today's snapshot (UTC day, as toISOString), unless there is one already; with `force` (made
    /// by hand) it is then kept beside that one, never in its place.
    pub fn take(&self, vacuum_into: &dyn Fn(&str) -> Result<(), String>, today: &str, force: bool) -> Result<Option<String>, String> {
        self.take_with(vacuum_into, today, force, &|| super::sys::disk_space(&self.dir).map(|s| s.free))
    }

    /// `take` with the free space given by `free` (tests: a full disk).
    fn take_with(&self, vacuum_into: &dyn Fn(&str) -> Result<(), String>, today: &str, force: bool, free: &dyn Fn() -> Option<f64>) -> Result<Option<String>, String> {
        fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let mut name = format!("manager-{today}.db");
        let mut file = self.dir.join(&name);
        if file.exists() {
            if !force {
                return Ok(None);
            }
            let time = super::js::iso(super::store::now_ms())[11..19].replace(':', "");
            name = format!("manager-{today}-{time}.db");
            file = self.dir.join(&name);
        }
        let pid = std::process::id();
        // Partial copies an earlier process left (a failed VACUUM before a restart).
        if let Ok(rd) = fs::read_dir(&self.dir) {
            for e in rd.filter_map(|e| e.ok()) {
                if stale_tmp(&e.file_name().to_string_lossy(), pid) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        let tmp = self.dir.join(format!(".{name}.{pid}.tmp"));
        let _ = fs::remove_file(&tmp);
        // (a copy that would not fit is not begun: it would fill the disk for everything else)
        for old in self.room(free())? {
            fs::remove_file(self.dir.join(old)).map_err(|e| e.to_string())?;
        }
        // A failed VACUUM INTO (a full disk) leaves its partial target behind.
        if let Err(e) = vacuum_into(&tmp.to_string_lossy()) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = to_disk(&tmp).and_then(|_| fs::rename(&tmp, &file)) {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        // the daily ones and those made by hand are counted apart: neither pushes out the other
        let (mut daily, mut by_hand) = (0, 0);
        for old in self.list() {
            let Some(n) = old["name"].as_str() else { continue };
            let count = if snapshot_parts(n).is_some_and(|(_, time)| time.is_empty()) { &mut daily } else { &mut by_hand };
            *count += 1;
            if *count > self.keep {
                let _ = fs::remove_file(self.dir.join(n));
            }
        }
        Ok(Some(name))
    }

    /// Chooses a snapshot to restore at the next start.
    pub fn prepare_restore(&self, name: &str) -> Result<(), RestoreError> {
        if snapshot_day(name).is_none() || !self.list().iter().any(|x| x["name"] == name) {
            return Err(RestoreError::NoSuch);
        }
        let tmp = format!("{}.restore.tmp", self.db_file.display());
        let done = fs::copy(self.dir.join(name), &tmp).and_then(|_| to_disk(Path::new(&tmp))).and_then(|_| fs::rename(&tmp, format!("{}.restore", self.db_file.display())));
        if let Err(e) = done {
            let _ = fs::remove_file(&tmp);
            return Err(RestoreError::Io(e.to_string()));
        }
        Ok(())
    }
}

/// A copy's bytes on the disk before it gets its name (a power cut leaves no empty one).
fn to_disk(file: &Path) -> std::io::Result<()> {
    fs::File::open(file).and_then(|f| crate::can::util::sync_file(&f))
}

/// fs.statSync().mtimeMs as Node works it out: sec * 1e3 + nsec / 1e6.
pub fn mtime_ms(m: &fs::Metadata) -> f64 {
    use std::os::unix::fs::MetadataExt;
    m.mtime() as f64 * 1e3 + m.mtime_nsec() as f64 / 1e6
}

/// The UTC day of a time, as new Date().toISOString().slice(0, 10).
pub fn utc_day(ms: i64) -> String {
    super::js::iso(ms)[..10].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::store;
    use rusqlite::Connection;

    fn vac(db: &Connection) -> impl Fn(&str) -> Result<(), String> + '_ {
        move |t: &str| db.execute_batch(&format!("VACUUM INTO '{}'", t.replace('\'', "''"))).map_err(|e| e.to_string())
    }

    // test/snapshots.test.js
    #[test]
    fn a_snapshot_a_day_the_newest_7_kept_restore_at_next_start() {
        let dir = std::env::temp_dir().join(format!("lean-snap-{}-{}", std::process::id(), store::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let db_file = dir.join("manager.db");
        let db = Connection::open(&db_file).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        store::ensure_schema(&db).unwrap();
        store::set(&db, "marker", &json!("monday")).unwrap();
        let snaps = Snapshots { db_file: db_file.clone(), dir: dir.join("snapshots"), keep: KEEP };
        assert_eq!(snaps.take(&vac(&db), "2026-11-01", false).unwrap().as_deref(), Some("manager-2026-11-01.db"));
        assert_eq!(snaps.take(&vac(&db), "2026-11-01", false).unwrap(), None, "once a day");
        for d in 2..=9 {
            store::set(&db, "marker", &json!(format!("day {d}"))).unwrap();
            snaps.take(&vac(&db), &format!("2026-11-0{d}"), false).unwrap();
        }
        let days: Vec<String> = snaps.list().iter().map(|x| x["day"].as_str().unwrap().to_string()).collect();
        assert_eq!(days, ["2026-11-09", "2026-11-08", "2026-11-07", "2026-11-06", "2026-11-05", "2026-11-04", "2026-11-03"]);
        store::set(&db, "marker", &json!("broken later")).unwrap();
        assert!(snaps.prepare_restore("manager-2026-11-01.db").is_err(), "an old one that was pruned");
        assert!(snaps.prepare_restore("../manager.db").is_err());
        snaps.prepare_restore("manager-2026-11-05.db").unwrap();
        drop(db);
        assert!(apply_pending_restore(&db_file).unwrap());
        let db = Connection::open(&db_file).unwrap();
        assert_eq!(store::get(&db, "marker").unwrap(), Some(json!("day 5")));
        assert!(PathBuf::from(format!("{}.before-restore", db_file.display())).exists());
        assert!(!apply_pending_restore(&db_file).unwrap(), "nothing pending");
        drop(db);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_restored_cleanup_policy_is_off_until_someone_turns_it_on() {
        let dir = std::env::temp_dir().join(format!("lean-snap-policy-{}-{}", std::process::id(), store::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let db_file = dir.join("manager.db");
        let db = Connection::open(&db_file).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        store::ensure_schema(&db).unwrap();
        let on = json!({ "enabled": true, "runAt": "00:00", "keepDays": { "Recent": 30 }, "binDays": 7, "lastRunAt": 5, "lastResult": { "moved": 1 } });
        let off = json!({ "enabled": false, "binDays": 7, "lastResult": { "moved": 2 } });
        store::set(&db, "policy:car", &on).unwrap();
        store::set(&db, "policy:van", &off).unwrap();
        let snaps = Snapshots { db_file: db_file.clone(), dir: dir.join("snapshots"), keep: KEEP };
        snaps.take(&vac(&db), "2026-11-01", false).unwrap();
        snaps.prepare_restore("manager-2026-11-01.db").unwrap();
        drop(db);
        assert!(apply_pending_restore(&db_file).unwrap());
        let db = Connection::open(&db_file).unwrap();
        let car = store::get(&db, "policy:car").unwrap().unwrap();
        assert_eq!((&car["enabled"], &car["binDays"], &car["keepDays"]["Recent"], &car["lastRunAt"], &car["lastResult"]["error"]), (&json!(false), &json!(7), &json!(30), &json!(5), &json!(HELD)));
        assert_eq!(store::get(&db, "policy:van").unwrap(), Some(off));
        // (the snapshot itself is as it was)
        let kept = Connection::open(snaps.dir.join("manager-2026-11-01.db")).unwrap();
        assert_eq!(store::get(&kept, "policy:car").unwrap(), Some(on));
        // one that cannot be read replaces nothing
        fs::write(dir.join("manager.db.restore"), vec![b'x'; 4096]).unwrap();
        assert!(apply_pending_restore(&db_file).is_err());
        assert_eq!(store::get(&db, "policy:van").unwrap().unwrap()["binDays"], 7);
        drop((db, kept));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_device_signed_out_since_the_snapshot_stays_signed_out_after_a_restore() {
        let dir = std::env::temp_dir().join(format!("lean-snap-sessions-{}-{}", std::process::id(), store::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let db_file = dir.join("manager.db");
        let db = Connection::open(&db_file).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE sessions (token_hash TEXT PRIMARY KEY, username TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);").unwrap();
        store::ensure_schema(&db).unwrap();
        db.execute_batch("INSERT INTO sessions VALUES ('desk', 'me', 1, 9999999999999), ('phone', 'me', 1, 9999999999999);").unwrap();
        let snaps = Snapshots { db_file: db_file.clone(), dir: dir.join("snapshots"), keep: KEEP };
        snaps.take(&vac(&db), "2026-11-01", false).unwrap();
        // the phone is lost and signed out; another device signed in later
        db.execute_batch("DELETE FROM sessions WHERE token_hash = 'phone'; INSERT INTO sessions VALUES ('later', 'me', 2, 9999999999999);").unwrap();
        drop(db);
        snaps.prepare_restore("manager-2026-11-01.db").unwrap();
        assert!(apply_pending_restore(&db_file).unwrap());
        let left = || tokens(&Connection::open(&db_file).unwrap()).unwrap();
        assert_eq!(left(), ["desk"]);
        // the database it replaces cannot be read: nobody is signed in
        for ext in ["-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{ext}", db_file.display()));
        }
        fs::write(&db_file, vec![b'x'; 4096]).unwrap();
        snaps.prepare_restore("manager-2026-11-01.db").unwrap();
        assert!(apply_pending_restore(&db_file).unwrap());
        assert!(left().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_token_revoked_since_the_snapshot_stays_revoked_after_a_restore() {
        let dir = std::env::temp_dir().join(format!("lean-snap-links-{}-{}", std::process::id(), store::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let db_file = dir.join("manager.db");
        let db = Connection::open(&db_file).unwrap();
        store::ensure_schema(&db).unwrap();
        let can = |ids: &[&str]| json!({ "enabled": true, "at": 1, "tokens": ids.iter().map(|i| json!({ "id": i, "hash": format!("h{i}"), "key": "abcdef123456" })).collect::<Vec<_>>() });
        let worker = |ids: &[&str]| json!({ "enabled": true, "slots": 2, "mains": ids.iter().map(|i| json!({ "id": i, "name": i, "tokenHash": format!("h{i}") })).collect::<Vec<_>>() });
        store::set(&db, "can", &can(&["a", "b"])).unwrap();
        store::set(&db, "nodeWorker", &worker(&["x", "y"])).unwrap();
        store::set(&db, "can-now", &json!({ "tokenHash": "deck1", "at": 1 })).unwrap();
        store::set(&db, "metrics", &json!({ "enabled": true, "tokenHash": "m1", "at": 1 })).unwrap();
        store::set(&db, crate::core::auth::COOKIE_KEY, &json!("aaaaaaaa")).unwrap();
        let snaps = Snapshots { db_file: db_file.clone(), dir: dir.join("snapshots"), keep: KEEP };
        snaps.take(&vac(&db), "2026-11-01", false).unwrap();
        // since then: one bridge, one main server and the Stream Deck link revoked, a bridge added
        store::set(&db, "can", &can(&["b", "c"])).unwrap();
        store::set(&db, "nodeWorker", &worker(&["y"])).unwrap();
        store::set(&db, "can-now", &Value::Null).unwrap();
        store::set(&db, crate::core::auth::COOKIE_KEY, &json!("bbbbbbbb")).unwrap();
        drop(db);
        snaps.prepare_restore("manager-2026-11-01.db").unwrap();
        assert!(apply_pending_restore(&db_file).unwrap());
        let get = |k: &str| store::get(&Connection::open(&db_file).unwrap(), k).unwrap().unwrap();
        assert_eq!(get("can"), can(&["b"]), "the revoked one stays so, the other as it was");
        assert_eq!(get("nodeWorker"), worker(&["y"]));
        assert_eq!((&get("can-now")["tokenHash"], &get("can-now")["at"]), (&Value::Null, &json!(1)));
        assert_eq!(get("metrics"), json!({ "enabled": true, "tokenHash": "m1", "at": 1 }));
        assert_eq!(get(crate::core::auth::COOKIE_KEY), "bbbbbbbb");
        assert!(!restored_line(&db_file).contains("did not tell"), "{}", restored_line(&db_file));
        // the database it replaces cannot be read: the bridges are not cut off, and the log says so
        for ext in ["-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{ext}", db_file.display()));
        }
        fs::write(&db_file, vec![b'x'; 4096]).unwrap();
        snaps.prepare_restore("manager-2026-11-01.db").unwrap();
        assert!(apply_pending_restore(&db_file).unwrap());
        assert_eq!((get("can"), get("nodeWorker")), (can(&["a", "b"]), worker(&["x", "y"])));
        let line = restored_line(&db_file);
        assert!(line.contains("CAN Bridge tokens, the Stream Deck link, paired main servers"), "{line}");
        // a token from before there was a list of them
        let old = json!({ "enabled": true, "tokenHash": "h1" });
        assert_eq!(without_revoked(&old, "tokens", "hash", &["h1".into()]), None);
        assert_eq!(without_revoked(&old, "tokens", "hash", &[]), Some(json!({ "enabled": false })));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_step_sign_in_the_rules_and_removed_nodes_stay_as_they_are_now_after_a_restore() {
        let dir = std::env::temp_dir().join(format!("lean-snap-accounts-{}-{}", std::process::id(), store::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let db_file = dir.join("manager.db");
        let db = Connection::open(&db_file).unwrap();
        db.execute_batch("CREATE TABLE users (username TEXT PRIMARY KEY, salt TEXT NOT NULL, hash TEXT NOT NULL, created_at INTEGER NOT NULL);").unwrap();
        store::ensure_schema(&db).unwrap();
        let user = |name: &str, made: i64| db.execute("INSERT OR REPLACE INTO users VALUES (?, 's', 'h', ?)", rusqlite::params![name, made]).unwrap();
        let two = |s: &str| json!({ "role": "admin", "totp": { "secret": s, "enabled": true, "last": 1 }, "recovery": [s], "recoveryV": 2 });
        let node = |id: &str, token: &str| json!({ "id": id, "name": id, "token": token });
        for (i, name) in ["swapped", "since", "off", "gone", "again", "demoted"].iter().enumerate() {
            user(name, i as i64);
        }
        for name in ["swapped", "off", "gone", "again"] {
            store::set(&db, &format!("account:{name}"), &two("A")).unwrap();
        }
        store::set(&db, "nodes", &json!([node("n1", "t1"), node("n2", "t2")])).unwrap();
        let snaps = Snapshots { db_file: db_file.clone(), dir: dir.join("snapshots"), keep: KEEP };
        snaps.take(&vac(&db), "2026-11-01", false).unwrap();
        // a new authenticator, one turned on (no record before), one turned off, an account
        // removed, one made again under its name, one no longer an admin
        store::set(&db, "account:swapped", &two("B")).unwrap();
        store::set(&db, "account:since", &two("B")).unwrap();
        store::set(&db, "account:off", &json!({ "role": "admin" })).unwrap();
        db.execute("DELETE FROM users WHERE username = 'gone'", []).unwrap();
        store::set(&db, "account:gone", &Value::Null).unwrap();
        user("again", 99);
        store::set(&db, "account:again", &two("B")).unwrap();
        store::set(&db, "account:demoted", &json!({ "role": "viewer" })).unwrap();
        let (rules, bans) = (json!({ "twoFactor": { "outside": true } }), json!([{ "key": "8.8.8.8" }]));
        store::set(&db, RULES[0], &rules).unwrap();
        store::set(&db, RULES[1], &bans).unwrap();
        store::set(&db, "nodes", &json!([node("n2", "t2-new"), node("n3", "t3")])).unwrap();
        drop(db);
        snaps.prepare_restore("manager-2026-11-01.db").unwrap();
        assert!(apply_pending_restore(&db_file).unwrap());
        let get = |k: &str| store::get(&Connection::open(&db_file).unwrap(), k).unwrap();
        let mut since = two("B");
        since.as_object_mut().unwrap().shift_remove("role");
        assert_eq!(get("account:swapped"), Some(two("B")));
        assert_eq!(get("account:since"), Some(since), "still without a role of its own: an admin");
        assert_eq!(get("account:off"), Some(json!({ "role": "admin" })), "no code asked that nobody has");
        assert_eq!((get("account:gone"), get("account:again")), (Some(two("A")), Some(two("A"))), "nothing taken from another's account");
        assert_eq!(get("account:demoted"), None, "roles are the snapshot's");
        assert_eq!((get(RULES[0]), get(RULES[1])), (Some(rules), Some(bans)));
        assert_eq!(get("nodes"), Some(json!([node("n2", "t2-new")])), "the removed one stays so, the other as it is paired now");
        assert!(!restored_line(&db_file).contains("did not tell"), "{}", restored_line(&db_file));
        // the database it replaces cannot be read: all as in the snapshot, and the log says so
        for ext in ["-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{ext}", db_file.display()));
        }
        fs::write(&db_file, vec![b'x'; 4096]).unwrap();
        snaps.prepare_restore("manager-2026-11-01.db").unwrap();
        assert!(apply_pending_restore(&db_file).unwrap());
        assert_eq!((get("account:swapped"), get("nodes")), (Some(two("A")), Some(json!([node("n1", "t1"), node("n2", "t2")]))));
        let line = restored_line(&db_file);
        assert!(line.contains("did not tell") && line.contains("helper servers, two-step sign-in"), "{line}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn one_made_by_hand_never_replaces_the_days_own_and_never_pushes_out_daily_ones() {
        let dir = std::env::temp_dir().join(format!("lean-snap-hand-{}-{}", std::process::id(), store::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let db_file = dir.join("manager.db");
        let db = Connection::open(&db_file).unwrap();
        store::ensure_schema(&db).unwrap();
        let snaps = Snapshots { db_file: db_file.clone(), dir: dir.join("snapshots"), keep: KEEP };
        for d in 1..=6 {
            snaps.take(&vac(&db), &format!("2026-11-0{d}"), false).unwrap();
        }
        store::set(&db, "marker", &json!("good")).unwrap();
        snaps.take(&vac(&db), "2026-11-07", false).unwrap();
        store::set(&db, "marker", &json!("broken")).unwrap();
        let by_hand = snaps.take(&vac(&db), "2026-11-07", true).unwrap().unwrap();
        assert!(by_hand.starts_with("manager-2026-11-07-") && by_hand.len() == "manager-2026-11-07-101112.db".len(), "{by_hand}");
        let list = snaps.list();
        assert_eq!((list[0]["name"].as_str(), list[1]["name"].as_str()), (Some(by_hand.as_str()), Some("manager-2026-11-07.db")), "newest first");
        assert_eq!(list[0]["day"], "2026-11-07");
        snaps.prepare_restore(&by_hand).unwrap();
        assert!(snaps.prepare_restore("manager-2026-11-07-../../x.db").is_err());
        // more by hand than are kept (older ones, then one more taken now)
        for s in 0..8 {
            fs::write(snaps.dir.join(format!("manager-2026-11-06-10000{s}.db")), b"x").unwrap();
        }
        snaps.take(&vac(&db), "2026-11-07", true).unwrap();
        let names: Vec<String> = snaps.list().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect();
        let daily: Vec<&String> = names.iter().filter(|n| n.len() == "manager-2026-11-07.db".len()).collect();
        assert_eq!(daily.len(), 7, "every daily one is still there: {names:?}");
        assert_eq!(names.len() - daily.len(), 7, "the newest 7 by hand: {names:?}");
        assert!(names.contains(&by_hand));
        // the day's own brings back the state from before the mistake
        snaps.prepare_restore("manager-2026-11-07.db").unwrap();
        drop(db);
        assert!(apply_pending_restore(&db_file).unwrap());
        let db = Connection::open(&db_file).unwrap();
        assert_eq!(store::get(&db, "marker").unwrap(), Some(json!("good")));
        drop(db);
        // a partial one is cleared as a daily one is
        assert!(stale_tmp(".manager-2026-11-07-101112.db.1.tmp", 2));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_nearly_full_disk_drops_the_oldest_daily_copy_or_begins_none() {
        let dir = std::env::temp_dir().join(format!("lean-snap-room-{}-{}", std::process::id(), store::now_ms()));
        fs::create_dir_all(dir.join("snapshots")).unwrap();
        let snaps = Snapshots { db_file: dir.join("manager.db"), dir: dir.join("snapshots"), keep: KEEP };
        fs::write(&snaps.db_file, vec![0u8; 1000]).unwrap();
        for d in 1..=7 {
            fs::write(snaps.dir.join(format!("manager-2026-11-0{d}.db")), vec![0u8; 1000]).unwrap();
        }
        let by_hand = snaps.dir.join("manager-2026-11-01-101112.db");
        fs::write(&by_hand, vec![0u8; 1000]).unwrap();
        let copy = |t: &str| fs::write(t, b"copy").map_err(|e| e.to_string());
        let has = |d: u32| snaps.dir.join(format!("manager-2026-11-{d:02}.db")).exists();
        // one copy short: the oldest goes, the new one is made
        assert!(snaps.take_with(&copy, "2026-11-08", false, &|| Some(SPARE + 500.0)).unwrap().is_some());
        assert!(!has(1) && has(2) && has(8) && by_hand.exists());
        // room for none, whatever goes: nothing is removed and nothing written
        let never = |_: &str| -> Result<(), String> { panic!("not begun") };
        let why = snaps.take_with(&never, "2026-11-09", false, &|| Some(0.0)).unwrap_err();
        assert!(why.contains("not enough free space") && why.contains("0 MB free"), "{why}");
        assert!((2..=8).all(has) && by_hand.exists());
        // the newest two stay when all the others must go
        assert_eq!(snaps.room(Some(SPARE - 3500.0)).unwrap().len(), 5);
        assert!(snaps.room(Some(SPARE - 4500.0)).is_err());
        assert!(snaps.room(None).unwrap().is_empty() && snaps.room(Some(SPARE * 2.0)).unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn partial_copies_of_earlier_processes_are_cleared_and_a_failed_restore_copy_says_why() {
        let dir = std::env::temp_dir().join(format!("lean-snap-tmp-{}-{}", std::process::id(), store::now_ms()));
        fs::create_dir_all(dir.join("snapshots")).unwrap();
        let db_file = dir.join("manager.db");
        let db = Connection::open(&db_file).unwrap();
        store::ensure_schema(&db).unwrap();
        let snaps = Snapshots { db_file: db_file.clone(), dir: dir.join("snapshots"), keep: KEEP };
        let other = std::process::id().wrapping_add(1);
        let stale = snaps.dir.join(format!(".manager-2026-11-01.db.{other}.tmp"));
        let unrelated = snaps.dir.join(".notes.tmp");
        fs::write(&stale, b"partial").unwrap();
        fs::write(&unrelated, b"x").unwrap();
        snaps.take(&vac(&db), "2026-11-02", false).unwrap();
        assert!(!stale.exists(), "an earlier process's partial copy is removed");
        assert!(unrelated.exists(), "only our own temp names");
        assert!(!stale_tmp(&format!(".manager-2026-11-01.db.{}.tmp", std::process::id()), std::process::id()));
        // The copy next to the database cannot be made: not "no such snapshot".
        let gone = Snapshots { db_file: dir.join("missing").join("manager.db"), dir: snaps.dir.clone(), keep: KEEP };
        assert!(matches!(gone.prepare_restore("manager-2026-11-02.db"), Err(RestoreError::Io(_))));
        assert!(matches!(gone.prepare_restore("manager-2026-11-09.db"), Err(RestoreError::NoSuch)));
        drop(db);
        fs::remove_dir_all(&dir).unwrap();
    }
}
