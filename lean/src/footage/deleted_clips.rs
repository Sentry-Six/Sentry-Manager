//! Clips the manager deleted for good, per car (a port of
//! server/deletedClips.js), so the archive check never calls a clip "Pi
//! missed" because the manager itself took it off the share. Kept in the
//! setting deleted-clips:<vehicle> as [[rel, deletedAt ms], ...]: only clips
//! named at most RECENT_DAYS before the delete, entries dropped KEEP_MS after
//! it, at most MAX_ENTRIES (the newest).
//! And the days of every clip deleted for good, whenever it was made, in the
//! setting removed-days:<vehicle>: such a day without footage is not missing.

use super::mdb::{DbResult, ManagerDb};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub const KEEP_MS: f64 = 8.0 * 24.0 * 3600.0 * 1000.0;
pub const RECENT_DAYS: f64 = 9.0;
pub const MAX_ENTRIES: usize = 50_000;
/// The newest days kept of the footage deleted for good.
pub const MAX_DAYS: usize = 400;

fn days_key(vid: &str) -> String {
    format!("removed-days:{vid}")
}

fn key(vid: &str) -> String {
    format!("deleted-clips:{vid}")
}

/// The day of a Tesla clip name (YYYY-MM-DD_HH-MM-SS-<camera>.mp4), as Date.UTC ms.
fn clip_day_ms(rel: &str) -> Option<f64> {
    let name = rel.rsplit('/').next()?;
    let b = name.as_bytes();
    if b.len() < 25 || !name.ends_with(".mp4") || b[19] != b'-' {
        return None;
    }
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if !(digits(0..4) && b[4] == b'-' && digits(5..7) && b[7] == b'-' && digits(8..10) && b[10] == b'_' && digits(11..13) && b[13] == b'-' && digits(14..16) && b[16] == b'-' && digits(17..19)) {
        return None;
    }
    let cam = &name[20..name.len() - 4];
    if cam.is_empty() || !cam.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return None;
    }
    let (y, m, d): (i64, i64, i64) = (name[0..4].parse().ok()?, name[5..7].parse().ok()?, name[8..10].parse().ok()?);
    // Date.UTC(y, m - 1, d): months and days roll over as JavaScript's do
    let (yy, mm) = (y + (m - 1).div_euclid(12), (m - 1).rem_euclid(12) + 1);
    let first = chrono::NaiveDate::from_ymd_opt(yy as i32, mm as u32, 1)?;
    let date = first + chrono::Duration::days(d - 1);
    Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis() as f64)
}

fn read(db: &ManagerDb, vid: &str) -> DbResult<Vec<(String, f64)>> {
    Ok(match db.get(&key(vid))? {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|e| {
                let e = e.as_array()?;
                Some((e.first()?.as_str()?.to_string(), e.get(1)?.as_f64().filter(|x| x.is_finite())?))
            })
            .collect(),
        _ => Vec::new(),
    })
}

fn pruned(mut list: Vec<(String, f64)>, now: f64) -> Vec<(String, f64)> {
    let from = now - KEEP_MS;
    list.retain(|e| e.1 >= from);
    if list.len() > MAX_ENTRIES {
        list.sort_by(|a, b| a.1.total_cmp(&b.1));
        list = list.split_off(list.len() - MAX_ENTRIES);
    }
    list
}

fn write(db: &ManagerDb, vid: &str, list: &[(String, f64)]) -> DbResult<()> {
    db.set(&key(vid), &Value::Array(list.iter().map(|(r, t)| json!([r, super::js::num(*t)])).collect()))
}

/// Clip rels deleted for good just now; how many were recorded. An error when the list could
/// not be read (nothing is written over it) or written.
pub fn add(db: &ManagerDb, vid: &str, rels: &[String], now: f64) -> DbResult<usize> {
    if vid.is_empty() {
        return Ok(0);
    }
    let oldest = now - RECENT_DAYS * 86_400_000.0;
    let fresh: Vec<(String, f64)> = rels.iter().filter(|r| clip_day_ms(r).is_some_and(|d| d >= oldest - 86_400_000.0)).map(|r| (r.clone(), now)).collect();
    let before = read(db, vid)?;
    let n = before.len();
    let added = fresh.len();
    let next = pruned(before.into_iter().chain(fresh).collect(), now);
    if added > 0 || next.len() != n {
        write(db, vid, &next)?;
    }
    Ok(added)
}

/// The rels deleted for good in the last KEEP_MS.
pub fn list(db: &ManagerDb, vid: &str, now: f64) -> DbResult<Vec<String>> {
    Ok(pruned(read(db, vid)?, now).into_iter().map(|e| e.0).collect())
}

pub fn forget(db: &ManagerDb, vid: &str) -> DbResult<()> {
    db.set(&key(vid), &json!([]))?;
    db.del(&days_key(vid))
}

/// The day in a clip's name; None for a name without one, or from before the car set its clock.
pub fn clip_day(rel: &str) -> Option<&str> {
    let day = &crate::footage::ts_from(rel.rsplit('/').next()?)?[..10];
    (crate::footage::is_valid_day(day) && day >= super::inventory::FIRST_DAY).then_some(day)
}

/// The newest MAX_DAYS of them.
pub fn newest(mut days: BTreeSet<String>) -> BTreeSet<String> {
    while days.len() > MAX_DAYS {
        days.pop_first();
    }
    days
}

fn noted_days(db: &ManagerDb, vid: &str) -> DbResult<Option<BTreeSet<String>>> {
    Ok(db.get(&days_key(vid))?.and_then(|v| v.as_array().map(|a| a.iter().filter_map(|d| d.as_str().map(String::from)).collect())))
}

/// The days of the clips deleted for good (before any was noted: of the clips still known).
pub fn days(db: &ManagerDb, vid: &str, now: f64) -> DbResult<BTreeSet<String>> {
    Ok(match noted_days(db, vid)? {
        Some(d) => d,
        None => list(db, vid, now)?.iter().filter_map(|r| clip_day(r)).map(String::from).collect(),
    })
}

/// Notes the days of clips deleted for good just now, beside those known already.
pub fn note_days(db: &ManagerDb, vid: &str, rels: &[String], now: f64) -> DbResult<()> {
    let noted = noted_days(db, vid)?;
    let mut next = days(db, vid, now)?;
    next.extend(rels.iter().filter_map(|r| clip_day(r)).map(String::from));
    let next = newest(next);
    if next.is_empty() || noted.as_ref() == Some(&next) {
        return Ok(());
    }
    db.set(&days_key(vid), &json!(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_clips_only_and_kept_eight_days() {
        let db = ManagerDb::memory();
        let now = chrono::NaiveDate::from_ymd_opt(2025, 3, 20).unwrap().and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp_millis() as f64;
        let rels: Vec<String> = ["TeslaCam/RecentClips/2025-03-19_10-00-00-front.mp4", "TeslaCam/RecentClips/2025-03-01_10-00-00-front.mp4", "TeslaCam/SentryClips/x/event.json", "TeslaCam/RecentClips/2025-03-11_10-00-00-back.mp4", "TeslaCam/RecentClips/2025-03-10_10-00-00-back.mp4"]
            .iter().map(|s| s.to_string()).collect();
        // (the 11th is within 9 days and one more of the 20th at noon; the 10th and the 1st are not)
        assert_eq!(add(&db, "car", &rels, now).unwrap(), 2);
        assert_eq!(list(&db, "car", now).unwrap().len(), 2);
        assert_eq!(list(&db, "car", now + KEEP_MS + 1.0).unwrap().len(), 0);
        assert_eq!(add(&db, "car", &[], now + KEEP_MS + 1.0).unwrap(), 0);
        assert_eq!(db.get("deleted-clips:car").unwrap().unwrap(), json!([]));
        forget(&db, "car").unwrap();
        assert_eq!(add(&db, "", &rels, now).unwrap(), 0);
    }

    #[test]
    fn the_days_of_deleted_clips_stay_known_after_the_clips_are_not() {
        let db = ManagerDb::memory();
        let now = super::super::js::day_ms("2025-03-20");
        let clip = |d: &str| format!("TeslaCam/RecentClips/{d}_10-00-00-front.mp4");
        let known = |now: f64| days(&db, "car", now).unwrap().into_iter().collect::<Vec<_>>();
        note_days(&db, "car", &[], now).unwrap();
        assert_eq!(db.get("removed-days:car").unwrap(), None, "nothing to note");
        // deleted before the days were noted: found from the clips, and kept from then on
        add(&db, "car", &[clip("2025-03-19")], now).unwrap();
        assert_eq!(known(now), ["2025-03-19"]);
        note_days(&db, "car", &[], now).unwrap();
        let later = now + 2.0 * KEEP_MS;
        note_days(&db, "car", &[clip("2025-01-05"), clip("1970-01-01"), clip("2025-13-40"), "x/event.json".into()], later).unwrap();
        assert_eq!(known(later), ["2025-01-05", "2025-03-19"]);
        // bounded: the newest
        let all: Vec<String> = (0..MAX_DAYS + 9).map(|i| clip(&(chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap() + chrono::Duration::days(i as i64)).to_string())).collect();
        note_days(&db, "car", &all, later).unwrap();
        assert_eq!((known(later).len(), known(later)[0].as_str()), (MAX_DAYS, "2026-01-10"));
        forget(&db, "car").unwrap();
        assert!(known(later).is_empty());
    }

    #[test]
    fn a_list_that_cannot_be_read_is_never_written_over() {
        let dir = std::env::temp_dir().join(format!("lean-deleted-clips-{}-{}", std::process::id(), super::super::random_hex(3)));
        let core = std::sync::Arc::new(crate::core::db::Db::open(&dir.join("manager.db")).unwrap());
        let db = ManagerDb::of_core(core.clone());
        let now = chrono::NaiveDate::from_ymd_opt(2025, 3, 20).unwrap().and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp_millis() as f64;
        let rel = |t: &str| vec![format!("TeslaCam/RecentClips/2025-03-19_{t}-front.mp4")];
        assert_eq!(add(&db, "car", &rel("10-00-00"), now).unwrap(), 1);
        let before = db.get("deleted-clips:car").unwrap();
        core.fail_setting_reads("deleted-clips:car");
        assert!(add(&db, "car", &rel("11-00-00"), now).is_err());
        assert!(list(&db, "car", now).is_err(), "not an empty list");
        core.mend_reads();
        assert_eq!(db.get("deleted-clips:car").unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
