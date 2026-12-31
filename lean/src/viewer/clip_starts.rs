//! Clips the car named late. It names some RecentClips clips up to a minute after they start,
//! while the footage runs straight on: such a clip and the next one then overlap by their names,
//! and before it there is a hole that is none. Where the clip's measured length (the speed index:
//! one entry a second) and the clips around it say so clearly, its start is its name less that
//! overlap. In every doubt the name stands. CAN cleanup also keeps the possible earlier time.
//! The name stays the clip's key everywhere. Reads the index's day files, never video.

use super::clock_back;
use super::ctx::{Ctx, Files};
use super::js;
use super::speed_index::SpeedIndex;
use crate::footage::{self, Kind};
use crate::scanner::{FileEntry, FileList};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

/// An overlap of up to this many seconds is the car's rounding, not a late name
const ROUNDING: i64 = 3;
/// A corrected start may lie this much before the end of the clip before
const SLACK: i64 = 2;
/// The length taken for a clip not measured
const MINUTE: i64 = 60;
/// The earliest possible start until the index knows the length (see late_run).
pub(crate) const MAX_LATE: u32 = (MINUTE - 1) as u32;
/// A clip ending no longer than this before another starts leads straight on to it
const CLOSE: i64 = 15;
/// Clips further apart than this say nothing of each other
const APART: i64 = 120;
const DAY: i64 = 86_400;

/// One moment of a folder (a clip, whatever its cameras), for late_names.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    /// its name's time, in seconds (as if UTC)
    pub name: i64,
    /// its measured length in seconds, None when not known
    pub len: Option<i64>,
    /// from after the clocks went back (clock_back.rs)
    pub clock_back: bool,
}

/// How many seconds late each clip of one folder is named; None: not late, or not surely. The
/// clips are by name, earliest first, each moment once. Worked from the last one back.
pub fn late_names(clips: &[Clip]) -> Vec<Option<u32>> {
    let mut out = vec![None; clips.len()];
    // where the clip after starts; None: there is none, or its time is in doubt
    let mut next: Option<i64> = None;
    let mut i = clips.len();
    while i > 0 {
        i -= 1;
        let clip = &clips[i];
        let after = next.replace(clip.name);
        let Some(follows) = clips.get(i + 1) else { continue };
        let overlaps = |start: i64| clip.len.is_some_and(|len| start - clip.name < len - ROUNDING);
        let Some(after) = after else {
            // (by the name of a clip in doubt nothing is told of this one)
            if overlaps(follows.name) {
                next = None;
            }
            continue;
        };
        if clip.clock_back || follows.clock_back || !overlaps(after) {
            continue;
        }
        // (names this close are the cameras of one moment, not a clip and the next)
        if follows.name - clip.name <= ROUNDING {
            continue;
        }
        match late_run(clips, i, after) {
            Some(late) => {
                for (k, l) in late.iter().enumerate() {
                    out[i - k] = Some(*l as u32);
                }
                i -= late.len() - 1;
                next = Some(clips[i].name - late[late.len() - 1]);
            }
            None => next = None,
        }
    }
    out
}

/// The clips named late up to clip `last`, when the one after it starts at `next`: how late each
/// is, the last first. A clip before that the corrected start would run into must be late itself.
/// None when it does not all fit.
fn late_run(clips: &[Clip], last: usize, mut next: i64) -> Option<Vec<i64>> {
    let mut late = Vec::new();
    // two of the names are a clip's length apart: they are of one clock, so it may be the car's
    // clock that was set back after them, unless the footage before leads straight on to them
    let mut one_clock = false;
    let mut i = last;
    loop {
        let clip = &clips[i];
        let len = clip.len.filter(|_| !clip.clock_back)?;
        let by = len - (next - clip.name);
        if by <= ROUNDING || by >= MINUTE {
            return None;
        }
        late.push(by);
        let start = clip.name - by;
        let Some(before) = i.checked_sub(1).map(|p| &clips[p]) else { return (!one_clock).then_some(late) };
        let end = before.name + before.len.unwrap_or(MINUTE);
        if end - start <= SLACK {
            return (!one_clock || start - end <= CLOSE).then_some(late);
        }
        one_clock |= (clip.name - end).abs() <= ROUNDING;
        next = start;
        i -= 1;
    }
}

/// How many whole seconds (4 to 59) the clip `rel` of a vehicle (any camera of it) is named later
/// than it starts. None: not late, not known, not a RecentClips clip, or no viewer runs.
pub fn late_of(vehicle_id: &str, rel: &str) -> Option<u32> {
    lates(vehicle_id)?.of(rel)
}

/// late_of for many clips of a vehicle.
pub fn lates(vehicle_id: &str) -> Option<Lates> {
    super::get()?.clip_starts.lates(vehicle_id)
}

/// By a moment's path (its folder and its stamp), how late it is named. Cleanup also needs
/// to distinguish a missing measurement from a measured clip with no correction.
#[derive(Default)]
struct Day {
    late: HashMap<String, u32>,
    unmeasured: HashSet<String>,
}
type LateOf = Arc<Day>;

/// A cached decision about coverage is good only while all the days it used are current.
pub(crate) struct Measurements(HashMap<String, Weak<Day>>);

/// What was found for a vehicle's file list and time zone, while that list is in use.
struct Kept {
    list: Weak<FileList>,
    zone: String,
    /// the RecentClips clips of each day: their places in the list
    by_day: Arc<HashMap<String, Vec<u32>>>,
    /// by day, with how often the index of that day and the two beside it had changed
    days: HashMap<String, ([u64; 3], LateOf)>,
}

impl Kept {
    fn is_of(&self, files: &Files, zone: &str) -> bool {
        std::ptr::eq(self.list.as_ptr(), Arc::as_ptr(files)) && self.zone == zone
    }
}

pub struct ClipStarts {
    ctx: Arc<dyn Ctx>,
    index: Arc<SpeedIndex>,
    kept: Mutex<HashMap<String, Kept>>,
}

/// The late names of a vehicle as its last scan has it.
pub struct Lates {
    starts: Arc<ClipStarts>,
    vid: String,
    files: Files,
    zone: String,
    days: RefCell<HashMap<String, LateOf>>,
}

impl Lates {
    /// As late_of.
    pub fn of(&self, rel: &str) -> Option<u32> {
        self.offset(rel).filter(|&by| by > 0)
    }

    /// Some(0) for a measured clip left at its name; None if timing is not known.
    pub(crate) fn offset(&self, rel: &str) -> Option<u32> {
        let (key, stamp) = self.files.get(rel).filter(|f| is_recent(f)).and_then(|_| moment(rel))?;
        let day = &stamp[..10];
        let mut days = self.days.borrow_mut();
        if !days.contains_key(day) {
            days.insert(day.to_string(), self.starts.day(&self.vid, &self.files, &self.zone, day));
        }
        let data = days.get(day)?;
        (!data.unmeasured.contains(key)).then(|| data.late.get(key).copied().unwrap_or(0))
    }

    pub(crate) fn measurements(&self) -> Measurements {
        Measurements(self.days.borrow().iter().map(|(day, m)| (day.clone(), Arc::downgrade(m))).collect())
    }

    pub(crate) fn unchanged(&self, before: &Measurements) -> bool {
        before.0.iter().all(|(day, old)| {
            let now = self.starts.day(&self.vid, &self.files, &self.zone, day);
            std::ptr::eq(old.as_ptr(), Arc::as_ptr(&now))
        })
    }

    /// The same for the RecentClips clip with this stamp (YYYY-MM-DD_HH-MM-SS), whatever its folder.
    pub fn named(&self, stamp: &str) -> Option<u32> {
        let day = stamp.get(..10)?;
        let mut days = self.days.borrow_mut();
        if !days.contains_key(day) {
            days.insert(day.to_string(), self.starts.day(&self.vid, &self.files, &self.zone, day));
        }
        days.get(day)?.late.iter().find(|(key, _)| key.ends_with(stamp)).map(|(_, l)| *l)
    }
}

fn is_recent(f: &FileEntry) -> bool {
    f.kind == Kind::Clip && f.typ == "RecentClips" && f.camera.is_some()
}

/// A clip's path up to its stamp (the same for all its cameras), and the stamp.
fn moment(rel: &str) -> Option<(&str, &str)> {
    let at = rel.rfind('/').map_or(0, |i| i + 1);
    let stamp = footage::ts_from(&rel[at..]).filter(|s| rel[at..].starts_with(*s))?;
    Some((&rel[..at + stamp.len()], stamp))
}

struct Moment<'a> {
    key: &'a str,
    name: i64,
    /// the front camera's clip, which the index measures
    front: Option<&'a str>,
    clock_back: bool,
}

/// The moments of some clips of the list, by folder, earliest first.
fn moments<'a>(files: &'a FileList, at: Option<&Vec<u32>>, later: &HashSet<String>) -> HashMap<&'a str, Vec<Moment<'a>>> {
    let mut all: BTreeMap<&'a str, Moment<'a>> = BTreeMap::new();
    for &i in at.into_iter().flatten() {
        let f = &files[i as usize];
        let rel = f.rel.as_str();
        let Some((key, stamp)) = moment(rel) else { continue };
        let m = all.entry(key).or_insert_with(|| Moment { key, name: footage::key_seconds(stamp), front: None, clock_back: false });
        if f.camera.as_deref() == Some("front") {
            m.front = Some(rel);
        }
        m.clock_back |= later.contains(rel);
    }
    let mut out: HashMap<&'a str, Vec<Moment<'a>>> = HashMap::new();
    for (key, m) in all {
        out.entry(&key[..key.rfind('/').map_or(0, |i| i + 1)]).or_default().push(m);
    }
    out
}

impl ClipStarts {
    pub fn new(ctx: Arc<dyn Ctx>, index: Arc<SpeedIndex>) -> Arc<ClipStarts> {
        Arc::new(ClipStarts { ctx, index, kept: Mutex::new(HashMap::new()) })
    }

    /// The late names of a vehicle (None before its first scan): each day is worked out once.
    pub fn lates(self: &Arc<Self>, vid: &str) -> Option<Lates> {
        let (files, zone) = (self.ctx.files(vid)?, self.ctx.vehicle(vid)?.timezone);
        Some(Lates { starts: self.clone(), vid: vid.to_string(), files, zone, days: RefCell::new(HashMap::new()) })
    }

    /// The late names of a day (the date in the names), kept until the list or the index changes.
    fn day(&self, vid: &str, files: &Files, zone: &str, day: &str) -> LateOf {
        let days = [js::add_days(day, -1), day.to_string(), js::add_days(day, 1)];
        // (asked before the lengths are read: a clip indexed meanwhile makes it be worked out again)
        let versions = [0, 1, 2].map(|i| self.index.version(vid, &days[i], files));
        let by_day = {
            let mut kept = self.kept.lock().unwrap();
            if !kept.get(vid).is_some_and(|k| k.is_of(files, zone)) {
                kept.retain(|_, k| k.list.strong_count() > 0);
                let mut by_day: HashMap<String, Vec<u32>> = HashMap::new();
                for (i, f) in files.values().enumerate().filter(|(_, f)| is_recent(f)) {
                    let Some((_, stamp)) = moment(f.rel.as_str()) else { continue };
                    match by_day.get_mut(&stamp[..10]) {
                        Some(at) => at.push(i as u32),
                        None => {
                            by_day.insert(stamp[..10].to_string(), vec![i as u32]);
                        }
                    }
                }
                kept.insert(vid.to_string(), Kept { list: Arc::downgrade(files), zone: zone.to_string(), by_day: Arc::new(by_day), days: HashMap::new() });
            }
            let Some(k) = kept.get(vid) else { return LateOf::default() };
            if let Some((_, late)) = k.days.get(day).filter(|(v, _)| *v == versions) {
                return late.clone();
            }
            k.by_day.clone()
        };
        let late: LateOf = Arc::new(self.find(vid, files, zone, &days, &by_day));
        if let Some(k) = self.kept.lock().unwrap().get_mut(vid).filter(|k| k.is_of(files, zone)) {
            k.days.insert(day.to_string(), (versions, late.clone()));
        }
        late
    }

    /// The late names of the middle one of three days. The other two count where footage runs on
    /// over midnight.
    fn find(&self, vid: &str, files: &Files, zone: &str, days: &[String; 3], by_day: &HashMap<String, Vec<u32>>) -> Day {
        let mut out = Day::default();
        if !by_day.contains_key(&days[1]) {
            return out;
        }
        let later = clock_back::later(files, zone);
        let here = moments(files, by_day.get(&days[1]), &later);
        let midnight = footage::key_seconds(&format!("{}_00-00-00", days[1]));
        let any = |near: &dyn Fn(i64) -> bool| here.values().flatten().any(|m| near(m.name));
        let runs_in = any(&|t: i64| t < midnight + APART);
        let runs_on = any(&|t: i64| t >= midnight + DAY - APART);
        let beside = |wanted: bool, day: &String| if wanted { moments(files, by_day.get(day), &later) } else { HashMap::new() };
        let (before, after) = (beside(runs_in, &days[0]), beside(runs_on, &days[2]));
        let mut lengths = self.index.lengths(vid, &days[1], files);
        if !before.is_empty() {
            lengths.extend(self.index.lengths(vid, &days[0], files));
        }
        if !after.is_empty() {
            lengths.extend(self.index.lengths(vid, &days[2], files));
        }
        let clip = |m: &Moment| Clip { name: m.name, len: m.front.and_then(|rel| lengths.get(rel)).map(|l| *l as i64), clock_back: m.clock_back };
        for (dir, list) in &here {
            // the evening before, back to where its footage last stopped
            let evening = before.get(dir).map(Vec::as_slice).unwrap_or_default();
            let (mut from, mut next) = (evening.len(), list[0].name);
            while from > 0 && next - evening[from - 1].name <= APART {
                from -= 1;
                next = evening[from].name;
            }
            // and the next morning, on to where it stops
            let morning = after.get(dir).map(Vec::as_slice).unwrap_or_default();
            let (mut to, mut last) = (0, list[list.len() - 1].name);
            while to < morning.len() && morning[to].name - last <= APART {
                last = morning[to].name;
                to += 1;
            }
            let clips: Vec<Clip> = evening[from..].iter().chain(list).chain(&morning[..to]).map(clip).collect();
            let first = evening.len() - from;
            for ((m, clip), l) in list.iter().zip(&clips[first..]).zip(&late_names(&clips)[first..]) {
                if let Some(l) = l {
                    out.late.insert(m.key.to_string(), *l);
                } else if clip.len.is_none() {
                    out.unmeasured.insert(m.key.to_string());
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewer::testkit::{self, Car};

    /// "HH-MM-SS" (from 24-00-00 on: the next day) and a length.
    fn clip(t: &str, len: impl Into<Option<i64>>) -> Clip {
        let n = |a: usize| t[a..a + 2].parse::<i64>().unwrap();
        Clip { name: n(0) * 3600 + n(3) * 60 + n(6), len: len.into(), clock_back: false }
    }

    fn late(clips: &[(&str, i64)]) -> Vec<Option<u32>> {
        late_names(&clips.iter().map(|(t, len)| clip(t, *len)).collect::<Vec<_>>())
    }

    #[test]
    fn a_clip_named_late_starts_where_the_next_one_says() {
        // (13:00:51 is 35 s before the next, and 60 s long: it began at 13:00:26, 6 s after the one before)
        assert_eq!(late(&[("12-59-21", 59), ("13-00-51", 60), ("13-01-26", 60)]), [None, Some(25), None]);
        // the first of a drive, and one after a long pause
        assert_eq!(late(&[("13-00-51", 60), ("13-01-26", 60)]), [Some(25), None]);
        assert_eq!(late(&[("09-00-00", 60), ("13-00-51", 60), ("13-01-26", 60)]), [None, Some(25), None]);
        // clips a minute or a second less apart, and a pause, are as named
        assert_eq!(late(&[("13-00-00", 60), ("13-01-00", 60), ("13-01-57", 60), ("13-02-58", 60), ("13-09-00", 60)]), [None; 5]);
        assert!(late(&[]).is_empty());
        assert_eq!(late(&[("13-00-00", 60)]), [None]);
    }

    #[test]
    fn a_start_that_would_run_into_the_clip_before_is_not_taken() {
        // (two seconds are rounding, five are not)
        assert_eq!(late(&[("13-00-00", 60), ("13-01-20", 60), ("13-01-58", 60)]), [None, Some(22), None]);
        assert_eq!(late(&[("12-59-00", 60), ("13-00-00", 60), ("13-01-20", 60), ("13-01-55", 60)]), [None; 4]);
        // a minute late or more is something else
        assert_eq!(late(&[("13-00-51", 90), ("13-01-21", 60)]), [None, None]);
        assert_eq!(late(&[("13-00-51", 89), ("13-01-21", 60)]), [Some(59), None]);
        // another camera's file named a second later is no next clip
        assert_eq!(late_names(&[clip("13-00-51", 60), clip("13-00-52", None::<i64>), clip("13-01-51", 60)]), [None; 3]);
    }

    #[test]
    fn lengths_not_known_are_never_guessed() {
        // its own, that of the one after (not needed), and that of the one before (a minute)
        let of = |a: Option<i64>, b: Option<i64>, c: Option<i64>, first: &str| late_names(&[clip(first, a), clip("13-00-51", b), clip("13-01-26", c)]);
        assert_eq!(of(Some(59), None, Some(60), "12-59-21"), [None; 3]);
        assert_eq!(of(None, Some(60), None, "12-59-21"), [None, Some(25), None]);
        assert_eq!(of(None, Some(60), None, "12-59-40"), [None; 3], "it would run into the one before");
    }

    #[test]
    fn a_run_of_late_names_is_worked_out_from_its_end() {
        // (truly 10:00:00, 10:01:00, 10:02:00, 10:03:00)
        assert_eq!(late(&[("10-00-00", 60), ("10-01-30", 60), ("10-02-20", 60), ("10-03-00", 60)]), [None, Some(30), Some(20), None]);
        // two of them late by as much, the footage before leading straight on to them
        assert_eq!(late(&[("10-00-00", 60), ("10-01-30", 60), ("10-02-30", 60), ("10-03-00", 60)]), [None, Some(30), Some(30), None]);
        // two runs of one drive
        assert_eq!(late(&[("10-00-00", 60), ("10-01-30", 60), ("10-02-00", 60), ("10-03-00", 60), ("10-04-40", 60), ("10-05-00", 60)]), [None, Some(30), None, None, Some(40), None]);
    }

    #[test]
    fn a_clock_set_back_is_not_a_late_name() {
        // set back 25 s after three clips: every name was right when it was given
        assert_eq!(late(&[("10-00-00", 60), ("10-01-00", 60), ("10-02-00", 60), ("10-02-35", 60), ("10-03-35", 60)]), [None; 5]);
        // the same after a drive earlier that day, and set back 90 s, the names mixed
        assert_eq!(late(&[("08-00-00", 60), ("10-01-00", 60), ("10-02-00", 60), ("10-02-35", 60)]), [None; 4]);
        assert_eq!(late(&[("10-00-00", 60), ("10-01-00", 60), ("10-01-30", 60), ("10-02-00", 60), ("10-02-30", 60), ("10-03-30", 60)]), [None; 6]);
        // the hour the clocks go back over (clock_back.rs)
        for after in [1, 2] {
            let mut clips = [clip("12-59-21", 59), clip("13-00-51", 60), clip("13-01-26", 60)];
            clips[after].clock_back = true;
            assert_eq!(late_names(&clips), [None; 3], "clip {after}");
        }
    }

    fn write_index(car: &Car, day: &str, clips: &[(&str, usize)]) {
        let entries: serde_json::Map<String, serde_json::Value> = clips.iter().map(|(rel, len)| (rel.to_string(), serde_json::json!([10, 5, vec![1; *len], null]))).collect();
        std::fs::create_dir_all(car.data.join("speeds/v1")).unwrap();
        std::fs::write(car.data.join(format!("speeds/v1/{day}.json")), serde_json::Value::Object(entries).to_string()).unwrap();
    }

    fn set_files(car: &Car, rels: &[&str]) {
        let list = rels.iter().map(|rel| {
            let c = footage::classify(rel).unwrap();
            (rel.to_string(), FileEntry { identity: None, rel: (*rel).into(), size: 10, mtime_ms: 5.0, ctime_ms: 5.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: c.day.unwrap(), camera: c.camera, event_id: c.event_id })
        });
        car.ctx.files.lock().unwrap().insert("v1".into(), Arc::new(list.collect()));
    }

    fn starts(car: &Car) -> (Arc<SpeedIndex>, Arc<ClipStarts>) {
        let pace = Arc::new(crate::viewer::pace::Pace::fixed(|| false));
        let index = SpeedIndex::new(car.data.join("speeds"), car.ctx.clone(), pace, 0, crate::viewer::telemetry_api::Limiter::new(|| 1));
        (index.clone(), ClipStarts::new(car.ctx.clone(), index))
    }

    #[test]
    fn every_camera_of_a_late_clip_is_late_and_its_copy_in_an_event_is_not() {
        let car = Car::new("starts-cameras");
        let (a, b, c) = ("RecentClips/2026-11-10_12-59-21-front.mp4", "RecentClips/2026-11-10_13-00-51-front.mp4", "RecentClips/2026-11-10_13-01-26-front.mp4");
        let back = "RecentClips/2026-11-10_13-00-51-back.mp4";
        let copies = ["SentryClips/2026-11-10_13-02-00/2026-11-10_13-00-51-front.mp4", "SentryClips/2026-11-10_13-02-00/2026-11-10_13-01-26-front.mp4"];
        write_index(&car, "2026-11-10", &[(a, 59), (b, 60), (c, 60), (copies[0], 60), (copies[1], 60)]);
        set_files(&car, &[a, back, b, c, copies[0], copies[1]]);
        let (_, starts) = starts(&car);
        let lates = starts.lates("v1").unwrap();
        assert_eq!([a, b, back, c, copies[0], copies[1], "RecentClips/none.mp4"].map(|rel| lates.of(rel)), [None, Some(25), Some(25), None, None, None, None]);
        assert_eq!(["2026-11-10_13-00-51", "2026-11-10_13-01-26", "x"].map(|stamp| lates.named(stamp)), [Some(25), None, None]);
        assert!(starts.lates("other").is_none());
        // a copy alone in another folder is no next clip
        set_files(&car, &[a, b, copies[1]]);
        assert_eq!(starts.lates("v1").unwrap().of(b), None);
    }

    #[test]
    fn footage_over_midnight_is_told_from_both_days() {
        let car = Car::new("starts-midnight");
        let rels = ["RecentClips/2026-11-10_23-58-00-front.mp4", "RecentClips/2026-11-10_23-59-40-front.mp4", "RecentClips/2026-11-11_00-00-30-front.mp4", "RecentClips/2026-11-11_00-01-00-front.mp4"];
        write_index(&car, "2026-11-10", &[(rels[0], 60), (rels[1], 60)]);
        write_index(&car, "2026-11-11", &[(rels[2], 60), (rels[3], 60)]);
        set_files(&car, &rels);
        let (_, starts) = starts(&car);
        let lates = starts.lates("v1").unwrap();
        // (truly 23:58, 23:59, 00:00 and 00:01)
        assert_eq!(rels.map(|rel| lates.of(rel)), [None, Some(40), Some(30), None]);
        // a folder a day: the last clip of one has no next
        let apart = rels.map(|r| r.replace("RecentClips/", &format!("RecentClips/{}/", &r[12..22])));
        let apart: Vec<&str> = apart.iter().map(String::as_str).collect();
        write_index(&car, "2026-11-10", &[(apart[0], 60), (apart[1], 60)]);
        write_index(&car, "2026-11-11", &[(apart[2], 60), (apart[3], 60)]);
        set_files(&car, &apart);
        let (_, starts) = super::tests::starts(&car);
        let lates = starts.lates("v1").unwrap();
        assert_eq!(apart.iter().map(|rel| lates.of(rel)).collect::<Vec<_>>(), [None, None, Some(30), None]);
    }

    #[test]
    fn it_is_worked_out_again_when_the_index_or_the_scan_changes() {
        let car = Car::new("starts-changes");
        let rel = |t: &str| format!("RecentClips/2026-11-10_{t}-front.mp4");
        let (late, next) = (rel("13-00-51"), rel("13-01-26"));
        testkit::drive(&car.root.join(&late), &[10.0; 60], 41.88, -87.63);
        testkit::drive(&car.root.join(&next), &[10.0; 60], 41.88, -87.63);
        car.scan();
        let (index, starts) = starts(&car);
        let of = |rel: &str| starts.lates("v1").unwrap().of(rel);
        assert_eq!(of(&late), None, "not measured yet");
        let before = starts.lates("v1").unwrap();
        assert_eq!(before.offset(&late), None);
        let seen = before.measurements();
        assert!(starts.lates("v1").unwrap().unchanged(&seen));
        let f = car.ctx.files.lock().unwrap()["v1"].get(&late).cloned().unwrap();
        index.clip(Some("v1"), Some(&late), &car.root.join(&late), f.size, f.mtime_ms);
        assert!(!starts.lates("v1").unwrap().unchanged(&seen));
        assert_eq!(of(&late), Some(25));
        std::fs::remove_file(car.root.join(&next)).unwrap();
        car.scan();
        assert_eq!(of(&late), None, "the clip after it is gone");
        assert_eq!(starts.lates("v1").unwrap().offset(&late), Some(0));
    }
}
