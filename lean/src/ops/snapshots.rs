//! Database snapshots (server/snapshots.js): once a day a consistent copy of
//! manager.db goes to data/snapshots/manager-YYYY-MM-DD.db (VACUUM INTO, safe
//! while the app runs); the newest 7 are kept. A copy made by hand on a day
//! that has one already gets a name of its own, manager-YYYY-MM-DD-HHMMSS.db
//! (the newest 7 of those are kept apart). Restoring puts the chosen one
//! next to the database as manager.db.restore and restarts; at the next
//! start, before the database is opened, `apply_pending_restore` moves the
//! current one aside (manager.db.before-restore) and puts the snapshot in
//! its place.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const KEEP: usize = 7;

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

/// Before the database is opened: put a snapshot chosen for restoring in place.
/// Returns whether one was (the caller logs the warning line).
pub fn apply_pending_restore(db_file: &Path) -> std::io::Result<bool> {
    let pending = PathBuf::from(format!("{}.restore", db_file.display()));
    if !pending.exists() {
        return Ok(false);
    }
    for ext in ["", "-wal", "-shm"] {
        let _ = fs::rename(format!("{}{ext}", db_file.display()), format!("{}.before-restore{ext}", db_file.display()));
    }
    fs::rename(&pending, db_file)?;
    Ok(true)
}

/// The warning apply_pending_restore's caller logs.
pub fn restored_line(db_file: &Path) -> String {
    format!(
        "Database restored from a snapshot; the one it replaced is kept as {}.before-restore",
        db_file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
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

    /// Today's snapshot (UTC day, as toISOString), unless there is one already; with `force` (made
    /// by hand) it is then kept beside that one, never in its place.
    pub fn take(&self, vacuum_into: &dyn Fn(&str) -> Result<(), String>, today: &str, force: bool) -> Result<Option<String>, String> {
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
        // A failed VACUUM INTO (a full disk) leaves its partial target behind.
        if let Err(e) = vacuum_into(&tmp.to_string_lossy()) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = fs::rename(&tmp, &file) {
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
        let done = fs::copy(self.dir.join(name), &tmp).and_then(|_| fs::rename(&tmp, format!("{}.restore", self.db_file.display())));
        if let Err(e) = done {
            let _ = fs::remove_file(&tmp);
            return Err(RestoreError::Io(e.to_string()));
        }
        Ok(())
    }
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
