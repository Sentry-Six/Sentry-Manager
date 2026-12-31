//! The speed index (a port of server/speedIndex.js): every front-camera
//! clip's speed, one value a second, kept under DATA_PATH/speeds in the Node
//! server's own files, so either server reads what the other wrote:
//!   speeds/<vehicleId>/<YYYY-MM-DD>.json  { rel: [size, mtimeMs, speeds | null, summary | null] }
//!
//! It fills in the background, newest days first; while a conversion runs only
//! each car's newest BUSY_DAYS, one clip at a time. How many clips it reads at
//! once is the pace's (pace.rs), each from another day while it can. A clip
//! is read in short reads or a few long ones (speed_reader.rs), whichever has
//! been faster here; the full telemetry read is the fallback. A clip is read
//! again only when its size or time changes; one converted in place, its
//! telemetry verified, keeps what was read (clip_replaced). The summary is
//! what Find moments and the place search read (speeds.rs summarize).

use super::ctx::{Ctx, Files};
use super::js::{self, locale_cmp, num, r2, r5};
use super::pace::Pace;
use super::speed_entry::{self as entry, Entries, Entry};
use super::speed_reader::{self, Mode};
use crate::footage::{is_day_shape, Kind};
use crate::sei::Sample;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

pub(super) const BRAKE: f64 = 3.9;
pub(super) const SWERVE: f64 = 4.0;
const SUMMARY_VERSION: f64 = 2.0;
const DAYS_KEPT: usize = 400;
/// The newest days with footage of each car that are indexed while a conversion runs.
const BUSY_DAYS: usize = 7;
const GEO_MAX: usize = 3_000_000;

type Day = Arc<Mutex<Entries>>;

/// A summary of an older version needs the clip read again only if its speeds have a slowing second.
pub(super) fn can_brake(sp: &Value) -> bool {
    let Some(a) = sp.as_array() else { return false };
    (0..a.len()).any(|i| match (a[i].as_f64(), a.get(i + 1).and_then(Value::as_f64)) {
        (Some(x), Some(y)) => (x - y).abs() >= 0.29,
        _ => false,
    })
}

/// Metres between two points (haversine).
pub fn metres(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let rad = std::f64::consts::PI / 180.0;
    let a = (((lat2 - lat1) * rad) / 2.0).sin().powi(2) + (lat1 * rad).cos() * (lat2 * rad).cos() * (((lon2 - lon1) * rad) / 2.0).sin().powi(2);
    2.0 * 6371000.0 * a.sqrt().min(1.0).asin()
}

/// Two positions of a clip no more than this many seconds apart are joined by a straight line.
const PASS_S: f64 = 10.0;

/// Metres from a place to the straight line between two positions near it, and whether the
/// second of them is the nearer one.
fn passed(lat: f64, lon: f64, a: (f64, f64), b: (f64, f64)) -> (f64, bool) {
    let east = 111320.0 * (lat * std::f64::consts::PI / 180.0).cos();
    let xy = |p: (f64, f64)| ((p.1 - lon) * east, (p.0 - lat) * 111320.0);
    let ((ax, ay), (bx, by)) = (xy(a), xy(b));
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    ((ax + t * dx).hypot(ay + t * dy), t > 0.5)
}

/// One clip's numbers (statsOf): seconds with a speed, metres, seconds moving, top speed,
/// first and last second moving, first and last position, hard braking and swerve.
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    pub n: u32,
    pub d: f64,
    pub m: u32,
    pub v: f64,
    pub f: i64,
    pub l: i64,
    pub a: Option<(f64, f64)>,
    pub z: Option<(f64, f64)>,
    pub b: u32,
    pub t: u32,
}

pub fn stats_of(speeds: &Value, sum: &Value) -> Option<Stats> {
    let sp = speeds.as_array()?;
    let (mut n, mut d, mut m, mut v, mut f, mut l) = (0u32, 0f64, 0u32, 0f64, -1i64, -1i64);
    for (i, x) in sp.iter().enumerate() {
        // (the speed is below zero in reverse: driving all the same)
        let Some(x) = x.as_f64().filter(|x| x.is_finite()).map(f64::abs) else { continue };
        n += 1;
        d += x;
        if x > 0.5 {
            m += 1;
            if f < 0 {
                f = i as i64;
            }
            l = i as i64;
        }
        if x > v {
            v = x;
        }
    }
    if n == 0 {
        return None;
    }
    let g = sum.get("g").and_then(Value::as_array).cloned().unwrap_or_default();
    let pos = |p: &Value| (js::number(p.get(1)), js::number(p.get(2)));
    let over = |key: &str, line: f64| sum.get(key).and_then(Value::as_array).and_then(|p| p.get(1)).and_then(Value::as_f64).is_some_and(|x| x >= line) as u32;
    Some(Stats { n, d: r2(d), m, v: r2(v), f, l, a: g.first().map(pos), z: g.last().map(pos), b: over("b", BRAKE), t: over("t", SWERVE) })
}

#[derive(Debug, Clone)]
pub struct Moment {
    pub kind: &'static str,
    pub rel: String,
    pub second: Value,
    pub value: f64,
}

/// One minute of a day as the index has it: its clip (one, however many copies), speeds and summary.
#[derive(Debug, Clone)]
pub struct Minute {
    pub rel: String,
    pub speeds: Value,
    pub sum: Value,
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub vid: String,
    pub day: String,
    pub rel: String,
    pub second: f64,
    pub metres: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub day: Option<String>,
    pub finished_at: Option<f64>,
    /// clips read by the last pass (not those that could not be read)
    pub last: usize,
    /// of `done`, the clips that were read
    read: usize,
}

struct Packed {
    stamp: String,
    rels: Vec<String>,
    at: Vec<usize>,
    bbox: Vec<f64>,
    pts: Vec<f32>,
}

#[derive(Default)]
struct Inner {
    days: HashMap<String, Day>,
    order: VecDeque<String>,
    dirty: Vec<String>,
    ver: HashMap<String, u64>,
    reading: HashMap<String, usize>,
    geo: HashMap<String, Arc<Packed>>,
    geo_order: VecDeque<String>,
    geo_points: usize,
    stats: HashMap<String, (String, Arc<HashMap<String, (f64, f64, Option<Stats>)>>)>,
    stats_order: VecDeque<String>,
}

struct Run {
    running: bool,
    again: bool,
}

pub struct SpeedIndex {
    dir: PathBuf,
    ctx: Arc<dyn Ctx>,
    pace: Arc<Pace>,
    pause_ms: u64,
    inner: Mutex<Inner>,
    flushing: Mutex<()>,
    progress: Mutex<Progress>,
    modes: Mutex<(Option<f64>, Option<f64>, u64)>,
    run: Mutex<Run>,
    ended: Condvar,
    stopped: AtomicBool,
    /// the last pass left older days for the end of a conversion
    later: AtomicBool,
    /// moved-file lookups: a day's rels by file name, until the day changes
    names: Mutex<HashMap<String, (u64, HashMap<String, Vec<String>>)>>,
    /// the telemetry limiter (telemetry.limit): full reads at once
    full_reads: Arc<super::telemetry_api::Limiter>,
    /// clips that could not be read: vehicle/rel -> (size, mtime, when)
    failed: Mutex<HashMap<String, (u64, f64, Instant)>>,
    /// progress: the front-camera clips of each day of a vehicle's file list (their places in
    /// it), while it is that list
    fronts: Mutex<HashMap<String, FrontsOf>>,
    /// by vehicle, the clips converted in place that no scan has listed as they are now
    replaced: Mutex<HashMap<String, Replaced>>,
}

/// How many clips converted since the last scan are remembered for a vehicle (any more are read again).
const REPLACED_KEPT: usize = 20_000;

#[derive(Default)]
struct Replaced {
    /// rel -> the original's (size, mtime) and the converted clip's, as now_of
    clips: HashMap<String, ((f64, f64), (f64, f64))>,
    /// the file list they were last held against
    seen: Weak<crate::scanner::FileList>,
}

/// The file list the day's front clips were found in (held weakly: its place is not reused
/// while this is kept) and, by day, their places in it.
type FrontsOf = (Weak<crate::scanner::FileList>, Arc<HashMap<String, Vec<u32>>>);

fn key_of(vid: &str, day: &str) -> String {
    format!("{vid}/{day}")
}

fn name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// The car stamps the copies of a minute (Recent, Saved, Sentry) up to a second or two apart.
const COPY_S: f64 = 2.0;

/// The places in `clips` (rel, seconds with a speed) to keep so each minute is there once: of its
/// copies the one with the most seconds read, then the one in RecentClips. A clip without a stamp
/// in its name is kept.
fn one_a_minute(clips: &[(&str, usize)]) -> HashSet<usize> {
    let folder = |i: usize| clips[i].0.rsplit_once('/').map_or("", |x| x.0);
    let recent = |i: usize| clips[i].0.split('/').any(|d| d.eq_ignore_ascii_case("RecentClips"));
    let mut keep = HashSet::new();
    let mut at: Vec<(f64, usize)> = Vec::new();
    for (i, (rel, _)) in clips.iter().enumerate() {
        match js::stamp_in(name_of(rel)) {
            Some((_, t)) => at.push((t, i)),
            None => {
                keep.insert(i);
            }
        }
    }
    at.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut i = 0;
    while i < at.len() {
        let t0 = at[i].0;
        let mut best = at[i].1;
        let mut folders = vec![folder(best)];
        i += 1;
        // (clips of one folder a second apart are no copies: a short clip and the next)
        while i < at.len() && at[i].0 - t0 <= COPY_S && (at[i].0 == t0 || !folders.contains(&folder(at[i].1))) {
            let c = at[i].1;
            folders.push(folder(c));
            if (clips[c].1, recent(c)) > (clips[best].1, recent(best)) {
                best = c;
            }
            i += 1;
        }
        keep.insert(best);
    }
    keep
}

/// The file of a clip as the scan saw it: (size, Math.round(mtimeMs))
fn now_of(files: Option<&Files>, rel: &str) -> Option<(f64, f64)> {
    files.and_then(|f| f.get(rel)).map(|f| (f.size as f64, js::js_round(f.mtime_ms)))
}

const GPS_EVERY: usize = 5;


/// A clip's summary from its seconds (speedIndex.js summarize).
pub fn summarize(samples: &[Option<Sample>]) -> Value {
    let mut b: Option<(usize, f64)> = None;
    let mut t: Option<(usize, f64)> = None;
    let mut v: Option<(usize, f64)> = None;
    let mut g = Vec::new();
    for s in 0..samples.len() {
        let Some(x) = samples[s] else { continue };
        if let Some(xv) = x.v {
            if v.map_or(true, |v| xv > v.1) {
                v = Some((s, r2(xv)));
            }
        }
        let n = samples.get(s + 1).copied().flatten();
        let p = if s > 0 { samples[s - 1] } else { None };
        let lost_next = match (x.v, n.and_then(|n| n.v)) {
            (Some(a), Some(c)) => a - c,
            _ => 0.0,
        };
        let lost_prev = match (x.v, p.and_then(|p| p.v)) {
            (Some(a), Some(c)) => c - a,
            _ => 0.0,
        };
        if x.v.is_some() && n.and_then(|n| n.v).is_some() && lost_next > 0.0 && b.map_or(true, |b| lost_next > b.1) {
            b = Some((s, r2(lost_next)));
        }
        let dec = match x.ax {
            Some(ax) if ax.is_finite() && ax < 0.0 => -ax,
            _ => 0.0,
        };
        if dec > 0.0 && (lost_next > 0.3 || lost_prev > 0.3) && lost_next.max(lost_prev) >= 0.4 * dec && b.map_or(true, |b| dec > b.1) {
            b = Some((s, r2(dec)));
        }
        if let Some(ay) = x.ay {
            if t.map_or(true, |t| ay.abs() > t.1) {
                t = Some((s, r2(ay.abs())));
            }
        }
        if let (Some(lat), Some(lon)) = (x.lat, x.lon) {
            if s % GPS_EVERY == 0 && (lat != 0.0 || lon != 0.0) && lat.abs() <= 90.0 && lon.abs() <= 180.0 {
                g.push(json!([s, num(r5(lat)), num(r5(lon))]));
            }
        }
    }
    let pair = |p: Option<(usize, f64)>| p.map(|(s, x)| json!([s, num(x)]));
    json!({ "b": pair(b), "t": pair(t), "v": pair(v), "g": g, "k": num(SUMMARY_VERSION) })
}

fn same(e: &Entry, f: Option<(f64, f64)>) -> bool {
    matches!(f, Some((s, m)) if e.num(0) == Some(s) && e.num(1) == Some(m))
}

/// An entry of the clip as it is that needs no reading (its summary of this version, or none).
fn settled(e: &Entry, f: (f64, f64)) -> bool {
    same(e, Some(f)) && e.complete() && (e.summary_is_null() || e.summary_version() == Some(SUMMARY_VERSION))
}

/// speedsFor: the quick read, else the dashboard's full read (speeds only). `background`: the
/// index filling in, whose full read leaves the way to the Viewer's; else someone is waiting.
pub fn speeds_for(real: &Path, size: u64, mode: Mode, full: &super::telemetry_api::Limiter, background: bool) -> (Value, Value) {
    speeds_read(real, size, mode, full, background).unwrap_or((Value::Null, Value::Null))
}

/// speeds_for, or None when the clip could not be read (gone, its folder shut, a read error, a
/// clip shorter than the scan saw): no answer, so nothing is noted for it. A clip read whole
/// without speeds in it is an answer (null).
pub fn speeds_read(real: &Path, size: u64, mode: Mode, full: &super::telemetry_api::Limiter, background: bool) -> Option<(Value, Value)> {
    speeds_read_with(real, size, mode, || Some(if background { full.take_background() } else { full.take() }))
}

/// speeds_read with the slot of a full read from `slot`; None too when it gives none.
fn speeds_read_with<'a>(real: &Path, size: u64, mode: Mode, slot: impl FnOnce() -> Option<super::telemetry_api::Slot<'a>>) -> Option<(Value, Value)> {
    let quick = speed_reader::read_samples(real, mode);
    // (shorter than the scan saw: changed since, so what was read is not that clip's)
    if quick.is_ok() && std::fs::metadata(real).map_or(true, |m| m.len() < size) {
        return None;
    }
    match quick {
        Ok(None) => Some((Value::Null, Value::Null)),
        Ok(Some(samples)) => {
            let speeds: Vec<Value> = samples.iter().map(|x| x.and_then(|x| x.v).map_or(Value::Null, |v| num(r2(v)))).collect();
            Some((Value::Array(speeds), summarize(&samples)))
        }
        Err(err) => {
            let _slot = slot()?;
            // (the full read tells a read error from a clip without telemetry: telemetry::Fail)
            match crate::telemetry::read_records(real, size) {
                Ok(frames) => Some(match crate::telemetry::speeds_of(&frames) {
                    Some(sp) => {
                        let samples: Vec<Option<Sample>> = sp.iter().map(|&v| Some(Sample { v, ..Sample::default() })).collect();
                        (Value::Array(sp.iter().map(|v| v.map_or(Value::Null, num)).collect()), summarize(&samples))
                    }
                    None => (Value::Null, Value::Null),
                }),
                Err(_) => {
                    eprintln!("Speed index: {} could not be read ({}), read again later", name_of(&real.to_string_lossy()), err);
                    None
                }
            }
        }
    }
}

/// The rest between two clips started: `pause_ms` shared by the `at_once` reads the pace allows,
/// so each reader still rests about `pause_ms` between its clips. (One rest for all of them held
/// the whole index to 1000 / pause_ms clips a second however many it read at once, so a step up
/// never read more and the pace took it back.)
fn start_gap(pause_ms: u64, at_once: usize) -> Duration {
    Duration::from_millis(pause_ms / at_once.max(1) as u64)
}

/// The readers in use, as the pace counts them: a reader resting after a clip is in use too, so
/// a step up is tried when reads are quicker than the rest (none else fills every place).
struct Started {
    rest: Duration,
    at: VecDeque<Instant>,
}

impl Started {
    fn new(rest: Duration) -> Started {
        Started { rest, at: VecDeque::new() }
    }

    /// A clip started now.
    fn one(&mut self) {
        if !self.rest.is_zero() {
            self.at.push_back(Instant::now());
        }
    }

    /// The readers reading (`in_flight`) or still resting after their clip: no fewer than the
    /// clips started within one rest.
    fn in_use(&mut self, in_flight: usize) -> usize {
        while self.at.front().is_some_and(|t| t.elapsed() >= self.rest) {
            self.at.pop_front();
        }
        in_flight.max(self.at.len())
    }
}

/// A clip the speed index could not read is read again after this long (or once it changed).
const RETRY_AFTER: Duration = Duration::from_secs(3600);

struct Todo {
    vid: String,
    day: String,
    rel: String,
    size: u64,
    mtime: f64,
    root: PathBuf,
}

impl SpeedIndex {
    pub fn new(dir: PathBuf, ctx: Arc<dyn Ctx>, pace: Arc<Pace>, pause_ms: u64, full_reads: Arc<super::telemetry_api::Limiter>) -> Arc<SpeedIndex> {
        Arc::new(SpeedIndex {
            dir,
            ctx,
            pace,
            pause_ms,
            inner: Mutex::new(Inner::default()),
            flushing: Mutex::new(()),
            progress: Mutex::new(Progress::default()),
            modes: Mutex::new((None, None, 0)),
            run: Mutex::new(Run { running: false, again: false }),
            ended: Condvar::new(),
            stopped: AtomicBool::new(false),
            later: AtomicBool::new(false),
            names: Mutex::new(HashMap::new()),
            full_reads,
            failed: Mutex::new(HashMap::new()),
            fronts: Mutex::new(HashMap::new()),
            replaced: Mutex::new(HashMap::new()),
        })
    }

    /// A clip was converted in place, every telemetry record and frame time verified the same:
    /// the original's (size, mtimeMs) and the converted file's. What was read of the original is
    /// kept for it, so its day stays whole while a conversion holds the index off, and the clip
    /// is not read from the share again. (Not kept over a restart: it is then read again.)
    pub fn clip_replaced(&self, vid: &str, rel: &str, old: (u64, f64), new: (u64, f64)) {
        let files = self.ctx.files(vid);
        if !files.as_ref().and_then(|f| f.get(rel)).is_some_and(|f| f.camera.as_deref() == Some("front")) {
            return;
        }
        let id = |x: (u64, f64)| (x.0 as f64, js::js_round(x.1));
        {
            let mut all = self.replaced.lock().unwrap();
            let r = all.entry(vid.to_string()).or_default();
            if r.clips.len() >= REPLACED_KEPT {
                return;
            }
            r.clips.insert(rel.to_string(), (id(old), id(new)));
            r.seen = Weak::new();
        }
        // (a scan may have listed it already)
        self.carry_over(vid, files.as_ref());
    }

    /// Entries of clips converted in place take the converted file's size and time once the file
    /// list has them: until then they are the original's, as the list still is, so what reads the
    /// index with a list calls this with it first and finds the clip before and after the scan.
    fn carry_over(&self, vid: &str, files: Option<&Files>) {
        let Some(files) = files else { return };
        // (held to the end: who comes second finds the entries done. `inner` and a day are taken
        // while this is held, never the other way around)
        let mut all = self.replaced.lock().unwrap();
        let Some(r) = all.get_mut(vid) else { return };
        if std::ptr::eq(r.seen.as_ptr(), Arc::as_ptr(files)) {
            return;
        }
        r.seen = Arc::downgrade(files);
        for (rel, (old, new)) in std::mem::take(&mut r.clips) {
            let now = now_of(Some(files), &rel);
            if now == Some(new) {
                let day = files.get(&rel).map(|f| f.day.to_string()).filter(|d| is_day_shape(d));
                let Some(day) = day else { continue };
                let data = self.load(vid, &day);
                let mut data = data.lock().unwrap();
                if let Some(e) = data.get_mut(&rel) {
                    if e.complete() && same(e, Some(old)) {
                        e.restamp(new.0, new.1);
                        Self::touch(&mut self.inner.lock().unwrap(), &key_of(vid, &day));
                    }
                }
            } else if now.is_none() || now == Some(old) {
                // not scanned since (or missed by a scan as it was replaced); any other file is
                // neither of the two and is read as it is
                r.clips.insert(rel, (old, new));
            }
        }
        if r.clips.is_empty() {
            all.remove(vid);
        }
    }

    /// A scan of a vehicle finished: keep what was read of the clips converted since, and index
    /// what is new. (Written here: a pass writes only now and then, and one that waits not at all.)
    pub fn scanned(self: &Arc<Self>, vid: &str) {
        self.carry_over(vid, self.ctx.files(vid).as_ref());
        self.flush();
        self.kick();
    }

    pub fn file_of(&self, vid: &str, day: &str) -> PathBuf {
        let safe: String = vid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        self.dir.join(safe).join(format!("{day}.json"))
    }

    fn touch(inner: &mut Inner, key: &str) {
        if !inner.dirty.iter().any(|k| k == key) {
            inner.dirty.push(key.to_string());
        }
        *inner.ver.entry(key.to_string()).or_default() += 1;
    }

    /// A day's data, read from its file the first time (one read at a time).
    fn load(&self, vid: &str, day: &str) -> Day {
        let key = key_of(vid, day);
        let mut inner = self.inner.lock().unwrap();
        if let Some(d) = inner.days.get(&key) {
            return d.clone();
        }
        let data = std::fs::read_to_string(self.file_of(vid, day)).ok().and_then(|t| entry::parse_day(&t));
        let d: Day = Arc::new(Mutex::new(data.unwrap_or_default()));
        inner.days.insert(key.clone(), d.clone());
        inner.order.push_back(key.clone());
        if inner.days.len() > DAYS_KEPT {
            let gone = inner.order.iter().position(|k| !inner.dirty.contains(k) && !inner.reading.contains_key(k) && *k != key);
            if let Some(i) = gone {
                let k = inner.order.remove(i).unwrap();
                inner.days.remove(&k);
            }
        }
        d
    }

    /// Write what changed (one flush at a time).
    pub fn flush(&self) {
        let _one = self.flushing.lock().unwrap();
        loop {
            let (key, data) = {
                let mut inner = self.inner.lock().unwrap();
                if inner.dirty.is_empty() {
                    return;
                }
                let key = inner.dirty.remove(0);
                let data = inner.days.get(&key).cloned();
                (key, data)
            };
            let Some(data) = data else { continue };
            let (vid, day) = key.split_once('/').unwrap();
            let file = self.file_of(vid, day);
            let value = entry::day_value(&data.lock().unwrap());
            let text = value.to_string();
            let _ = std::fs::create_dir_all(file.parent().unwrap());
            let _ = crate::can::format::write_synced(&file, text.as_bytes());
        }
    }

    /// The front-camera clips to index, newest day first.
    fn fronts(&self, vid: &str) -> Vec<(String, String, u64, f64)> {
        let Some(files) = self.ctx.files(vid) else { return Vec::new() };
        let mut out: Vec<(String, String, u64, f64)> = files
            .values()
            .filter(|f| f.kind == Kind::Clip && f.camera.as_deref() == Some("front") && f.size > 0 && is_day_shape(&f.day))
            .map(|f| (f.day.to_string(), f.rel.to_string(), f.size, js::js_round(f.mtime_ms)))
            .collect();
        out.sort_by(|a, b| if a.0 == b.0 { locale_cmp(&b.1, &a.1) } else { locale_cmp(&b.0, &a.0) });
        out
    }

    /// The entry of the same file read under an older path (the folder set a level up or down), moved to rel.
    fn moved(&self, data: &mut Entries, key: &str, vid: &str, rel: &str, size: u64, mtime: f64, files: Option<&Files>) -> bool {
        let ver = self.inner.lock().unwrap().ver.get(key).copied().unwrap_or(0);
        let mut names = self.names.lock().unwrap();
        let fresh = names.get(key).is_some_and(|(v, _)| *v == ver);
        if !fresh {
            let mut m: HashMap<String, Vec<String>> = HashMap::new();
            for k in data.keys() {
                m.entry(name_of(k).to_string()).or_default().push(k.clone());
            }
            names.insert(key.to_string(), (ver, m));
        }
        let list = names.get(key).unwrap().1.get(name_of(rel)).cloned().unwrap_or_default();
        for k in list {
            let Some(e) = data.get(&k) else { continue };
            if k == rel || e.num(0) != Some(size as f64) || e.num(1) != Some(mtime) {
                continue;
            }
            if files.is_some_and(|f| f.contains_key(&k)) {
                continue;
            }
            if !(rel.ends_with(&format!("/{k}")) || k.ends_with(&format!("/{rel}"))) {
                continue;
            }
            let e = data.shift_remove(&k).unwrap();
            data.insert(rel.to_string(), e);
            let _ = vid;
            names.remove(key);
            return true;
        }
        false
    }

    fn pick_mode(&self) -> Mode {
        let mut m = self.modes.lock().unwrap();
        m.2 += 1;
        match (m.0, m.1) {
            (None, _) => Mode::Short,
            (_, None) => Mode::Straight,
            (Some(short), Some(straight)) => {
                let faster = if straight < short { Mode::Straight } else { Mode::Short };
                if m.2 % 40 == 0 {
                    if faster == Mode::Straight { Mode::Short } else { Mode::Straight }
                } else {
                    faster
                }
            }
        }
    }

    fn mode_done(&self, mode: Mode, ms: f64) {
        let mut m = self.modes.lock().unwrap();
        let slot = if mode == Mode::Short { &mut m.0 } else { &mut m.1 };
        *slot = Some(match *slot {
            None => ms,
            Some(x) => x * 0.8 + ms * 0.2,
        });
    }

    fn read_one(&self, c: &Todo) {
        let key = key_of(&c.vid, &c.day);
        let data = self.load(&c.vid, &c.day);
        // (read since the pass listed it, for the Viewer, or kept from before it was converted)
        if data.lock().unwrap().get(&c.rel).is_some_and(|e| settled(e, (c.size as f64, c.mtime))) {
            let mut p = self.progress.lock().unwrap();
            p.done += 1;
            p.day = Some(c.day.clone());
            return;
        }
        // (about to be replaced by the conversion, and an open file can be in its way on a share:
        // it is read after a later scan)
        if self.ctx.busy() && self.ctx.in_hand(&c.root, &c.rel) {
            self.progress.lock().unwrap().done += 1;
            return;
        }
        let mode = self.pick_mode();
        let t0 = Instant::now();
        let path = c.root.join(&c.rel);
        let read = speeds_read(&path, c.size, mode, &self.full_reads, true);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.pace.done(ms);
        self.mode_done(mode, ms);
        // changed while it was read (converted, say): the next pass reads it again; could not be
        // read (a clip kept from the last scan while its folder cannot be, a read error): again
        // after RETRY_AFTER
        let files = self.ctx.files(&c.vid);
        let failed_key = format!("{}/{}", c.vid, c.rel);
        let was_read = read.is_some();
        match read {
            Some((sp, sum)) => {
                self.failed.lock().unwrap().remove(&failed_key);
                if now_of(files.as_ref(), &c.rel) == Some((c.size as f64, c.mtime)) {
                    data.lock().unwrap().insert(c.rel.clone(), Entry::from_value(json!([c.size, num(c.mtime), sp, sum])));
                    let mut inner = self.inner.lock().unwrap();
                    Self::touch(&mut inner, &key);
                }
            }
            None => {
                self.failed.lock().unwrap().insert(failed_key, (c.size, c.mtime, Instant::now()));
            }
        }
        {
            let mut p = self.progress.lock().unwrap();
            p.done += 1;
            p.read += was_read as usize;
            p.day = Some(c.day.clone());
        }
    }

    fn pass(&self) -> usize {
        // (clips that could not be read and are no longer there are forgotten)
        self.failed.lock().unwrap().retain(|k, _| k.split_once('/').is_some_and(|(vid, rel)| self.ctx.files(vid).is_some_and(|f| f.get(rel).is_some())));
        let mut todo: Vec<Todo> = Vec::new();
        let (mut upgraded, mut relocated) = (0, 0);
        // while a conversion runs only the newest days are read: by car, the first of them
        let mut held = self.ctx.busy();
        self.later.store(false, Ordering::SeqCst);
        let mut newest: HashMap<String, String> = HashMap::new();
        for v in self.ctx.vehicles() {
            let files = self.ctx.files(&v.id);
            self.carry_over(&v.id, files.as_ref());
            let fronts = self.fronts(&v.id);
            let mut days: Vec<&str> = fronts.iter().map(|f| f.0.as_str()).collect();
            days.dedup();
            let first = days.get(BUSY_DAYS - 1).map(|d| d.to_string());
            if let Some(d) = &first {
                newest.insert(v.id.clone(), d.clone());
            }
            for (day, rel, size, mtime) in fronts {
                let key = key_of(&v.id, &day);
                let data = self.load(&v.id, &day);
                let mut d = data.lock().unwrap();
                if !d.contains_key(&rel) && self.moved(&mut d, &key, &v.id, &rel, size, mtime, files.as_ref()) {
                    Self::touch(&mut self.inner.lock().unwrap(), &key);
                    relocated += 1;
                }
                if let Some(e) = d.get_mut(&rel).filter(|e| e.num(0) == Some(size as f64) && e.num(1) == Some(mtime) && e.complete()) {
                    if e.summary_is_null() || e.summary_version() == Some(SUMMARY_VERSION) {
                        continue;
                    }
                    if e.summary_is_object() && !e.can_brake() {
                        e.mark_version_2();
                        Self::touch(&mut self.inner.lock().unwrap(), &key);
                        upgraded += 1;
                        continue;
                    }
                }
                drop(d);
                if self.failed.lock().unwrap().get(&format!("{}/{rel}", v.id)).is_some_and(|(s, m, at)| *s == size && *m == mtime && at.elapsed() < RETRY_AFTER) {
                    continue;
                }
                if held && first.as_ref().is_some_and(|d| day < *d) {
                    self.later.store(true, Ordering::SeqCst);
                    continue;
                }
                todo.push(Todo { vid: v.id.clone(), day, rel, size, mtime, root: v.root.clone() });
            }
        }
        if upgraded > 0 || relocated > 0 {
            self.flush();
        }
        if relocated > 0 {
            eprintln!("Speed index: {relocated} clip(s) kept from before the footage folder moved");
        }
        if !todo.is_empty() {
            eprintln!("Speed index: {} clip(s) to read, newest days first{}", todo.len(), if upgraded > 0 { format!(" ({upgraded} kept as they were: no slowing second)") } else { String::new() });
        }
        let total = todo.len();
        {
            let mut p = self.progress.lock().unwrap();
            p.done = 0;
            p.read = 0;
            p.total = total;
            p.day = None;
        }
        let started = Instant::now();
        // a queue per day, newest first; each reader takes the newest day no other is on
        let mut order: Vec<String> = Vec::new();
        let mut queues: HashMap<String, VecDeque<Todo>> = HashMap::new();
        for c in todo {
            let key = key_of(&c.vid, &c.day);
            if !queues.contains_key(&key) {
                order.push(key.clone());
            }
            queues.entry(key).or_default().push_back(c);
        }
        let mut left = total;
        let mut first = 0usize;
        let mut last_flush = 0usize;
        // while a conversion runs: the older days are left for its end (Viewer::start asks again
        // then), and a scan that finished meanwhile ends this pass, so the next one has its clips
        let mut hold_back = |queues: &mut HashMap<String, VecDeque<Todo>>, left: &mut usize| {
            if !self.ctx.busy() {
                return;
            }
            let again = self.run.lock().unwrap().again;
            if held && !again {
                return;
            }
            held = true;
            let mut gone = 0;
            for q in queues.values_mut() {
                if again || q.front().is_some_and(|c| newest.get(&c.vid).is_some_and(|d| c.day < *d)) {
                    gone += q.len();
                    q.clear();
                }
            }
            if gone > 0 {
                self.later.store(true, Ordering::SeqCst);
            }
            *left -= gone;
            self.progress.lock().unwrap().total -= gone;
        };
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel::<()>();
            let mut in_flight = 0usize;
            let mut resting = Started::new(Duration::from_millis(self.pause_ms));
            let mut next = |queues: &mut HashMap<String, VecDeque<Todo>>| -> Option<Todo> {
                while first < order.len() && queues[&order[first]].is_empty() {
                    first += 1;
                }
                let reading = self.inner.lock().unwrap().reading.keys().cloned().collect::<HashSet<_>>();
                let mut pick: Option<&String> = None;
                for k in &order[first..] {
                    if queues[k].is_empty() {
                        continue;
                    }
                    if !reading.contains(k) {
                        pick = Some(k);
                        break;
                    }
                    pick = pick.or(Some(k));
                }
                let k = pick?.clone();
                queues.get_mut(&k).unwrap().pop_front()
            };
            while !self.stopped.load(Ordering::SeqCst) {
                hold_back(&mut queues, &mut left);
                self.pace.demand(resting.in_use(in_flight), left > 0);
                let mut cap = self.pace.allowed() as usize;
                while in_flight < cap && left > 0 && !self.stopped.load(Ordering::SeqCst) {
                    hold_back(&mut queues, &mut left);
                    let Some(c) = next(&mut queues) else { break };
                    left -= 1;
                    // (marked as being read before the next pick, as Node's read() does at once)
                    *self.inner.lock().unwrap().reading.entry(key_of(&c.vid, &c.day)).or_default() += 1;
                    let tx = tx.clone();
                    in_flight += 1;
                    resting.one();
                    scope.spawn(move || {
                        let key = key_of(&c.vid, &c.day);
                        self.read_one(&c);
                        {
                            let mut inner = self.inner.lock().unwrap();
                            let n = inner.reading.get(&key).copied().unwrap_or(1) - 1;
                            if n > 0 {
                                inner.reading.insert(key, n);
                            } else {
                                inner.reading.remove(&key);
                            }
                        }
                        let (done, total) = {
                            let p = self.progress.lock().unwrap();
                            (p.done, p.total)
                        };
                        if done % 250 == 0 && done < total {
                            let min = js::js_round(started.elapsed().as_secs_f64() * 1000.0 / done as f64 * (total - done) as f64 / 60000.0);
                            eprintln!("Speed index: {done} of {total} clips (now on {}, about {min} min left, {} at a time)", c.day, self.pace.status().0);
                        }
                        let _ = tx.send(());
                    });
                    self.pace.demand(resting.in_use(in_flight), left > 0);
                    if self.pause_ms > 0 {
                        std::thread::sleep(start_gap(self.pause_ms, cap));
                    }
                    while rx.try_recv().is_ok() {
                        in_flight -= 1;
                        self.pace.demand(resting.in_use(in_flight), left > 0);
                    }
                    // (asked again before each clip: reads done within the rest kept this loop
                    // going on the number it began with, past a step up, a pause or the Viewer)
                    cap = self.pace.allowed() as usize;
                }
                if in_flight == 0 && left == 0 {
                    break;
                }
                let done = self.progress.lock().unwrap().done;
                if done - last_flush >= 100 {
                    last_flush = done;
                    self.flush();
                }
                let wait = if in_flight > 0 { 1000 } else { 2000 };
                if rx.recv_timeout(Duration::from_millis(wait)).is_ok() {
                    in_flight -= 1;
                    self.pace.demand(resting.in_use(in_flight), left > 0);
                }
                while rx.try_recv().is_ok() {
                    in_flight -= 1;
                    self.pace.demand(resting.in_use(in_flight), left > 0);
                }
            }
        });
        self.flush();
        self.progress.lock().unwrap().read
    }

    /// kick(), asked for by a person: the clips that could not be read are tried again at once.
    pub fn retry(self: &Arc<Self>) {
        self.failed.lock().unwrap().clear();
        self.kick();
    }

    /// Index what is new; again after this pass if more changed meanwhile.
    pub fn kick(self: &Arc<Self>) {
        {
            let mut r = self.run.lock().unwrap();
            if r.running {
                r.again = true;
                return;
            }
            r.running = true;
            r.again = false;
        }
        self.progress.lock().unwrap().running = true;
        let me = self.clone();
        std::thread::Builder::new()
            .name("speed-index".into())
            .spawn(move || {
                // (its readers too: they start from this thread)
                crate::jobs::background_priority();
                loop {
                    me.run.lock().unwrap().again = false;
                    let n = me.pass();
                    if n > 0 {
                        eprintln!("Speed index: done, {n} clip(s) indexed");
                    }
                    me.progress.lock().unwrap().last = n;
                    let mut r = me.run.lock().unwrap();
                    if !(r.again && !me.stopped.load(Ordering::SeqCst)) {
                        r.running = false;
                        let mut p = me.progress.lock().unwrap();
                        p.running = false;
                        p.finished_at = Some(js::now_ms());
                        drop(p);
                        me.ended.notify_all();
                        return;
                    }
                }
            })
            .ok();
    }

    pub fn running(&self) -> bool {
        self.run.lock().unwrap().running
    }

    /// There are clips it has yet to read: a pass runs, or older days wait for a conversion's end.
    pub fn unfinished(&self) -> bool {
        self.running() || self.later.load(Ordering::SeqCst)
    }

    /// Wait until no pass runs (tests, shutdown).
    pub fn settled(&self) {
        let mut r = self.run.lock().unwrap();
        while r.running {
            r = self.ended.wait(r).unwrap();
        }
    }

    /// Stop: no new reads; returns once the reads in progress ended and all is written.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.settled();
        self.flush();
    }

    /// status(): the route's answer
    pub fn status(&self) -> Value {
        let p = self.progress.lock().unwrap().clone();
        let m = *self.modes.lock().unwrap();
        let read_mode = match (m.0, m.1) {
            (Some(short), Some(straight)) => json!(if straight < short { "straight" } else { "short" }),
            _ => Value::Null,
        };
        let mut out = json!({ "running": p.running, "done": p.done, "total": p.total, "day": p.day, "finishedAt": p.finished_at.map(num), "last": p.last,
            "limit": self.pace.status().0, "readMode": read_mode });
        // (only when there are some)
        let failed = self.failed.lock().unwrap().len();
        if failed > 0 {
            out["failed"] = json!(failed);
        }
        // (not all is indexed though nothing runs: older days wait for the conversion to end)
        if self.later.load(Ordering::SeqCst) {
            out["later"] = json!(true);
        }
        out
    }

    /// A day's indexed speeds: [(rel, speeds | null)] for clips as they are now.
    pub fn day(&self, vid: &str, d: &str) -> Vec<(String, Value)> {
        if !is_day_shape(d) {
            return Vec::new();
        }
        let files = self.ctx.files(vid);
        self.carry_over(vid, files.as_ref());
        let data = self.load(vid, d);
        let data = data.lock().unwrap();
        data.iter().filter(|(rel, e)| same(e, now_of(files.as_ref(), rel))).map(|(rel, e)| (rel.clone(), e.speeds())).collect()
    }

    /// A day's clip summaries (clips with one, as they are now).
    pub fn summaries(&self, vid: &str, d: &str) -> Vec<(String, Value)> {
        if !is_day_shape(d) {
            return Vec::new();
        }
        let files = self.ctx.files(vid);
        self.carry_over(vid, files.as_ref());
        let data = self.load(vid, d);
        let data = data.lock().unwrap();
        data.iter()
            .filter(|(rel, e)| e.summary_truthy() && same(e, now_of(files.as_ref(), rel)))
            .map(|(rel, e)| (rel.clone(), e.summary()))
            .collect()
    }

    /// The minutes of some days (clips as they are now that `keep` takes), each once: a saved
    /// minute is in RecentClips and in its event's folder. What adds up or lists a day uses this.
    pub fn minutes(&self, vid: &str, days: &[String], keep: &dyn Fn(&str) -> bool) -> Vec<Minute> {
        let files = self.ctx.files(vid);
        self.carry_over(vid, files.as_ref());
        let mut all: Vec<Minute> = Vec::new();
        for d in days.iter().filter(|d| is_day_shape(d)) {
            let data = self.load(vid, d);
            let data = data.lock().unwrap();
            all.extend(data.iter().filter(|(rel, e)| keep(rel) && same(e, now_of(files.as_ref(), rel))).map(|(rel, e)| Minute { rel: rel.clone(), speeds: e.speeds(), sum: e.summary() }));
        }
        let read = |m: &Minute| m.speeds.as_array().map_or(0, |a| a.iter().filter(|x| x.is_number()).count());
        let once = one_a_minute(&all.iter().map(|m| (m.rel.as_str(), read(m))).collect::<Vec<_>>());
        all.into_iter().enumerate().filter(|(i, _)| once.contains(i)).map(|(_, m)| m).collect()
    }

    /// A day's moments, by the date in the clips' names.
    pub fn moments(&self, vid: &str, d: &str) -> Vec<Moment> {
        Self::moments_of(&self.minutes(vid, &[d.to_string()], &|_| true))
    }

    /// The moments of some minutes: hard braking, swerves, and the three fastest clips' top speed; strongest first.
    pub fn moments_of(minutes: &[Minute]) -> Vec<Moment> {
        let mut out = Vec::new();
        let mut fastest = Vec::new();
        for Minute { rel, sum, .. } in minutes {
            let pair = |k: &str| sum.get(k).and_then(Value::as_array).filter(|a| !a.is_empty()).map(|a| (a.first().cloned().unwrap_or(Value::Null), js::number(a.get(1))));
            if let Some((s, v)) = pair("b") {
                if v >= BRAKE {
                    out.push(Moment { kind: "brake", rel: rel.clone(), second: s, value: v });
                }
            }
            if let Some((s, v)) = pair("t") {
                if v >= SWERVE {
                    out.push(Moment { kind: "swerve", rel: rel.clone(), second: s, value: v });
                }
            }
            if let Some((s, v)) = pair("v") {
                if v > 0.0 {
                    fastest.push(Moment { kind: "speed", rel: rel.clone(), second: s, value: v });
                }
            }
        }
        let desc = |a: &Moment, b: &Moment| b.value.partial_cmp(&a.value).unwrap_or(std::cmp::Ordering::Equal);
        fastest.sort_by(desc);
        out.sort_by(desc);
        out.extend(fastest.into_iter().take(3));
        out
    }

    fn stamp_of(&self, key: &str, file: &Path) -> Option<(String, Option<Day>)> {
        let st = std::fs::metadata(file).ok();
        let (mem, ver) = {
            let inner = self.inner.lock().unwrap();
            (inner.days.get(key).cloned(), inner.ver.get(key).copied().unwrap_or(0))
        };
        if st.is_none() && mem.is_none() {
            return None;
        }
        let s = match &st {
            Some(m) => {
                use std::os::unix::fs::MetadataExt;
                let mt = crate::scanner::ms_of(m.mtime(), m.mtime_nsec());
                format!("{}/{}", m.len(), js::num(mt))
            }
            None => "-".into(),
        };
        Some((format!("{ver}|{s}"), mem))
    }

    fn data_of(mem: Option<Day>, file: &Path) -> Option<Day> {
        match mem {
            Some(d) => Some(d),
            None => std::fs::read_to_string(file).ok().and_then(|t| entry::read_day(&t)).map(|d| Arc::new(Mutex::new(d.unwrap_or_default()))),
        }
    }

    fn pack(data: &Entries) -> (Vec<String>, Vec<usize>, Vec<f64>, Vec<f32>) {
        let (mut rels, mut at, mut bbox, mut pts) = (Vec::new(), vec![0usize], Vec::new(), Vec::new());
        for (rel, e) in data {
            let g = e.positions();
            if g.is_empty() {
                continue;
            }
            let (mut a0, mut a1, mut o0, mut o1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
            for &[sec, a, o] in g.iter() {
                pts.extend([sec as f32, a as f32, o as f32]);
                a0 = a0.min(a);
                a1 = a1.max(a);
                o0 = o0.min(o);
                o1 = o1.max(o);
            }
            rels.push(rel.clone());
            at.push(pts.len() / 3);
            bbox.extend([a0, a1, o0, o1]);
        }
        (rels, at, bbox, pts)
    }

    fn geo_of(&self, vid: &str, d: &str, file: &Path) -> Option<Arc<Packed>> {
        let key = key_of(vid, d);
        let (stamp, mem) = self.stamp_of(&key, file)?;
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(had) = inner.geo.get(&key).cloned() {
                if had.stamp == stamp {
                    inner.geo_order.retain(|k| *k != key);
                    inner.geo_order.push_back(key);
                    return Some(had);
                }
            }
        }
        let data = Self::data_of(mem, file)?;
        let (rels, at, bbox, pts) = Self::pack(&data.lock().unwrap());
        let packed = Arc::new(Packed { stamp, rels, at, bbox, pts });
        let mut inner = self.inner.lock().unwrap();
        if let Some(had) = inner.geo.remove(&key) {
            inner.geo_points -= had.pts.len() / 3;
            inner.geo_order.retain(|k| *k != key);
        }
        inner.geo_points += packed.pts.len() / 3;
        inner.geo.insert(key.clone(), packed.clone());
        inner.geo_order.push_back(key.clone());
        while inner.geo_points > GEO_MAX {
            let Some(k) = inner.geo_order.front().cloned() else { break };
            if k == key {
                break;
            }
            inner.geo_order.pop_front();
            if let Some(v) = inner.geo.remove(&k) {
                inner.geo_points -= v.pts.len() / 3;
            }
        }
        Some(packed)
    }

    fn day_names(&self, vid: &str) -> Option<(PathBuf, Vec<String>)> {
        let folder = self.file_of(vid, "2000-01-01").parent().unwrap().to_path_buf();
        let mut names: Vec<String> = std::fs::read_dir(&folder).ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".json") && is_day_shape(&n[..n.len() - 5])).collect();
        names.sort();
        names.reverse();
        Some((folder, names))
    }

    /// Clips that passed within `radius` metres of a place, newest first, at most `limit`: each
    /// minute once, and only clips still in the file list. (`day` is the date in the clip's name.)
    pub fn near(&self, vids: &[String], lat: f64, lon: f64, radius: f64, limit: usize) -> Vec<Hit> {
        let mut hits: Vec<Hit> = Vec::new();
        let d_lat = (radius / 111320.0) * 1.05 + 1e-4;
        let d_lon = (radius / (111320.0 * (lat * std::f64::consts::PI / 180.0).cos().max(0.01))) * 1.05 + 1e-4;
        for vid in vids {
            let Some((folder, names)) = self.day_names(vid) else { continue };
            let files = self.ctx.files(vid);
            // (each car looks back until it has enough of its own)
            let before = hits.len();
            for name in names {
                let d = &name[..name.len() - 5];
                let mut found: Vec<Hit> = Vec::new();
                let Some(p) = self.geo_of(vid, d, &folder.join(&name)) else { continue };
                for i in 0..p.rels.len() {
                    if p.bbox[4 * i + 1] < lat - d_lat || p.bbox[4 * i] > lat + d_lat || p.bbox[4 * i + 3] < lon - d_lon || p.bbox[4 * i + 2] > lon + d_lon {
                        continue;
                    }
                    // (deleted clips stay in the index: they are no hits and take no place in the limit)
                    if files.as_ref().is_some_and(|f| !f.contains_key(&p.rels[i])) {
                        continue;
                    }
                    let mut best: Option<(f64, f64)> = None;
                    for j in p.at[i]..p.at[i + 1] {
                        let a = p.pts[3 * j + 1] as f64;
                        let o = p.pts[3 * j + 2] as f64;
                        if (a - lat).abs() > d_lat || (o - lon).abs() > d_lon {
                            continue;
                        }
                        let m = metres(lat, lon, a, o);
                        if m <= radius && best.map_or(true, |b| m < b.1) {
                            best = Some((p.pts[3 * j] as f64, js::js_round(m)));
                        }
                    }
                    // (no position in it: at road speed the car may have passed between two)
                    for j in p.at[i]..p.at[i + 1].saturating_sub(1) {
                        if best.is_some() {
                            break;
                        }
                        let at = |j: usize| (p.pts[3 * j] as f64, (p.pts[3 * j + 1] as f64, p.pts[3 * j + 2] as f64));
                        let ((s0, a), (s1, b)) = (at(j), at(j + 1));
                        if s1 - s0 > PASS_S {
                            continue;
                        }
                        let (m, nearer_b) = passed(lat, lon, a, b);
                        if m <= radius {
                            best = Some((if nearer_b { s1 } else { s0 }, js::js_round(m)));
                        }
                    }
                    if let Some((second, m)) = best {
                        found.push(Hit { vid: vid.clone(), day: d.to_string(), rel: p.rels[i].clone(), second, metres: m });
                    }
                }
                let once = one_a_minute(&found.iter().map(|h| (h.rel.as_str(), 0)).collect::<Vec<_>>());
                hits.extend(found.into_iter().enumerate().filter(|(i, _)| once.contains(i)).map(|(_, h)| h));
                if hits.len() - before >= limit * 2 {
                    break;
                }
            }
        }
        hits.sort_by(|a, b| if a.day == b.day { locale_cmp(&b.rel, &a.rel) } else { locale_cmp(&b.day, &a.day) });
        hits.truncate(limit);
        hits
    }

    /// Read every indexed day into the place search's cache, newest first, a day at a time.
    pub fn warm(&self, vids: &[String], pause_ms: u64) {
        for vid in vids {
            let Some((folder, names)) = self.day_names(vid) else { continue };
            for name in names {
                if self.stopped.load(Ordering::SeqCst) || self.inner.lock().unwrap().geo_points >= GEO_MAX {
                    return;
                }
                while self.ctx.busy() && !self.stopped.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_secs(2));
                }
                self.geo_of(vid, &name[..name.len() - 5], &folder.join(&name));
                if pause_ms > 0 {
                    std::thread::sleep(Duration::from_millis(pause_ms));
                }
            }
        }
    }

    /// A day's clips in numbers (clips with speeds, as they are now).
    pub fn clip_stats(&self, vid: &str, d: &str) -> HashMap<String, Stats> {
        if !is_day_shape(d) {
            return HashMap::new();
        }
        let files = self.ctx.files(vid);
        self.carry_over(vid, files.as_ref());
        let key = key_of(vid, d);
        let file = self.file_of(vid, d);
        let Some((stamp, mem)) = self.stamp_of(&key, &file) else { return HashMap::new() };
        let cached = self.inner.lock().unwrap().stats.get(&key).filter(|(s, _)| *s == stamp).map(|(_, p)| p.clone());
        let per = match cached {
            Some(p) => p,
            None => {
                let data = Self::data_of(mem, &file).unwrap_or_default();
                let mut per = HashMap::new();
                for (rel, e) in data.lock().unwrap().iter() {
                    if let Entry::Raw(v) = e {
                        let Some(a) = v.as_array() else { continue };
                        let st = stats_of(a.get(2).unwrap_or(&Value::Null), a.get(3).unwrap_or(&Value::Null));
                        per.insert(rel.clone(), (js::number(a.first()), js::number(a.get(1)), st));
                    } else {
                        per.insert(rel.clone(), (e.num(0).unwrap_or(f64::NAN), e.num(1).unwrap_or(f64::NAN), e.stats()));
                    }
                }
                Arc::new(per)
            }
        };
        {
            let mut inner = self.inner.lock().unwrap();
            inner.stats.insert(key.clone(), (stamp, per.clone()));
            inner.stats_order.retain(|k| *k != key);
            inner.stats_order.push_back(key);
            if inner.stats.len() > 2000 {
                if let Some(k) = inner.stats_order.pop_front() {
                    inner.stats.remove(&k);
                }
            }
        }
        per.iter().filter_map(|(rel, (s, m, st))| (st.is_some() && now_of(files.as_ref(), rel) == Some((*s, *m))).then(|| (rel.clone(), st.clone().unwrap()))).collect()
    }

    /// How often what is kept of a day changed: with the same file list, what was worked out from
    /// the day's entries holds while this stays the same.
    pub(super) fn version(&self, vid: &str, d: &str, files: &Files) -> u64 {
        self.carry_over(vid, Some(files));
        self.inner.lock().unwrap().ver.get(&key_of(vid, d)).copied().unwrap_or(0)
    }

    /// The measured length in seconds of a day's clips (those with speeds, as they are in `files`):
    /// one entry a second.
    pub(super) fn lengths(&self, vid: &str, d: &str, files: &Files) -> HashMap<String, u32> {
        if !is_day_shape(d) {
            return HashMap::new();
        }
        self.carry_over(vid, Some(files));
        let data = self.load(vid, d);
        let data = data.lock().unwrap();
        let length = |e: &Entry| match e {
            Entry::Clip { speeds, .. } => speeds.as_ref().map_or(0, |s| s.len()),
            Entry::Raw(v) => v.get(2).and_then(Value::as_array).map_or(0, Vec::len),
        };
        data.iter().filter(|(rel, e)| length(e) > 0 && same(e, now_of(Some(files), rel))).map(|(rel, e)| (rel.clone(), length(e) as u32)).collect()
    }

    /// The clips of a day read as they are now, with or without driving data.
    pub fn clips_read(&self, vid: &str, d: &str) -> HashSet<String> {
        if !is_day_shape(d) {
            return HashSet::new();
        }
        let files = self.ctx.files(vid);
        self.carry_over(vid, files.as_ref());
        let data = self.load(vid, d);
        let data = data.lock().unwrap();
        data.iter().filter(|(rel, e)| e.complete() && same(e, now_of(files.as_ref(), rel))).map(|(r, _)| r.clone()).collect()
    }

    /// How far each day is indexed: { day: (clips, indexed) } (front-camera clips).
    pub fn progress(&self, vid: &str, list: &[String]) -> HashMap<String, (u64, u64)> {
        let Some(files) = self.ctx.files(vid) else { return HashMap::new() };
        self.carry_over(vid, Some(&files));
        let by_day = self.fronts_of(vid, &files);
        let mut wanted: Vec<&str> = list.iter().map(String::as_str).collect();
        wanted.sort_unstable();
        wanted.dedup();
        let mut per: HashMap<&str, Vec<(&str, f64, f64)>> = HashMap::new();
        for d in wanted {
            let Some(at) = by_day.get(d) else { continue };
            per.insert(d, at.iter().map(|&i| &files[i as usize]).map(|f| (f.rel.as_str(), f.size as f64, js::js_round(f.mtime_ms))).collect());
        }
        let mut out = HashMap::new();
        for (d, fs) in per {
            let data = self.load(vid, d);
            let data = data.lock().unwrap();
            let indexed = fs.iter().filter(|(rel, s, m)| data.get(*rel).is_some_and(|e| e.num(0) == Some(*s) && e.num(1) == Some(*m) && e.complete())).count();
            out.insert(d.to_string(), (fs.len() as u64, indexed as u64));
        }
        out
    }

    /// The front-camera clips (with bytes) of each day of a file list, by their places in it:
    /// found once per list.
    fn fronts_of(&self, vid: &str, files: &Files) -> Arc<HashMap<String, Vec<u32>>> {
        let mut kept = self.fronts.lock().unwrap();
        if let Some((list, by_day)) = kept.get(vid) {
            if std::ptr::eq(list.as_ptr(), Arc::as_ptr(files)) {
                return by_day.clone();
            }
        }
        let mut by_day: HashMap<String, Vec<u32>> = HashMap::new();
        for (i, f) in files.values().enumerate() {
            if f.kind != Kind::Clip || f.camera.as_deref() != Some("front") || f.size == 0 {
                continue;
            }
            match by_day.get_mut(f.day.as_str()) {
                Some(at) => at.push(i as u32),
                None => {
                    by_day.insert(f.day.to_string(), vec![i as u32]);
                }
            }
        }
        let by_day = Arc::new(by_day);
        kept.insert(vid.to_string(), (Arc::downgrade(files), by_day.clone()));
        by_day
    }

    /// Index one clip now (the viewer asked before the background got there): its speeds.
    pub fn clip(&self, vid: Option<&str>, rel: Option<&str>, real: &Path, size: u64, mtime_ms: f64) -> Value {
        self.clip_until(vid, rel, real, size, mtime_ms, None).unwrap_or(Value::Null)
    }

    /// clip(), or None when a full read was needed and its turn did not come by `until`.
    pub fn clip_until(&self, vid: Option<&str>, rel: Option<&str>, real: &Path, size: u64, mtime_ms: f64, until: Option<Instant>) -> Option<Value> {
        let files = vid.and_then(|v| self.ctx.files(v));
        let f = rel.and_then(|r| files.as_ref().and_then(|fs| fs.get(r)).cloned());
        let late = std::cell::Cell::new(false);
        let slot = || {
            let slot = match until {
                Some(until) => self.full_reads.take_until(until),
                None => Some(self.full_reads.take()),
            };
            late.set(slot.is_none());
            slot
        };
        // (could not be read: no answer, and nothing noted)
        let Some((sp, sum)) = speeds_read_with(real, size, Mode::Short, slot) else { return (!late.get()).then_some(Value::Null) };
        let (Some(vid), Some(rel)) = (vid, rel) else { return Some(sp) };
        self.failed.lock().unwrap().remove(&format!("{vid}/{rel}"));
        let now = self.ctx.files(vid);
        let same = now_of(now.as_ref(), rel) == Some((size as f64, js::js_round(mtime_ms)));
        if let Some(f) = f.filter(|f| same && is_day_shape(&f.day) && f.camera.as_deref() == Some("front")) {
            let data = self.load(vid, &f.day);
            data.lock().unwrap().insert(rel.to_string(), Entry::from_value(json!([size, num(js::js_round(mtime_ms)), sp.clone(), sum])));
            Self::touch(&mut self.inner.lock().unwrap(), &key_of(vid, &f.day));
            if !self.running() {
                self.flush();
            }
        }
        Some(sp)
    }
}

#[cfg(test)]
#[path = "speed_index_tests.rs"]
mod tests;
