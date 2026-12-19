//! The night the clocks go back: the car records an hour twice under the same names (01:00 to
//! 01:59, and again), so by their names its two passes are mixed. A file's own time still says
//! which pass a clip is of: for the clips after the change it is an hour further from the name
//! than for those before. Only a day whose files all say so clearly is told apart; on any other
//! day (file times lost in a copy, say) the order stays the one of the names.

use super::js;
use crate::footage::Kind;
use crate::scanner::FileList;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

pub const HOUR: f64 = 3600.0;
/// An event's clips are copied into its folder some minutes after they were recorded
const COPIED_LATE: f64 = 1200.0;
/// A clip cut short is written up to about this much earlier after its name than a whole one
const CUT_SHORT: f64 = 120.0;

/// A clip's day, its name's time (as if UTC) and how long after that the file was written, in
/// seconds: the car's offset from UTC, and about the clip's length.
fn times(f: &crate::scanner::FileEntry) -> Option<(&str, f64, f64)> {
    if f.kind != Kind::Clip || f.size == 0 || f.mtime_ms <= 0.0 {
        return None;
    }
    let name = f.rel.as_str().rsplit('/').next()?;
    let i = js::stamp_at(name)?;
    let stamp = &name[i..i + 19];
    let wall = js::stamp_seconds(stamp);
    Some((&stamp[..10], wall, f.mtime_ms / 1000.0 - wall))
}

/// For a day's clips, (name time, lag): the lag from which a clip was recorded after the clocks
/// went back. None when no hour is repeated, or the file times do not all fit it.
fn changed_at(clips: &[(f64, f64)]) -> Option<f64> {
    let lo = clips.iter().map(|c| c.1).fold(f64::INFINITY, f64::min);
    // (the shortest lag is an offset from UTC, in quarter hours, and a clip's length at most:
    // files written by something else at another time are not this)
    if !(lo.abs() <= 15.0 * HOUR && lo.rem_euclid(900.0) <= CUT_SHORT) {
        return None;
    }
    let from = lo + HOUR - CUT_SHORT;
    let (mut last, mut first) = (f64::NEG_INFINITY, f64::INFINITY);
    for &(wall, lag) in clips {
        if lag >= from {
            if lag > lo + HOUR + COPIED_LATE {
                return None;
            }
            first = first.min(wall);
        } else {
            if lag > lo + COPIED_LATE {
                return None;
            }
            last = last.max(wall);
        }
    }
    // the names overlap, and in true time every clip of one pass is before those of the other
    (first <= last && last < first + HOUR).then_some(from)
}

fn find(files: &FileList) -> HashSet<String> {
    let mut lags: HashMap<&str, (f64, f64)> = HashMap::new();
    for (day, _, lag) in files.iter().filter_map(times) {
        let e = lags.entry(day).or_insert((lag, lag));
        *e = (e.0.min(lag), e.1.max(lag));
    }
    lags.retain(|_, (lo, hi)| (HOUR - CUT_SHORT..=HOUR + COPIED_LATE).contains(&(*hi - *lo)));
    let mut days: HashMap<&str, Vec<(&str, f64, f64)>> = HashMap::new();
    if !lags.is_empty() {
        for f in files.iter() {
            if let Some((day, wall, lag)) = times(f).filter(|t| lags.contains_key(t.0)) {
                days.entry(day).or_default().push((f.rel.as_str(), wall, lag));
            }
        }
    }
    let mut out = HashSet::new();
    for clips in days.values() {
        if let Some(from) = changed_at(&clips.iter().map(|c| (c.1, c.2)).collect::<Vec<_>>()) {
            out.extend(clips.iter().filter(|c| c.2 >= from).map(|c| c.0.to_string()));
        }
    }
    out
}

type Kept = (Weak<FileList>, Arc<HashSet<String>>);
/// what was found for each vehicle's file list, while that list is in use (held weakly: its
/// place in memory is not reused by another)
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// The clips of a scan (their rels) recorded after the clocks went back on their day: the second
/// pass of the repeated hour and the rest of that day. Empty on every other day.
pub fn later(files: &Arc<FileList>) -> Arc<HashSet<String>> {
    let mut kept = KEPT.lock().unwrap();
    kept.retain(|k| k.0.strong_count() > 0);
    if let Some(k) = kept.iter().find(|k| std::ptr::eq(k.0.as_ptr(), Arc::as_ptr(files))) {
        return k.1.clone();
    }
    let found = Arc::new(find(files));
    kept.push((Arc::downgrade(files), found.clone()));
    found
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::scanner::FileEntry;

    /// A front clip as the scan lists it: its folder, its name's time, and the file's time after
    /// that in seconds (the car's offset from UTC and the clip's length).
    pub fn clip(folder: &str, stamp: &str, lag: f64) -> FileEntry {
        let rel = format!("TeslaCam/{folder}/{stamp}-front.mp4");
        let c = crate::footage::classify(&rel).unwrap();
        let t = (js::stamp_seconds(stamp) + lag) * 1000.0;
        FileEntry { rel: rel.into(), size: 10, mtime_ms: t, ctime_ms: t, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: stamp[..10].into(), camera: c.camera, event_id: c.event_id }
    }

    /// New York's change of 2026-11-01: 01:00 to 01:59 recorded in summer time (UTC-4), then again (UTC-5)
    pub const SUMMER: f64 = 4.0 * HOUR + 60.0;
    pub const WINTER: f64 = 5.0 * HOUR + 60.0;

    fn found(files: Vec<FileEntry>) -> Vec<String> {
        let mut v: Vec<String> = later(&Arc::new(FileList::from(files))).iter().map(|r| r.rsplit('/').next().unwrap()[11..19].to_string()).collect();
        v.sort();
        v
    }

    #[test]
    fn the_second_pass_and_the_rest_of_its_day_are_told_by_the_files_own_times() {
        let day = || {
            vec![
                clip("RecentClips", "2026-10-31_23-30-00", SUMMER),
                clip("RecentClips", "2026-11-01_00-30-00", SUMMER),
                clip("RecentClips", "2026-11-01_01-10-00", SUMMER),
                clip("RecentClips", "2026-11-01_01-11-00", SUMMER),
                clip("RecentClips", "2026-11-01_01-10-30", WINTER),
                // (cut short, and copied into an event ten minutes later)
                clip("RecentClips", "2026-11-01_01-11-30", WINTER - 55.0),
                clip("SavedClips/2026-11-01_01-20-00", "2026-11-01_01-11-00", SUMMER + 600.0),
                clip("SavedClips/2026-11-01_01-21-00", "2026-11-01_01-11-30", WINTER + 600.0),
                clip("RecentClips", "2026-11-01_09-00-00", WINTER),
                clip("RecentClips", "2026-11-02_09-00-00", WINTER),
            ]
        };
        assert_eq!(found(day()), ["01-10-30", "01-11-30", "01-11-30", "09-00-00"]);
        // one file written by something else that day: nothing is known for sure, nothing changes
        let mut copied = day();
        copied.push(clip("RecentClips", "2026-11-01_12-00-00", WINTER + 90_000.0));
        assert!(found(copied).is_empty());
    }

    #[test]
    fn nothing_is_told_apart_where_no_hour_is_repeated() {
        // the names alone are in order: the car was parked over the change, or it is spring
        assert!(found(vec![clip("RecentClips", "2026-11-01_00-30-00", SUMMER), clip("RecentClips", "2026-11-01_09-00-00", WINTER)]).is_empty());
        assert!(found(vec![clip("RecentClips", "2026-03-08_01-30-00", WINTER), clip("RecentClips", "2026-03-08_03-30-00", SUMMER)]).is_empty());
        // an hour's difference in the wrong order is no clock change
        assert!(found(vec![clip("RecentClips", "2026-11-01_12-00-00", SUMMER), clip("RecentClips", "2026-11-01_01-00-00", WINTER)]).is_empty());
        // files all written by one copy on another day
        assert!(found((0..9).map(|m| clip("RecentClips", &format!("2026-11-01_01-0{m}-00"), 400_000.0 - 60.0 * m as f64)).collect()).is_empty());
    }
}
