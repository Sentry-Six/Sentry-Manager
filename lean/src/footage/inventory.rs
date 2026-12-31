//! Recordings from a scan (a port of server/inventory.js): each Sentry /
//! Saved event folder is one recording; Recent (and other) clips are grouped
//! into drives, a gap of more than 90 s between one-minute clips starting a
//! new one. Day cards summarize them; clip codecs (read from the MP4 headers
//! after each scan) tell encoded recordings from Tesla's originals.

use crate::footage::{self, Kind};
use crate::scanner::{FileEntry, FileList};
use std::sync::Arc;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

const SESSION_GAP_S: i64 = 90;

/// The first day a clip's name can be its date (see named_before_tesla).
pub const FIRST_DAY: &str = "2018-10-01";

/// Each file's codec as the catalog knows it, two bytes a file of the scan's list:
/// 0 not read yet, 1 read without a codec, 2.. a codec name.
#[derive(Default)]
pub struct Codecs {
    list: std::sync::Arc<crate::scanner::FileList>,
    code: Vec<u16>,
    names: Vec<String>,
}

impl Codecs {
    /// `known`: (rel, codec) as the catalog has them; rels not in the list are left out
    pub fn new(list: std::sync::Arc<crate::scanner::FileList>, known: impl IntoIterator<Item = (String, Option<String>)>) -> Codecs {
        let mut codecs = Codecs::none(list);
        for (rel, c) in known {
            codecs.set(&rel, c.as_deref());
        }
        codecs
    }

    /// No codec read yet of any file of the list.
    pub fn none(list: std::sync::Arc<crate::scanner::FileList>) -> Codecs {
        Codecs { code: vec![0u16; list.len()], list, names: Vec::new() }
    }

    /// The codec read of `rel` (a rel not in the list is left out).
    pub fn set(&mut self, rel: &str, c: Option<&str>) {
        if let Some(i) = self.list.position(rel) {
            self.set_at(i, c);
        }
    }

    /// set() of the file at place `i` of the list.
    pub fn set_at(&mut self, i: usize, c: Option<&str>) {
        self.code[i] = match c {
            None => 1,
            Some(c) => match self.names.iter().position(|n| *n == c) {
                Some(n) => n as u16 + 2,
                None => {
                    self.names.push(c.to_string());
                    self.names.len() as u16 + 1
                }
            },
        };
    }

    fn name(&self, c: u16) -> Option<&str> {
        (c >= 2).then(|| self.names[c as usize - 2].as_str())
    }

    /// None: not read yet; Some(None): read, no codec
    pub fn get(&self, rel: &str) -> Option<Option<&str>> {
        self.at(self.list.position(rel)?)
    }

    fn at(&self, i: usize) -> Option<Option<&str>> {
        match *self.code.get(i)? {
            0 => None,
            c => Some(self.name(c)),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.code.iter().enumerate().filter(|(_, &c)| c != 0).map(|(i, &c)| (self.list[i].rel.as_str(), self.name(c)))
    }

    /// the same codecs on another list of the same files (after trash or restore)
    pub fn remap(&self, list: std::sync::Arc<crate::scanner::FileList>) -> Codecs {
        Codecs::new(list, self.iter().map(|(r, c)| (r.to_string(), c.map(str::to_string))))
    }
}

#[derive(Debug, Clone)]
pub struct Recording {
    pub id: String,
    pub key: String,
    pub vehicle_id: String,
    pub typ: &'static str,
    pub category: &'static str,
    pub folder: String,
    pub event_id: Option<String>,
    pub start_key: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub event_at: Option<String>,
    pub day: String,
    /// the day of its newest clip (a session can run past midnight): what cleanup ages it by
    pub last_day: String,
    /// the scan's file list, which the positions below point into
    list: Arc<FileList>,
    /// every file, sorted by rel
    file_at: Box<[u32]>,
    clip_at: Box<[u32]>,
    event_json_at: Option<u32>,
    pub clip_count: usize,
    pub minutes: usize,
    pub bytes: u64,
    pub cameras: Vec<String>,
    pub thumb_rel: Option<String>,
    pub front_rel: Option<String>,
    pub protected: bool,
    pub mtime_ms: f64,
}

impl Recording {
    /// every file, sorted: (rel, size)
    pub fn files(&self) -> impl ExactSizeIterator<Item = (&str, u64)> + Clone + '_ {
        self.file_at.iter().map(|&i| {
            let f = &self.list[i as usize];
            (f.rel.as_str(), f.size)
        })
    }

    pub fn clip_rels(&self) -> impl ExactSizeIterator<Item = &str> + Clone + '_ {
        self.clip_at.iter().map(|&i| self.list[i as usize].rel.as_str())
    }

    /// When its newest clip reached the share (ms): its birth time, else ctime, else mtime.
    pub fn arrived_ms(&self) -> f64 {
        self.clip_at
            .iter()
            .map(|&i| {
                let f = &self.list[i as usize];
                [f.birthtime_ms, f.ctime_ms, f.mtime_ms].into_iter().find(|t| *t > 0.0).unwrap_or(0.0)
            })
            .fold(0.0, f64::max)
    }

    /// Tesla's dashcam came in October 2018: a recording named for an earlier day was made before
    /// the car had set its clock, so its name is not its date.
    pub fn named_before_tesla(&self) -> bool {
        let day = if self.last_day.is_empty() { &self.day } else { &self.last_day };
        !day.is_empty() && day.as_str() < FIRST_DAY
    }

    /// the first file, sorted by rel, named event.json (any case)
    pub fn event_json(&self) -> Option<&str> {
        self.event_json_at.map(|i| self.list[i as usize].rel.as_str())
    }
}

fn category(typ: &str) -> &'static str {
    match typ {
        "RecentClips" => "Recent",
        "SentryClips" => "Sentry",
        "SavedClips" => "Saved",
        _ => "Other",
    }
}

/// "YYYY-MM-DD HH:MM:SS" of a stamp key.
fn display(key: Option<&str>) -> Option<String> {
    key.map(|k| format!("{} {}", &k[0..10], k[11..].replace('-', ":")))
}

fn hash_id(s: &str) -> String {
    let mut h = sha1_smol::Sha1::new();
    h.update(s.as_bytes());
    h.digest().to_string()[0..16].to_string()
}

fn dirname(rel: &str) -> &str {
    rel.rfind('/').map_or(".", |i| &rel[..i])
}
pub(crate) fn basename(rel: &str) -> &str {
    rel.rfind('/').map_or(rel, |i| &rel[i + 1..])
}

/// A number as JavaScript writes it: integers without ".0".
pub fn num(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9.007_199_254_740_992e15 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

fn finish(out: &mut Vec<Recording>, files: &Arc<FileList>, vehicle: &str, key: String, folder: &str, at: &[u32], start_key: Option<&str>) {
    let entry = |n: u32| &files[n as usize];
    let list: Vec<&FileEntry> = at.iter().map(|&n| entry(n)).collect();
    let clip_at: Vec<u32> = at.iter().copied().filter(|&n| entry(n).kind == Kind::Clip).collect();
    let clips: Vec<&FileEntry> = clip_at.iter().map(|&n| entry(n)).collect();
    let mut stamps: Vec<&str> = clips.iter().filter_map(|f| footage::ts_from(basename(&f.rel))).collect();
    stamps.sort_unstable();
    let mut file_at: Vec<u32> = at.to_vec();
    file_at.sort_by(|&a, &b| entry(a).rel.cmp(&entry(b).rel));
    let event_json_at = file_at.iter().copied().find(|&n| entry(n).rel.len() >= 11 && entry(n).rel.as_bytes()[entry(n).rel.len() - 11..].eq_ignore_ascii_case(b"/event.json"));
    let cameras: BTreeSet<String> = clips.iter().filter_map(|f| f.camera.as_deref().map(String::from)).collect();
    let thumb = list.iter().find(|f| f.rel.to_lowercase().ends_with("/thumb.png"));
    let first = stamps.first().copied().or(start_key);
    let event_id = list[0].event_id.as_deref().map(String::from);
    let typ = list[0].typ.as_str();
    let day = first.map(|s| s[0..10].to_string()).filter(|d| !d.is_empty()).unwrap_or_else(|| list[0].day.to_string());
    let last_day = stamps.last().map(|s| s[0..10].to_string()).filter(|d| *d > day).unwrap_or_else(|| day.clone());
    out.push(Recording {
        id: hash_id(&format!("{vehicle}|{key}")),
        key,
        vehicle_id: vehicle.to_string(),
        typ,
        category: category(typ),
        folder: folder.to_string(),
        start_key: first.map(String::from),
        start: display(first),
        end: display(stamps.last().copied().or(start_key)),
        event_at: if event_id.is_some() { display(start_key) } else { None },
        event_id,
        day,
        last_day,
        clip_count: clips.len(),
        minutes: stamps.iter().collect::<BTreeSet<_>>().len(),
        bytes: list.iter().map(|f| f.size).sum(),
        cameras: cameras.into_iter().collect(),
        thumb_rel: thumb.map(|f| f.rel.to_string()),
        front_rel: clips.iter().find(|f| f.camera.as_deref() == Some("front")).or(clips.first()).map(|f| f.rel.to_string()),
        protected: false,
        mtime_ms: list.iter().map(|f| f.mtime_ms).fold(f64::NEG_INFINITY, f64::max),
        list: files.clone(),
        file_at: file_at.into(),
        clip_at: clip_at.into(),
        event_json_at,
    });
}

/// Group a scan's files into recordings, newest first (inventory.js buildRecordings).
pub fn build_recordings(files: &Arc<FileList>, vehicle: &str) -> Vec<Recording> {
    // (folders and files in the order the scan saw them, as Node: scanner.rs node_order)
    let mut events: Vec<(&str, Vec<u32>)> = Vec::new();
    let mut loose: Vec<(&str, Vec<(u32, &str)>)> = Vec::new();
    let mut ev_at: HashMap<&str, usize> = HashMap::new();
    let mut lo_at: HashMap<&str, usize> = HashMap::new();
    for (n, f) in files.iter().enumerate() {
        let n = n as u32;
        let dir = dirname(&f.rel);
        // (a light scan keeps what an older version made of a renamed event folder's clips: no
        // event; they belong to the folder's event all the same)
        if (f.typ == "SentryClips" || f.typ == "SavedClips") && (f.event_id.is_some() || footage::event_stamp(basename(dir), true).is_some()) {
            let i = *ev_at.entry(dir).or_insert_with(|| {
                events.push((dir, Vec::new()));
                events.len() - 1
            });
            events[i].1.push(n);
        } else if let Some(ts) = footage::ts_from(basename(&f.rel)) {
            let i = *lo_at.entry(dir).or_insert_with(|| {
                loose.push((dir, Vec::new()));
                loose.len() - 1
            });
            loose[i].1.push((n, ts));
        }
    }
    let mut out = Vec::new();
    for (dir, list) in &mut events {
        // (the event's id is read from the first file: one that has it goes first)
        if let Some(i) = list.iter().position(|&n| files[n as usize].event_id.is_some()).filter(|&i| i > 0) {
            list[..=i].rotate_right(1);
        }
        finish(&mut out, files, vehicle, format!("event:{dir}"), dir, list, footage::ts_from(basename(dir)));
    }
    for (dir, entries) in &mut loose {
        entries.sort_by(|a, b| a.1.cmp(b.1));
        let mut session: Vec<(u32, &str)> = Vec::new();
        let mut last: Option<i64> = None;
        let flush = |session: &mut Vec<(u32, &str)>, out: &mut Vec<Recording>| {
            if session.is_empty() {
                return;
            }
            let list: Vec<u32> = session.iter().map(|e| e.0).collect();
            finish(out, files, vehicle, format!("session:{dir}:{}", session[0].1), dir, &list, Some(session[0].1));
            session.clear();
        };
        for e in entries.iter() {
            let t = footage::key_seconds(e.1);
            if last.is_some_and(|l| t - l > SESSION_GAP_S) {
                flush(&mut session, &mut out);
            }
            session.push(*e);
            last = Some(t);
        }
        flush(&mut session, &mut out);
    }
    out.sort_by(|a, b| b.start_key.as_deref().unwrap_or("null").cmp(a.start_key.as_deref().unwrap_or("null")));
    out
}

pub struct Encoded {
    pub clips: usize,
    pub encoded: usize,
    pub unknown: usize,
    pub codecs: Vec<String>,
}

pub fn encoded_of(rec: &Recording, codecs: &Codecs) -> Encoded {
    let mut e = Encoded { clips: rec.clip_at.len(), encoded: 0, unknown: 0, codecs: Vec::new() };
    let mut seen = BTreeSet::new();
    let same = Arc::ptr_eq(&rec.list, &codecs.list);
    for &i in rec.clip_at.iter() {
        let i = i as usize;
        match if same { codecs.at(i) } else { codecs.get(&rec.list[i].rel) } {
            None => e.unknown += 1,
            Some(Some(c)) if c == "h265" || c == "av1" => {
                e.encoded += 1;
                seen.insert(c.to_string());
            }
            _ => {}
        }
    }
    e.codecs = seen.into_iter().collect();
    e
}

/// One clock hour of a day with footage: what the Footage page's "By hour" rows show.
pub struct Hour<'a> {
    pub hour: usize,
    /// its 60 minutes, '1' where there is footage
    pub map: String,
    pub minutes: usize,
    /// every copy of its clips (a minute kept in Recent and in an event counts twice)
    pub bytes: u64,
    pub clips: usize,
    pub cameras: Vec<&'a str>,
    pub encoded: Encoded,
    /// the recordings with clips in it, each with how many of its moments are
    pub recs: Vec<(&'a Recording, usize)>,
    /// the clocks went back: the car recorded this hour twice
    pub repeated: bool,
}

const DAY_S: usize = 86_400;

/// The second of its day a clip's name says, when it is of `day` and a time of day.
fn second_of(stamp: &str, day: &str) -> Option<usize> {
    let n = |a: usize| stamp[a..a + 2].parse::<usize>().ok();
    let (h, m, s) = (n(11)?, n(14)?, n(17)?);
    (stamp[..10] == *day && h < 24 && m < 60 && s < 60).then_some(h * 3600 + m * 60 + s)
}

/// How many seconds later than it starts a clip (its rel) is named (viewer/clip_starts.rs).
pub type LateOf<'a> = &'a dyn Fn(&str) -> Option<u32>;

/// The clips named for a day by the second of their names, with how late each is named: a moment
/// once for all its cameras, and its copies once where they start together.
fn starts_of(recs: &[&Recording], day: &str, late: LateOf) -> BTreeSet<(usize, usize)> {
    let mut seen: HashSet<(&str, usize)> = HashSet::new();
    let mut starts = BTreeSet::new();
    for rec in recs {
        for rel in rec.clip_rels() {
            let Some(at) = footage::ts_from(basename(rel)).and_then(|stamp| second_of(stamp, day)) else { continue };
            if seen.insert((dirname(rel), at)) {
                starts.insert((at, late(rel).unwrap_or(0) as usize));
            }
        }
    }
    starts
}

/// The minutes of a day with footage, from starts_of. A minute of an hour no clip is named in is
/// left out: that hour has no row of its own (day_hours).
fn covered_minutes(starts: &BTreeSet<(usize, usize)>) -> Vec<bool> {
    let mut covered = vec![false; DAY_S];
    let mut named = [false; 24];
    // a clip is about a minute from its name's time, seldom on the minute: one counts where more
    // than half of it is covered, so clips a second over a minute apart leave no gap
    for &(at, late) in starts {
        named[at / 3600] = true;
        covered[at.saturating_sub(late)..(at + 60).saturating_sub(late).min(DAY_S)].fill(true);
    }
    let mut minutes: Vec<bool> = covered.chunks(60).map(|m| m.iter().filter(|c| **c).count() > 30).collect();
    for &(at, late) in starts {
        // (a clip alone, from half past the minute; one on the last seconds of its hour shows there)
        let m = at.saturating_sub(late) / 60;
        if !minutes[m] && ((m % 60 == 59 && at / 3600 == m / 60) || !minutes[m + 1]) {
            minutes[m] = true;
        }
    }
    for (m, covered) in minutes.iter_mut().enumerate() {
        *covered &= named[m / 60];
    }
    minutes
}

/// The minutes with footage of each of `days`: what the hours of that day (day_hours) add up to.
/// `recs`: with the recordings that began earlier and run into a day.
pub fn minutes_of_days<'d>(recs: &[&Recording], days: &HashSet<&'d str>, late: LateOf) -> HashMap<&'d str, usize> {
    let mut of: HashMap<&'d str, Vec<&Recording>> = HashMap::new();
    for &rec in recs {
        if rec.day == rec.last_day {
            if let Some(&day) = days.get(rec.day.as_str()) {
                of.entry(day).or_default().push(rec);
            }
            continue;
        }
        for &day in days.iter().filter(|d| rec.day.as_str() <= **d && **d <= rec.last_day.as_str()) {
            of.entry(day).or_default().push(rec);
        }
    }
    of.into_iter().map(|(day, recs)| (day, covered_minutes(&starts_of(&recs, day, late)).into_iter().filter(|m| *m).count())).collect()
}

/// The minutes with footage of each of `days` as its card has them, of `every` recording asked for,
/// whatever its day. A drive's minutes
/// after midnight are the next day's; where nothing starts on that day it has no card, and they
/// stay with the day the drive is listed under.
pub fn minutes_shown<'d>(every: &[&Recording], days: &HashSet<&'d str>, late: LateOf) -> HashMap<&'d str, usize> {
    let mut minutes = minutes_of_days(every, days, late);
    let own: HashSet<&str> = every.iter().map(|r| r.day.as_str()).collect();
    // each day without a card, and the last day a recording that runs into it is listed under
    let mut tails: HashMap<String, &str> = HashMap::new();
    for r in every.iter().filter(|r| r.last_day > r.day) {
        for f in r.clip_at.iter().map(|&i| &r.list[i as usize]) {
            let Some(day) = footage::ts_from(basename(&f.rel)).map(|s| &s[..10]) else { continue };
            if day > r.day.as_str() && !own.contains(day) && tails.get(day).map_or(true, |had| *had < r.day.as_str()) {
                tails.insert(day.to_string(), r.day.as_str());
            }
        }
    }
    tails.retain(|_, listed| days.contains(*listed));
    if !tails.is_empty() {
        let without: HashSet<&str> = tails.keys().map(String::as_str).collect();
        for (day, n) in minutes_of_days(every, &without, late) {
            if let Some(&listed) = tails.get(day).and_then(|l| days.get(*l)) {
                *minutes.entry(listed).or_insert(0) += n;
            }
        }
    }
    minutes
}

/// A day by the clock: its hours with footage, earliest first, from the clips named for that day
/// alone (of a drive past midnight, that day's part). `later`: the clips from after the clocks went
/// back (viewer/clock_back.rs). A clip is in the hour of its name, as the Viewer lists it; the
/// minutes it covers are those from where it starts (`late`).
pub fn day_hours<'a>(recs: &[&'a Recording], codecs: &Codecs, day: &str, later: &HashSet<String>, late: LateOf) -> Vec<Hour<'a>> {
    #[derive(Default)]
    struct Row<'a> {
        bytes: u64,
        clips: usize,
        encoded: usize,
        unknown: usize,
        codecs: BTreeSet<String>,
        cameras: BTreeSet<&'a str>,
        recs: Vec<(&'a Recording, usize)>,
        // a clip from before the clocks went back, one from after
        passes: (bool, bool),
    }
    let mut rows: Vec<Option<Row<'a>>> = (0..24).map(|_| None).collect();
    for &rec in recs {
        let same = Arc::ptr_eq(&rec.list, &codecs.list);
        let mut moments: Vec<BTreeSet<&str>> = vec![BTreeSet::new(); 24];
        for &i in rec.clip_at.iter() {
            let f = &rec.list[i as usize];
            let Some(stamp) = footage::ts_from(basename(&f.rel)) else { continue };
            let Some(at) = second_of(stamp, day) else { continue };
            moments[at / 3600].insert(stamp);
            let row = rows[at / 3600].get_or_insert_with(Row::default);
            row.bytes += f.size;
            row.clips += 1;
            if let Some(c) = f.camera.as_deref() {
                row.cameras.insert(c);
            }
            match if same { codecs.at(i as usize) } else { codecs.get(&f.rel) } {
                None => row.unknown += 1,
                Some(Some(c)) if c == "h265" || c == "av1" => {
                    row.encoded += 1;
                    row.codecs.insert(c.to_string());
                }
                _ => {}
            }
            if later.contains(f.rel.as_str()) { row.passes.1 = true } else { row.passes.0 = true }
        }
        for (row, m) in rows.iter_mut().zip(&moments) {
            if let Some(row) = row.as_mut().filter(|_| !m.is_empty()) {
                row.recs.push((rec, m.len()));
            }
        }
    }
    let minutes = covered_minutes(&starts_of(recs, day, late));
    rows.into_iter()
        .enumerate()
        .filter_map(|(hour, row)| {
            let row = row?;
            let of = &minutes[hour * 60..hour * 60 + 60];
            Some(Hour {
                hour,
                map: of.iter().map(|m| if *m { '1' } else { '0' }).collect(),
                minutes: of.iter().filter(|m| **m).count(),
                bytes: row.bytes,
                clips: row.clips,
                cameras: row.cameras.into_iter().collect(),
                encoded: Encoded { clips: row.clips, encoded: row.encoded, unknown: row.unknown, codecs: row.codecs.into_iter().collect() },
                recs: row.recs,
                repeated: row.passes == (true, true),
            })
        })
        .collect()
}

impl Encoded {
    pub fn json(&self) -> Value {
        json!({ "clips": self.clips, "encoded": self.encoded, "unknown": self.unknown, "codecs": self.codecs })
    }
}

/// A recording as the API shows it (index.js publicRecording): no file lists.
pub fn public(rec: &Recording, codecs: &Codecs) -> Map<String, Value> {
    let v = json!({
        "id": rec.id, "key": rec.key, "vehicleId": rec.vehicle_id, "type": rec.typ, "category": rec.category,
        "folder": rec.folder, "eventId": rec.event_id, "startKey": rec.start_key, "start": rec.start, "end": rec.end,
        "eventAt": rec.event_at, "day": rec.day, "fileCount": rec.files().len(), "clipCount": rec.clip_count,
        "minutes": rec.minutes, "bytes": rec.bytes, "cameras": rec.cameras, "thumbRel": rec.thumb_rel,
        "frontRel": rec.front_rel, "protected": rec.protected, "mtimeMs": num(rec.mtime_ms),
        "encoded": encoded_of(rec, codecs).json()
    });
    let mut out = match v {
        Value::Object(m) => m,
        _ => unreachable!(),
    };
    // (its name is no date: when it came, for "Delete through this date")
    if rec.named_before_tesla() {
        out.insert("arrivedMs".into(), num(rec.arrived_ms().trunc()));
    }
    out
}

/// One card per day, newest first (inventory.js summarizeDays). `minutes`: each day's with footage
/// (minutes_of_days), not the sum of its recordings', which share minutes (an event's clips are in
/// Recent too) and run past midnight.
pub fn summarize_days(recs: &[&Recording], codecs: &Codecs, minutes: &HashMap<&str, usize>) -> Vec<Map<String, Value>> {
    struct Day<'a> {
        day: String,
        recordings: usize,
        by: Map<String, Value>,
        bytes: u64,
        minutes: usize,
        clips: usize,
        encoded: usize,
        encoded_recordings: usize,
        unknown: usize,
        codecs: BTreeSet<String>,
        cameras: usize,
        protected: usize,
        list: Vec<&'a Recording>,
    }
    let mut days: Vec<Day> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for rec in recs {
        let i = *at.entry(rec.day.as_str()).or_insert_with(|| {
            days.push(Day { day: rec.day.clone(), recordings: 0, by: Map::new(), bytes: 0, minutes: minutes.get(rec.day.as_str()).copied().unwrap_or(0), clips: 0, encoded: 0, encoded_recordings: 0, unknown: 0, codecs: BTreeSet::new(), cameras: 0, protected: 0, list: Vec::new() });
            days.len() - 1
        });
        let d = &mut days[i];
        let enc = encoded_of(rec, codecs);
        d.recordings += 1;
        let n = d.by.get(rec.category).and_then(Value::as_u64).unwrap_or(0);
        d.by.insert(rec.category.into(), json!(n + 1));
        d.bytes += rec.bytes;
        d.clips += enc.clips;
        d.encoded += enc.encoded;
        if enc.clips > 0 && enc.encoded == enc.clips {
            d.encoded_recordings += 1;
        }
        d.unknown += enc.unknown;
        d.codecs.extend(enc.codecs);
        d.cameras = d.cameras.max(rec.cameras.len());
        if rec.protected {
            d.protected += 1;
        }
        d.list.push(rec);
    }
    days.sort_by(|a, b| b.day.cmp(&a.day));
    days.into_iter()
        .map(|d| {
            let mut by_time = d.list.clone();
            by_time.sort_by(|a, b| a.start_key.as_deref().unwrap_or("null").cmp(b.start_key.as_deref().unwrap_or("null")));
            let thumb = by_time.iter().find(|r| r.category == "Sentry" || r.category == "Saved").or(by_time.first());
            let v = json!({
                "day": d.day, "recordings": d.recordings, "byCategory": d.by, "bytes": d.bytes, "minutes": d.minutes,
                "clips": d.clips, "encoded": d.encoded, "encodedRecordings": d.encoded_recordings, "unknown": d.unknown,
                "cameras": d.cameras, "protected": d.protected, "codecs": d.codecs.into_iter().collect::<Vec<_>>(),
                "thumbId": thumb.map(|r| r.id.clone())
            });
            match v {
                Value::Object(m) => m,
                _ => unreachable!(),
            }
        })
        .collect()
}

/// The days with any footage, oldest first (one that runs past midnight counts for both its days;
/// a day from before the car set its clock is none).
pub fn footage_days(recs: &[Recording]) -> Vec<String> {
    recs.iter().flat_map(|r| [r.day.clone(), r.last_day.clone()]).filter(|d| d.as_str() >= FIRST_DAY).collect::<BTreeSet<_>>().into_iter().collect()
}

/// inventory.js totals
pub fn totals(recs: &[Recording], files: usize, scanned_at: f64) -> Value {
    let mut by = Map::new();
    for r in recs {
        let e = by.entry(r.category).or_insert_with(|| json!({ "recordings": 0, "bytes": 0 }));
        e["recordings"] = json!(e["recordings"].as_u64().unwrap() + 1);
        e["bytes"] = json!(e["bytes"].as_u64().unwrap() + r.bytes);
    }
    let days = footage_days(recs);
    json!({
        "recordings": recs.len(), "days": days.len(), "firstDay": days.first(), "lastDay": days.last(),
        "files": files, "bytes": recs.iter().map(|r| r.bytes).sum::<u64>(),
        "minutes": recs.iter().map(|r| r.minutes).sum::<usize>(), "byCategory": by, "scannedAt": num(scanned_at)
    })
}

/// String(value).slice(0, 200), as JavaScript would write the value.
fn js_string(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.as_f64().map(|x| if x.fract() == 0.0 && x.abs() < 1e21 { format!("{}", x as i128) } else { format!("{x}") }).unwrap_or_default(),
        Value::Bool(b) => b.to_string(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
        Value::Null => "null".into(),
    };
    // (200 UTF-16 units)
    let mut units = 0;
    s.chars().take_while(|c| {
        units += c.len_utf16();
        units <= 200
    }).collect()
}

/// The fields the UI shows from a parsed event.json (inventory.js eventInfo).
pub fn event_pick(data: &Value) -> Option<Map<String, Value>> {
    if data.is_null() {
        return None;
    }
    let mut pick = Map::new();
    if let Value::Object(o) = data {
        for k in ["timestamp", "city", "street", "est_lat", "est_lon", "reason", "camera"] {
            if let Some(v) = o.get(k).filter(|v| !v.is_null()) {
                pick.insert(k.into(), json!(js_string(v)));
            }
        }
    }
    Some(pick)
}

/// A recording is protected when any of its files is (inventory.js buildRecordings protectedRels).
fn protected_by(r: &Recording, own: &HashSet<String>, beside: Option<&HashSet<String>>) -> bool {
    (!own.is_empty() || beside.is_some()) && r.files().any(|(rel, _)| own.contains(rel) || beside.is_some_and(|b| b.contains(&rel.to_lowercase())))
}

pub fn mark_protected(recs: &mut [Recording], protected: &std::collections::HashSet<String>) {
    for r in recs {
        r.protected = protected_by(r, protected, None);
    }
}

/// The event folder of a Saved or Sentry clip (one recording, protected as a whole).
/// The group folder may sit anywhere in the path (`TeslaCam/SavedClips/...`), as Footage reads it.
pub(crate) fn event_folder(rel: &str) -> Option<&str> {
    let parts: Vec<&str> = rel.split('/').collect();
    let mut start = 0;
    for (i, part) in parts.iter().enumerate() {
        let group = part.eq_ignore_ascii_case("SavedClips") || part.eq_ignore_ascii_case("SentryClips");
        // the group, then the event folder, then at least the clip's own name
        if group && i + 2 < parts.len() {
            return Some(&rel[..start + part.len() + 1 + parts[i + 1].len()]);
        }
        start += part.len() + 1;
    }
    None
}

/// Indexed by the inventory's existing file positions. Rebuild once per scan,
/// protection change or share mapping change, with no calls to the share.
pub(super) struct ProtectedRecordings {
    generation: u64,
    revision: u64,
    shares: Vec<(String, String, String)>,
    files: Vec<bool>,
    folders: HashSet<String>,
}

pub(crate) fn recording_protected(app: &crate::app::App, v: &crate::app::Vehicle, rel: &str) -> super::mdb::DbResult<bool> {
    let db = app.core.db();
    if db.is_protected(&v.id, rel)? {
        return Ok(true);
    }
    let scan = app.state_of(&v.id).filter(|s| s.scanned && !s.unseen && s.error_count == 0 && s.root == v.source_key());
    let generation = scan.as_ref().map_or(0, |s| s.generation);
    let revision = db.protection_revision();
    let shares = if v.is_smb() { app.vehicles.sharing_paths(&v.id)? } else { Vec::new() };
    let cache = &app.footage.protected_recordings;
    let cached = cache.lock().unwrap().get(&v.id).cloned();
    let index = match cached.filter(|i| i.generation == generation && i.revision == revision && i.shares == shares) {
        Some(i) => i,
        None => {
            let own = db.protected_set(&v.id)?;
            let beside = app.vehicles.shared_protection(&shares)?;
            let mut folders = HashSet::new();
            for path in own.iter().chain(&beside) {
                folders.insert(dirname(path).to_lowercase());
                if let Some(event) = event_folder(path) {
                    folders.insert(event.to_lowercase());
                }
            }
            let mut files = Vec::new();
            if let Some(s) = &scan {
                files.resize(s.file_list.len(), false);
                let shared = (!beside.is_empty()).then_some(&beside);
                for r in s.recordings.iter().filter(|r| r.protected || protected_by(r, &own, shared)) {
                    for &n in r.file_at.iter() {
                        files[n as usize] = true;
                    }
                }
            }
            let index = Arc::new(ProtectedRecordings { generation, revision, shares, files, folders });
            cache.lock().unwrap().insert(v.id.clone(), index.clone());
            index
        }
    };
    if !index.folders.is_empty() && event_folder(rel).is_some_and(|dir| index.folders.contains(&dir.to_lowercase())) {
        return Ok(true);
    }
    // Until Footage has grouped a new camera/minute, it might join any
    // protected drive in this folder. Other folders can still convert.
    Ok(match scan.and_then(|s| s.file_list.position(rel)) {
        Some(n) => index.files.get(n).copied().unwrap_or(true),
        None => index.folders.contains(&dirname(rel).to_lowercase()),
    })
}

/// The protected paths that no longer name a file, each with the files that are it now:
/// - the same path but for the case of its letters;
/// - the same name in an event folder of the same stamp beside the old one (renamed with words
///   after its stamp, or back), once nothing is left in the old folder;
/// - the same path with folders added or taken off the front (the vehicle's folder was set a level
///   up or down, here or in what is mounted there). Only when nothing is left in the first folder
///   of the old path: a clip that merely went has others around it.
pub fn moved_protection(protected: &HashSet<String>, files: &FileList) -> Vec<(String, Vec<String>)> {
    fn top(rel: &str) -> &str {
        rel.split_once('/').map_or("", |(t, _)| t)
    }
    /// The folder an event folder is in, and its stamp.
    fn event(dir: &str) -> Option<(&str, &str)> {
        let (above, name) = dir.rsplit_once('/').unwrap_or(("", dir));
        footage::event_stamp(name, true).map(|stamp| (above, stamp))
    }
    let gone: Vec<&String> = protected.iter().filter(|r| !files.contains_key(r)).collect();
    if gone.is_empty() || files.is_empty() {
        return Vec::new();
    }
    let names: HashSet<&str> = gone.iter().map(|r| basename(r)).collect();
    let dirs: HashSet<&str> = gone.iter().map(|r| dirname(r)).collect();
    let mut by: HashMap<&str, Vec<&str>> = HashMap::new();
    // (the first folders there are, and the old folders that still have files)
    let (mut tops, mut left): (HashSet<&str>, HashSet<&str>) = Default::default();
    for f in files.iter() {
        let rel = f.rel.as_str();
        tops.insert(top(rel));
        if dirs.contains(dirname(rel)) {
            left.insert(dirname(rel));
        }
        if names.contains(basename(rel)) {
            by.entry(basename(rel)).or_default().push(rel);
        }
    }
    gone.into_iter()
        .filter_map(|old| {
            let renamed = event(dirname(old)).filter(|_| !left.contains(dirname(old)));
            let level = !tops.contains(top(old));
            let (after, before) = (format!("/{old}"), |n: &str| old.strip_suffix(n).is_some_and(|front| front.ends_with('/')));
            let lower = old.to_lowercase();
            let is_it = |n: &str| n.to_lowercase() == lower || (renamed.is_some() && event(dirname(n)) == renamed) || (level && (n.ends_with(&after) || before(n)));
            let now: Vec<String> = by.get(basename(old))?.iter().filter(|n| is_it(n)).map(|n| n.to_string()).collect();
            (!now.is_empty()).then(|| (old.clone(), now))
        })
        .collect()
}

/// inventory.js arrivedClips: the clips that reached the share since `since_ms` (their birth
/// time, else ctime): (sentry, dashcam).
pub fn arrived_clips(files: &[FileEntry], since_ms: f64) -> (usize, usize) {
    let (mut sentry, mut dashcam) = (0, 0);
    for f in files.iter().filter(|f| f.kind == Kind::Clip) {
        let at = if f.birthtime_ms > 0.0 { f.birthtime_ms } else { f.ctime_ms };
        if !(at >= since_ms) {
            continue;
        }
        if f.typ == "SentryClips" { sentry += 1 } else { dashcam += 1 }
    }
    (sentry, dashcam)
}

#[cfg(test)]
mod codec_tests {
    use super::*;
    use crate::scanner::FileList;
    use std::sync::Arc;

    fn list(rels: &[&str]) -> Arc<FileList> {
        Arc::new(rels.iter().map(|r| FileEntry { identity: None, rel: (*r).into(), size: 1, mtime_ms: 1.0, ctime_ms: 1.0, birthtime_ms: 0.0, kind: Kind::Clip, typ: footage::Typ::RecentClips, day: "2026-11-16".into(), camera: None, event_id: None }).collect::<Vec<_>>().into())
    }

    #[test]
    fn protection_follows_a_folder_set_a_level_up_or_down() {
        let kept = |rels: &[&str]| rels.iter().map(|r| r.to_string()).collect::<HashSet<String>>();
        let (deep, flat) = ("TeslaCam/SavedClips/e/a.mp4", "SavedClips/e/a.mp4");
        assert_eq!(moved_protection(&kept(&[deep]), &list(&[flat, "RecentClips/b.mp4"])), [(deep.to_string(), vec![flat.to_string()])]);
        assert_eq!(moved_protection(&kept(&[flat]), &list(&[deep, "TeslaCam/RecentClips/b.mp4"])), [(flat.to_string(), vec![deep.to_string()])]);
        assert!(moved_protection(&kept(&[deep]), &list(&[deep])).is_empty(), "where it was");
        assert!(moved_protection(&kept(&[deep]), &list(&["backup/TeslaCam/SavedClips/e/a.mp4", "TeslaCam/RecentClips/b.mp4"])).is_empty(), "gone, its folder not");
        assert!(moved_protection(&kept(&[deep]), &list(&["SavedClips/other/a.mp4"])).is_empty(), "another clip of that name");
        assert!(moved_protection(&kept(&[deep]), &list(&[])).is_empty());
        // only the case of a folder's letters changed
        assert_eq!(moved_protection(&kept(&[deep]), &list(&["teslacam/SavedClips/e/a.mp4", "TeslaCam/b.mp4"])), [(deep.to_string(), vec!["teslacam/SavedClips/e/a.mp4".to_string()])]);
        let (umlaut, lower) = ("\u{dc}ber/SavedClips/e/a.mp4", "\u{fc}ber/savedclips/e/a.mp4");
        assert_eq!(moved_protection(&kept(&[lower]), &list(&[umlaut])), [(lower.to_string(), vec![umlaut.to_string()])]);
    }

    #[test]
    fn protection_follows_an_event_folder_renamed_after_its_stamp() {
        let kept = |rels: &[&str]| rels.iter().map(|r| r.to_string()).collect::<HashSet<String>>();
        let (plain, named) = ("SavedClips/2026-11-03_10-12-40/a-front.mp4", "SavedClips/2026-11-03_10-12-40 parking lot hit/a-front.mp4");
        let other = "SavedClips/2026-11-05_10-12-40/a-front.mp4";
        for (old, new) in [(plain, named), (named, plain)] {
            assert_eq!(moved_protection(&kept(&[old]), &list(&[new, other])), [(old.to_string(), vec![new.to_string()])]);
        }
        assert!(moved_protection(&kept(&[plain]), &list(&[named, other, "SavedClips/2026-11-03_10-12-40/b-front.mp4"])).is_empty(), "its folder still has files");
        assert!(moved_protection(&kept(&[plain]), &list(&[other, "SentryClips/2026-11-03_10-12-40 x/a-front.mp4"])).is_empty(), "another event, another folder");
        // (copied under two names: either may be the one to keep)
        let second = "SavedClips/2026-11-03_10-12-40 copy/a-front.mp4";
        assert_eq!(moved_protection(&kept(&[plain]), &list(&[named, second, other]))[0].1.len(), 2);
    }

    #[test]
    fn codecs_keep_not_read_read_and_named_apart() {
        let l = list(&["a.mp4", "b.mp4", "c.mp4", "d.mp4"]);
        let c = Codecs::new(l.clone(), [("a.mp4".to_string(), Some("h265".to_string())), ("b.mp4".into(), None), ("c.mp4".into(), Some("h264".into())), ("gone.mp4".into(), Some("av1".into())), ("d.mp4".into(), Some("h265".into()))]);
        assert_eq!(c.get("a.mp4"), Some(Some("h265")));
        assert_eq!(c.get("b.mp4"), Some(None));
        assert_eq!(c.get("c.mp4"), Some(Some("h264")));
        assert_eq!(c.get("d.mp4"), Some(Some("h265")));
        assert_eq!(c.get("e.mp4"), None);
        assert_eq!(c.get("gone.mp4"), None, "not in the list");
        assert_eq!(c.iter().collect::<Vec<_>>(), [("a.mp4", Some("h265")), ("b.mp4", None), ("c.mp4", Some("h264")), ("d.mp4", Some("h265"))]);
        let moved = c.remap(list(&["d.mp4", "x.mp4", "a.mp4"]));
        assert_eq!((moved.get("a.mp4"), moved.get("d.mp4"), moved.get("x.mp4"), moved.get("b.mp4")), (Some(Some("h265")), Some(Some("h265")), None, None));
        assert_eq!(Codecs::default().get("a.mp4"), None);
    }

    fn clips(rels: &[&str]) -> Arc<FileList> {
        let files: Vec<FileEntry> = rels
            .iter()
            .map(|rel| {
                let c = crate::footage::classify(rel).unwrap();
                FileEntry { identity: None, rel: (*rel).into(), size: 10, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: c.day.unwrap_or_default(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        Arc::new(files.into())
    }

    #[test]
    fn a_day_by_the_hour_counts_a_minute_once_and_its_copies_bytes() {
        let recent = |t: &str, cam: &str| format!("TeslaCam/RecentClips/2026-11-10_{t}-{cam}.mp4");
        let saved = |t: &str| format!("TeslaCam/SavedClips/2026-11-10_08-02-30/2026-11-10_{t}-front.mp4");
        let rels = [recent("08-00-40", "front"), recent("08-00-40", "back"), recent("08-01-41", "front"), recent("08-02-42", "front"), saved("08-01-41"), saved("08-02-42"), recent("15-59-50", "front"), "TeslaCam/RecentClips/2026-11-11_00-00-50-front.mp4".into()];
        let list = clips(&rels.iter().map(String::as_str).collect::<Vec<_>>());
        let codecs = Codecs::new(list.clone(), [(rels[0].clone(), Some("h265".to_string())), (rels[1].clone(), Some("h264".into()))]);
        let recs = build_recordings(&list, "v1");
        let refs: Vec<&Recording> = recs.iter().collect();
        let hours = day_hours(&refs, &codecs, "2026-11-10", &HashSet::new(), &|_| None);
        assert_eq!(hours.iter().map(|h| h.hour).collect::<Vec<_>>(), [8, 15]);
        let h = &hours[0];
        // (08:00:40 to 08:03:42 without a gap: the minutes more than half covered)
        assert_eq!((h.map.as_str(), h.minutes), (format!("0111{}", "0".repeat(56)).as_str(), 3));
        assert_eq!((h.bytes, h.clips, h.cameras.clone()), (60, 6, vec!["back", "front"]));
        assert_eq!((h.encoded.encoded, h.encoded.unknown, h.encoded.codecs.clone()), (1, 4, vec!["h265".to_string()]));
        let mut of: Vec<(&str, usize)> = h.recs.iter().map(|(r, n)| (r.category, *n)).collect();
        of.sort();
        assert_eq!(of, [("Recent", 3), ("Saved", 2)]);
        // a clip on the hour's last seconds is in that hour, and shows there
        assert_eq!((hours[1].minutes, &hours[1].map[59..]), (1, "1"));
        assert!(!hours[0].repeated);
    }

    #[test]
    fn a_drive_past_midnight_gives_each_day_its_own_minutes() {
        let list = clips(&["TeslaCam/RecentClips/2026-11-10_23-58-00-front.mp4", "TeslaCam/RecentClips/2026-11-10_23-59-00-front.mp4", "TeslaCam/RecentClips/2026-11-11_00-00-00-front.mp4", "TeslaCam/RecentClips/2026-11-11_00-01-00-front.mp4", "TeslaCam/RecentClips/2026-11-11_00-02-00-front.mp4"]);
        let recs = build_recordings(&list, "v1");
        assert_eq!(recs.len(), 1);
        let of = |day: &str| day_hours(&recs.iter().collect::<Vec<_>>(), &Codecs::default(), day, &HashSet::new(), &|_| None).into_iter().map(|h| (h.hour, h.minutes, h.bytes)).collect::<Vec<_>>();
        assert_eq!(of("2026-11-10"), [(23, 2, 20)]);
        assert_eq!(of("2026-11-11"), [(0, 3, 30)]);
        assert!(of("2026-11-12").is_empty());
    }

    /// The day cards of some clips: (day, minutes), each checked to be the sum of its hour rows.
    fn cards(rels: &[&str], late: LateOf) -> Vec<(String, usize)> {
        let recs = build_recordings(&clips(rels), "v1");
        let refs: Vec<&Recording> = recs.iter().collect();
        let days: HashSet<&str> = recs.iter().map(|r| r.day.as_str()).collect();
        let cards = summarize_days(&refs, &Codecs::default(), &minutes_of_days(&refs, &days, late));
        cards
            .iter()
            .map(|c| {
                let (day, minutes) = (c["day"].as_str().unwrap().to_string(), c["minutes"].as_u64().unwrap() as usize);
                let rows: usize = day_hours(&refs, &Codecs::default(), &day, &HashSet::new(), late).iter().map(|h| h.minutes).sum();
                assert_eq!(minutes, rows, "{day}");
                (day, minutes)
            })
            .collect()
    }

    #[test]
    fn a_day_card_counts_each_minute_once_and_on_its_own_day() {
        let card = |day: &str, n: usize| (day.to_string(), n);
        // three minutes of Recent, two of them in one event and one in another
        let recent = |t: &str| format!("TeslaCam/RecentClips/2026-11-10_{t}-front.mp4");
        let saved = |e: &str, t: &str| format!("TeslaCam/SavedClips/2026-11-10_{e}/2026-11-10_{t}-front.mp4");
        let copies = [recent("08-00-00"), recent("08-01-00"), recent("08-02-00"), saved("08-02-30", "08-01-00"), saved("08-02-30", "08-02-00"), saved("08-02-50", "08-02-00")];
        let copies: Vec<&str> = copies.iter().map(String::as_str).collect();
        assert_eq!(cards(&copies, &|_| None), [card("2026-11-10", 3)]);
        // clips cut short share a minute
        assert_eq!(cards(&["TeslaCam/RecentClips/2026-11-10_08-00-00-front.mp4", "TeslaCam/RecentClips/2026-11-10_08-00-20-front.mp4", "TeslaCam/RecentClips/2026-11-10_08-00-28-front.mp4"], &|_| None), [card("2026-11-10", 1)]);
        // a drive past midnight, and one of the next morning: each day has its own part
        let night = ["TeslaCam/RecentClips/2026-11-10_23-58-00-front.mp4", "TeslaCam/RecentClips/2026-11-10_23-59-00-front.mp4", "TeslaCam/RecentClips/2026-11-11_00-00-00-front.mp4", "TeslaCam/RecentClips/2026-11-11_07-00-00-front.mp4"];
        assert_eq!(cards(&night, &|_| None), [card("2026-11-11", 2), card("2026-11-10", 2)]);
        // half a minute into an hour no clip is named in
        assert_eq!(cards(&["TeslaCam/RecentClips/2026-11-10_08-58-50-front.mp4", "TeslaCam/RecentClips/2026-11-10_08-59-50-front.mp4"], &|_| None), [card("2026-11-10", 1)]);
    }

    #[test]
    fn a_clip_named_late_covers_the_minutes_from_its_start() {
        let rels = ["12-59-21", "13-00-51", "13-01-26"].map(|t| format!("TeslaCam/RecentClips/2026-11-10_{t}-front.mp4"));
        let rels: Vec<&str> = rels.iter().map(String::as_str).collect();
        let recs = build_recordings(&clips(&rels), "v1");
        let refs: Vec<&Recording> = recs.iter().collect();
        let of = |late: LateOf| day_hours(&refs, &Codecs::default(), "2026-11-10", &HashSet::new(), late).into_iter().map(|h| (h.hour, h.clips, h.map[..4].to_string(), h.map[56..].to_string())).collect::<Vec<_>>();
        let row = |hour: usize, clips: usize, first: &str, last: &str| (hour, clips, first.to_string(), last.to_string());
        assert_eq!(of(&|_| None), [row(12, 1, "0000", "0001"), row(13, 2, "0100", "0000")], "a hole that is none");
        let late = |rel: &str| rel.contains("_13-00-51").then_some(25);
        assert_eq!(of(&late), [row(12, 1, "0000", "0001"), row(13, 2, "1100", "0000")]);
        assert_eq!(cards(&rels, &late), [("2026-11-10".to_string(), 3)]);
        // named after the hour it starts in: it stays in the hour of its name
        let hour = ["TeslaCam/RecentClips/2026-11-10_13-58-00-front.mp4", "TeslaCam/RecentClips/2026-11-10_14-00-10-front.mp4", "TeslaCam/RecentClips/2026-11-10_14-00-40-front.mp4"];
        assert_eq!(cards(&hour, &|rel| rel.contains("_14-00-10").then_some(30)), [("2026-11-10".to_string(), 3)]);
        // named after midnight, begun before it: the day of its name has the part after it
        assert_eq!(cards(&["TeslaCam/RecentClips/2026-11-11_00-00-20-front.mp4", "TeslaCam/RecentClips/2026-11-11_00-00-40-front.mp4"], &|rel| rel.contains("_00-00-20").then_some(40)), [("2026-11-11".to_string(), 2)]);
    }

    #[test]
    fn the_hour_the_clocks_go_back_over_is_one_row() {
        let list = clips(&["TeslaCam/RecentClips/2026-11-01_01-10-00-front.mp4", "TeslaCam/RecentClips/2026-11-01_01-10-30-front.mp4", "TeslaCam/RecentClips/2026-11-01_02-00-00-front.mp4"]);
        let recs = build_recordings(&list, "v1");
        let later: HashSet<String> = ["01-10-30", "02-00-00"].iter().map(|t| format!("TeslaCam/RecentClips/2026-11-01_{t}-front.mp4")).collect();
        let hours = day_hours(&recs.iter().collect::<Vec<_>>(), &Codecs::default(), "2026-11-01", &later, &|_| None);
        assert_eq!(hours.iter().map(|h| (h.hour, h.repeated, h.clips)).collect::<Vec<_>>(), [(1, true, 2), (2, false, 1)]);
    }

    #[test]
    fn a_renamed_event_folder_is_one_event_with_all_its_files() {
        let dir = "TeslaCam/SavedClips/2026-11-03_10-12-40 parking lot hit";
        // (a gap of minutes between its clips)
        let rels = [format!("{dir}/2026-11-03_10-02-40-front.mp4"), format!("{dir}/2026-11-03_10-11-40-front.mp4"), format!("{dir}/event.json"), format!("{dir}/thumb.png")];
        // (kept: the clips as an older version's scan had them, with no event)
        for kept in [false, true] {
            let files: Vec<FileEntry> = rels
                .iter()
                .map(|rel| {
                    let c = crate::footage::classify(rel).unwrap();
                    let event_id = if kept && c.kind == Kind::Clip { None } else { c.event_id };
                    FileEntry { identity: None, rel: rel.into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2026-11-03".into(), camera: c.camera, event_id }
                })
                .collect();
            let recs = build_recordings(&Arc::new(FileList::from(files)), "v1");
            assert_eq!(recs.len(), 1, "kept {kept}");
            let r = &recs[0];
            assert_eq!((r.category, r.event_id.as_deref(), r.event_at.as_deref()), ("Saved", Some("2026-11-03_10-12-40"), Some("2026-11-03 10:12:40")));
            assert_eq!((r.files().len(), r.clip_count, r.folder.as_str()), (4, 2, dir));
            assert_eq!(r.front_rel.as_deref(), Some(rels[0].as_str()));
            assert!(r.event_json().is_some() && r.thumb_rel.is_some());
        }
        // a normal event folder's id is what it always was
        let normal = "TeslaCam/SavedClips/2026-11-03_10-12-40";
        let rel = format!("{normal}/2026-11-03_10-11-40-front.mp4");
        let c = crate::footage::classify(&rel).unwrap();
        let f = FileEntry { identity: None, rel: (&rel).into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2026-11-03".into(), camera: c.camera, event_id: c.event_id };
        assert_eq!(build_recordings(&Arc::new(FileList::from(vec![f])), "v1")[0].id, hash_id(&format!("v1|event:{normal}")));
    }

    #[test]
    fn a_recording_finds_its_event_json_and_codecs_by_position_as_by_rel() {
        let dir = "TeslaCam/SavedClips/2026-11-10_06-00-00";
        let rels = [format!("{dir}/2026-11-10_05-59-00-front.mp4"), format!("{dir}/2026-11-10_05-59-00-back.mp4"), format!("{dir}/event.json"), format!("{dir}/EVENT.JSON"), "TeslaCam/RecentClips/2026-11-10_07-00-00-front.mp4".into()];
        let files: Vec<FileEntry> = rels
            .iter()
            .map(|rel| {
                let c = crate::footage::classify(rel).unwrap();
                FileEntry { identity: None, rel: rel.into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2026-11-10".into(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        let l = Arc::new(FileList::from(files.clone()));
        let recs = build_recordings(&l, "v1");
        let saved = recs.iter().find(|r| r.typ == "SavedClips").unwrap();
        let recent = recs.iter().find(|r| r.typ == "RecentClips").unwrap();
        for r in [saved, recent] {
            assert_eq!(r.event_json(), r.files().map(|(f, _)| f).find(|f| f.to_lowercase().ends_with("/event.json")));
        }
        assert_eq!(saved.event_json(), Some(rels[3].as_str()));
        assert_eq!(recent.event_json(), None);
        let known = || [(rels[0].clone(), Some("h265".to_string())), (rels[1].clone(), None)];
        for c in [Codecs::new(l.clone(), known()), Codecs::new(Arc::new(FileList::from(files.clone())), known()), Codecs::default()] {
            let e = encoded_of(saved, &c);
            let by_rel = saved.clip_rels().map(|r| c.get(r)).collect::<Vec<_>>();
            assert_eq!((e.clips, e.encoded, e.unknown), (2, by_rel.iter().filter(|x| matches!(x, Some(Some("h265")))).count(), by_rel.iter().filter(|x| x.is_none()).count()));
        }
        assert_eq!(encoded_of(saved, &Codecs::new(l.clone(), known())).codecs, ["h265"]);
    }
}
