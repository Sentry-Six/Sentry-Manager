//! The night the clocks go back: the car records an hour twice under the same names (01:00 to
//! 01:59, and again), so by their names its two passes are mixed. A file's own time still says
//! which pass a clip is of: for the clips after the change it is an hour further from the name
//! than for those before. Only a day on which the clocks of the vehicle's time zone do go back, and
//! whose files all say so clearly, is told apart; on any other day (file times lost in a copy, or
//! clips converted an hour later, say) the order stays the one of the names.

use super::js;
use crate::footage::{tz, Kind};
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

/// The hour a day (YYYY-MM-DD) has twice in a time zone, as name times (as if UTC): what the
/// clocks go back to, and what they go back from. None on a day they do not go back an hour.
fn repeated_hour(day: &str, zone: tz::Zone) -> Option<(f64, f64)> {
    let midnight = js::stamp_seconds(&format!("{day}_00-00-00")) as i64;
    let offset = |t: i64| tz::offset_secs(t * 1000, zone);
    // (a change is on a quarter hour; the day begins up to 15 hours from midnight UTC)
    (-60..=156).map(|q| midnight + q * 900).find_map(|t| {
        let (before, after) = (offset(t - 900), offset(t));
        let back_to = t + after;
        (before - after == HOUR as i64 && (midnight..midnight + 86_400).contains(&back_to)).then_some((back_to as f64, (t + before) as f64))
    })
}

/// For a day's clips, (rel, name time, lag), and the hour it has twice: the lag from which a clip
/// was recorded after the clocks went back. None when the file times do not all fit it.
fn changed_at(clips: &[(&str, f64, f64)], (back_to, back_from): (f64, f64)) -> Option<f64> {
    let lo = clips.iter().map(|c| c.2).fold(f64::INFINITY, f64::min);
    // (the shortest lag is an offset from UTC, in quarter hours, and a clip's length at most:
    // files written by something else at another time are not this)
    if !(lo.abs() <= 15.0 * HOUR && lo.rem_euclid(900.0) <= CUT_SHORT) {
        return None;
    }
    let from = lo + HOUR - CUT_SHORT;
    let (mut last, mut first) = (f64::NEG_INFINITY, f64::INFINITY);
    for &(_, wall, lag) in clips {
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
    // the names overlap, and each pass is on its side of the change
    if !(first <= last && last < back_from && first >= back_to) {
        return None;
    }
    // the cameras of one moment are written together: one of them an hour later was converted then
    let moment = |rel: &str| -> Option<String> {
        let name = rel.rfind('/').map_or(0, |s| s + 1);
        Some(rel[..name + js::stamp_at(&rel[name..])? + 19].to_string())
    };
    let before: HashSet<String> = clips.iter().filter(|c| c.2 < from).filter_map(|c| moment(c.0)).collect();
    (!clips.iter().filter(|c| c.2 >= from).filter_map(|c| moment(c.0)).any(|m| before.contains(&m))).then_some(from)
}

fn find(files: &FileList, timezone: &str) -> HashSet<String> {
    let Some(zone) = tz::zone(timezone) else { return HashSet::new() };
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
    for (day, clips) in &days {
        if let Some(from) = repeated_hour(day, zone).and_then(|hour| changed_at(clips, hour)) {
            out.extend(clips.iter().filter(|c| c.2 >= from).map(|c| c.0.to_string()));
        }
    }
    out
}

type Kept = (Weak<FileList>, String, Arc<HashSet<String>>);
/// what was found for each vehicle's file list and time zone, while that list is in use (held weakly: its
/// place in memory is not reused by another)
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// The clips of a scan (their rels) recorded after the clocks went back on their day: the second
/// pass of the repeated hour and the rest of that day. Empty on every other day. `timezone`: the
/// vehicle's own.
pub fn later(files: &Arc<FileList>, timezone: &str) -> Arc<HashSet<String>> {
    let mut kept = KEPT.lock().unwrap();
    kept.retain(|k| k.0.strong_count() > 0);
    if let Some(k) = kept.iter().find(|k| std::ptr::eq(k.0.as_ptr(), Arc::as_ptr(files)) && k.1 == timezone) {
        return k.2.clone();
    }
    let found = Arc::new(find(files, timezone));
    kept.push((Arc::downgrade(files), timezone.to_string(), found.clone()));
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
        FileEntry { identity: None, rel: rel.into(), size: 10, mtime_ms: t, ctime_ms: t, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: stamp[..10].into(), camera: c.camera, event_id: c.event_id }
    }

    /// New York's change of 2026-11-01: 01:00 to 01:59 recorded in summer time (UTC-4), then again (UTC-5)
    pub const SUMMER: f64 = 4.0 * HOUR + 60.0;
    pub const WINTER: f64 = 5.0 * HOUR + 60.0;

    fn found(files: Vec<FileEntry>) -> Vec<String> {
        found_in(files, "America/New_York")
    }

    fn found_in(files: Vec<FileEntry>, timezone: &str) -> Vec<String> {
        let mut v: Vec<String> = later(&Arc::new(FileList::from(files)), timezone).iter().map(|r| r.rsplit('/').next().unwrap()[11..19].to_string()).collect();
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
        assert_eq!(found_in(day(), "US/Eastern").len(), 4, "an old name of the same zone");
        // a time zone whose clocks do not go back that day, or not known
        for zone in ["UTC", "America/Phoenix", "Europe/Berlin", "-05:00", ""] {
            assert!(found_in(day(), zone).is_empty(), "{zone}");
        }
        // one file written by something else that day: nothing is known for sure, nothing changes
        let mut copied = day();
        copied.push(clip("RecentClips", "2026-11-01_12-00-00", WINTER + 90_000.0));
        assert!(found(copied).is_empty());
    }

    #[test]
    fn the_list_of_one_scan_is_read_again_in_another_time_zone() {
        let files = Arc::new(FileList::from(vec![clip("RecentClips", "2026-11-01_01-10-00", SUMMER), clip("RecentClips", "2026-11-01_01-10-30", WINTER), clip("RecentClips", "2026-11-01_01-11-00", SUMMER)]));
        assert_eq!((later(&files, "UTC").len(), later(&files, "America/New_York").len(), later(&files, "UTC").len()), (0, 1, 0));
    }

    #[test]
    fn the_repeated_hour_is_the_one_of_the_day_and_the_zone() {
        let hour = |day: &str, zone: &str| repeated_hour(day, tz::zone(zone).unwrap()).map(|(a, b)| (js::wall(a), js::wall(b)));
        let of = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(hour("2026-11-01", "America/New_York"), of("2026-11-01 01:00:00", "2026-11-01 02:00:00"));
        assert_eq!(hour("2026-10-25", "Europe/Berlin"), of("2026-10-25 02:00:00", "2026-10-25 03:00:00"));
        assert_eq!(hour("2026-04-05", "Australia/Sydney"), of("2026-04-05 02:00:00", "2026-04-05 03:00:00"));
        // the day before and after, the spring change, and no change at all
        for day in ["2026-10-31", "2026-11-02", "2026-03-08", "2026-07-01"] {
            assert_eq!(hour(day, "America/New_York"), None, "{day}");
        }
    }

    #[test]
    fn clips_converted_an_hour_later_are_not_a_second_pass() {
        // a drive from 08:00, converted from 09:16 on; one clip, or one camera of it, stayed as it was
        let drive = |day: &str, h: &str, offset: f64| -> Vec<FileEntry> {
            (0..16).map(|m| clip("RecentClips", &format!("{day}_{h}-{m:02}-00"), if m == 5 { offset + 60.0 } else { offset + 4560.0 - 45.0 * m as f64 })).collect()
        };
        assert!(found(drive("2026-07-10", "08", 4.0 * HOUR)).is_empty(), "an ordinary day");
        assert!(found(drive("2026-11-01", "08", 5.0 * HOUR)).is_empty(), "the day of the change, long after it");
        // within the repeated hour itself: the cameras of one minute are in both groups
        let mut night = drive("2026-11-01", "01", 4.0 * HOUR);
        let mut side = clip("RecentClips", "2026-11-01_01-05-00", 4.0 * HOUR + 4335.0);
        side.rel = "TeslaCam/RecentClips/2026-11-01_01-05-00-back.mp4".into();
        night.push(side);
        assert!(found(night).is_empty());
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
