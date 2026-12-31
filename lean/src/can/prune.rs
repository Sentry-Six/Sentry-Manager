//! CAN logs live and die with their footage (server/canPrune.js): a log is
//! paired with the footage of its car that covers its minute; logs whose
//! footage was deleted for good, logs older than all of the car's footage,
//! and logs no footage covers after N days are deleted, never while the
//! car's footage cannot be trusted. "No footage covers it" counts only once
//! footage from after the log has been here that long too (`Reached`: before,
//! the car may still be away with its clips), and never while the log fits a
//! clip some hours off (`zone_doubt`: a trip into another time zone). Nor
//! is a log deleted with footage when it looks like the log of a clip kept
//! some hours off (`Elsewhere`). "Older than all footage" goes by the oldest
//! footage of N days ago, and waits again when older footage turns up
//! (`settled_of`: a share may still be filling, its oldest clips last).
//! "Also delete its CAN data" deletes the logs of footage moved to the
//! Recycle Bin at once.
//!
//!   db 'can-keep'         { withFootage, deleteUnlinked, unlinkedDays }
//!   db 'can-dropping'     [[key, log], ...]: logs being deleted whose data may still be in the index
//!   db 'can-prune:<vid>'  { gone: [[from, to, at], ...], reached: [[start, at], ...], oldest: [[start, at], ...], last: { at, removed, ... } }

use super::ctx::{Car, CanCtx};
use super::json::{self, n};
use super::logs::{CanLogs, Row};
use super::trust::CanTrust;
use super::tz;
use crate::viewer::clip_starts::{self, Lates, Measurements, MAX_LATE};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub const CLIP_MS: f64 = 62_000.0;
pub const LOG_MIN_MS: f64 = 60_000.0;
pub const LOG_MAX_MS: f64 = 10.0 * 60_000.0;
pub const MARGIN_MS: f64 = 3_600_000.0;
pub const BATCH: usize = 500;
pub const UNLINKED_DAYS: f64 = 7.0;
const DAY_MS: f64 = 86_400_000.0;
/// trust.json and the index's done.json are written once in so many deletes of a run
const SAVE_EVERY: usize = 50;
const FRESH_MS: f64 = 30.0 * 60_000.0;
const GONE_KEEP_MS: f64 = 7.0 * 86_400_000.0;

fn lower_bound(arr: &[f64], x: f64) -> usize {
    arr.partition_point(|&v| v < x)
}
/// Whether a clip starting in `starts` (sorted) overlaps [from, to).
pub fn overlaps(starts: &[f64], from: f64, to: f64) -> bool {
    let i = lower_bound(starts, from - CLIP_MS + 1.0);
    i < starts.len() && starts[i] < to
}

/// The newest clip start a car kept, and when that was first seen here.
type Reached = (f64, f64);

/// `had` with the newest clip of `starts` noted at `now`, the ones no longer needed left out; and
/// the time the footage had reached `days` days ago (-inf: not known yet). A clip dated after
/// today (a car clock set wrong) does not count.
fn reached_of(had: &[Reached], starts: &[f64], now: f64, days: f64) -> (Vec<Reached>, f64) {
    let wait = days * DAY_MS;
    let mut all: Vec<Reached> = had.iter().copied().filter(|r| r.1 <= now).collect();
    let newest = starts.iter().rev().copied().find(|t| *t <= now + DAY_MS);
    if let Some(t) = newest {
        // (a few notes per wait are enough: one left out only makes it wait a little longer)
        if all.last().is_none_or(|l| t > l.0 && now - l.1 >= wait / 28.0) {
            all.push((t, now));
        }
    }
    let past = all.iter().filter(|r| r.1 <= now - wait).map(|r| r.0).fold(f64::NEG_INFINITY, f64::max);
    all.retain(|r| r.1 > now - wait || r.0 == past);
    (all, past)
}

/// `had` with the car's oldest clip noted at `now`; and the time before which its footage is
/// taken to be gone for good: its oldest clip `days` days ago (-inf: not known yet). An oldest
/// clip older than the one before starts the wait again: older footage is still arriving.
fn settled_of(had: &[Reached], oldest: f64, now: f64, days: f64) -> (Vec<Reached>, f64) {
    let wait = days * DAY_MS;
    let mut all: Vec<Reached> = had.iter().copied().filter(|r| r.1 <= now).collect();
    if all.last().is_some_and(|l| oldest < l.0) {
        all.clear();
    }
    if all.last().is_none_or(|l| oldest > l.0 && now - l.1 >= wait / 28.0) {
        all.push((oldest, now));
    }
    let past = all.iter().filter(|r| r.1 <= now - wait).map(|r| r.0).fold(f64::NEG_INFINITY, f64::max);
    all.retain(|r| r.1 > now - wait || r.0 == past);
    (all, past)
}

/// Logs looked at on each side of one, and how far away at most, by `zone_doubt`.
const NEAR_LOGS: usize = 10;
const NEAR_MS: f64 = DAY_MS;
const HALF_HOUR_MS: f64 = 1_800_000.0;

/// Whether log `i`, which no clip covers, may have its footage under another time zone: clip names
/// are read in the car's one zone, and on a trip into another all of them are hours off. So when
/// most logs around it have no clip either, and moving the clips by some half hours (up to 14
/// hours) covers it and more of the logs around it than now. `linked`: the logs a clip covers.
fn zone_doubt(all: &[Span], linked: &[bool], i: usize, starts: &[f64]) -> bool {
    let s = &all[i];
    let near: Vec<usize> = (i.saturating_sub(NEAR_LOGS)..all.len().min(i + NEAR_LOGS + 1)).filter(|&k| (all[k].from - s.from).abs() <= NEAR_MS).collect();
    let now = near.iter().filter(|&&k| linked[k]).count();
    if now * 2 >= near.len() {
        return false;
    }
    (-28i32..=28).filter(|k| *k != 0).map(|k| k as f64 * HALF_HOUR_MS).any(|by| {
        let fits = |x: &Span| overlaps(starts, x.from - by, x.to - by);
        fits(s) && near.iter().filter(|&&k| fits(&all[k])).count() > now
    })
}

/// Whether a clip that starts at `c` runs over a log (`all`: sorted, as `spans` gives them).
fn has_log(all: &[Span], c: f64) -> bool {
    let i = all.partition_point(|x| x.from < c + CLIP_MS);
    i > 0 && all[i - 1].to > c
}

/// Tells a log of deleted footage from one whose footage is kept some hours off: on a trip into
/// another time zone every clip name is read some hours off, so the clips of one drive can land
/// on the logs of another, whose own clips are still here.
struct Elsewhere<'a> {
    all: &'a [Span],
    kept: &'a [f64],
    /// the kept and the deleted clips, sorted
    clips: Vec<f64>,
    /// per move by some half hours: the clips with no log as they are read that get one by it
    fits: Vec<(f64, Vec<f64>)>,
}
impl<'a> Elsewhere<'a> {
    /// `kept` and `going`: clip starts, sorted.
    fn new(all: &'a [Span], kept: &'a [f64], going: &[f64]) -> Elsewhere<'a> {
        let mut clips: Vec<f64> = Vec::new();
        if let (Some(a), Some(z)) = (all.first(), all.last()) {
            clips.extend(kept.iter().chain(going).copied().filter(|t| *t >= a.from - 2.0 * NEAR_MS && *t <= z.to + 2.0 * NEAR_MS));
        }
        clips.sort_by(f64::total_cmp);
        clips.dedup();
        let loose: Vec<f64> = clips.iter().copied().filter(|t| !has_log(all, *t)).collect();
        let mut fits = Vec::new();
        if !loose.is_empty() {
            for by in (-28i32..=28).filter(|k| *k != 0).map(|k| k as f64 * HALF_HOUR_MS) {
                let f: Vec<f64> = loose.iter().copied().filter(|t| has_log(all, t + by)).collect();
                if !f.is_empty() {
                    fits.push((by, f));
                }
            }
        }
        Elsewhere { all, kept, clips, fits }
    }
    /// The clips that, moved by `by`, run over one of the logs `near`.
    fn over(&self, near: &[usize], by: f64) -> Vec<f64> {
        let starts = &self.clips;
        let mut out = Vec::new();
        let mut next = 0;
        for &k in near {
            next = next.max(lower_bound(starts, self.all[k].from - by - CLIP_MS + 1.0));
            while next < starts.len() && starts[next] < self.all[k].to - by {
                out.push(starts[next]);
                next += 1;
            }
        }
        out
    }
    /// Whether log `i` may be of a kept clip: some move puts a kept clip on it, gives a log to a
    /// clip near it that has none, and leaves at least as many clips with a log as no move. The
    /// clips counted: those on the logs around it, as read and moved, and on from these, the ones
    /// on the logs those take and leave (drive by drive, within a day).
    fn doubt(&self, i: usize) -> bool {
        if self.fits.is_empty() {
            return false;
        }
        let s = &self.all[i];
        let near: Vec<usize> = (i.saturating_sub(NEAR_LOGS)..self.all.len().min(i + NEAR_LOGS + 1)).filter(|&k| (self.all[k].from - s.from).abs() <= NEAR_MS).collect();
        let here = self.over(&near, 0.0);
        self.fits.iter().any(|(by, f)| {
            if !overlaps(self.kept, s.from - by, s.to - by) || f.get(lower_bound(f, s.from - NEAR_MS)).is_none_or(|t| *t > s.from + NEAR_MS) {
                return false;
            }
            let mut clips = here.clone();
            for way in [1.0, -1.0] {
                let mut far = by * way;
                while far.abs() <= NEAR_MS {
                    let more = self.over(&near, far);
                    if more.is_empty() {
                        break;
                    }
                    clips.extend(more);
                    far += by * way;
                }
            }
            clips.sort_by(f64::total_cmp);
            clips.dedup();
            let as_read = clips.iter().filter(|t| has_log(self.all, **t)).count();
            let by_move = clips.iter().filter(|t| has_log(self.all, **t + by)).count();
            by_move > as_read || (by_move == as_read && !here.is_empty())
        })
    }
}

/// The clip starts of the remembered minutes of deleted footage (about one a minute), sorted.
fn gone_clips(gone: &[(f64, f64, f64)]) -> Vec<f64> {
    let mut out = Vec::new();
    for g in gone {
        let mut t = g.0;
        while t <= g.1 - CLIP_MS {
            out.push(t);
            t += LOG_MIN_MS;
        }
    }
    out.sort_by(f64::total_cmp);
    out.dedup();
    out
}

pub struct Span {
    pub row: Row,
    pub from: f64,
    pub to: f64,
}

/// Each log's [from, to): its start, to the next log of its key; the newest, to the end its
/// own sidecar gives (one to ten minutes either way: a bridge clock set wrong moves it no
/// further).
pub fn spans(rows: &[Row]) -> Vec<Span> {
    let mut sorted: Vec<Row> = rows.to_vec();
    sorted.sort_by(|a, b| a.started_at_ms.cmp(&b.started_at_ms).then(a.seq.cmp(&b.seq)));
    let mut out = Vec::with_capacity(sorted.len());
    for i in 0..sorted.len() {
        let r = &sorted[i];
        let next = sorted[i + 1..].iter().find(|x| x.started_at_ms > r.started_at_ms);
        let len = match next {
            Some(nx) => LOG_MAX_MS.min(LOG_MIN_MS.max((nx.started_at_ms - r.started_at_ms) as f64)),
            None => LOG_MAX_MS.min(LOG_MIN_MS.max(r.side.as_ref().and_then(|x| x.end).map_or(0.0, |e| e - r.started_at_ms as f64))),
        };
        out.push(Span { row: r.clone(), from: r.started_at_ms as f64, to: r.started_at_ms as f64 + len });
    }
    out
}

/// A clip name's wall clock and its car's zone.
fn wall_of<'a>(v: &'a Car, name: &str) -> Option<([i64; 6], &'a str)> {
    let ts = super::search::ts_from(name)?;
    let num = |a: usize, z: usize| ts[a..z].parse::<i64>().unwrap();
    let zone = if v.timezone.is_empty() { "UTC" } else { v.timezone.as_str() };
    Some(([num(0, 4), num(5, 7), num(8, 10), num(11, 13), num(14, 16), num(17, 19)], zone))
}
/// A clip name's start in UTC ms in the car's zone (canStartOf), or None.
pub fn start_of(v: &Car, name: &str) -> Option<f64> {
    let ([y, mo, d, h, mi, s], zone) = wall_of(v, name)?;
    Some(tz::zoned_to_utc(y, mo, d, h, mi, s, zone) as f64)
}
/// start_of, and the other time of that name in the hour that comes twice when the clocks go back.
pub fn starts_of(v: &Car, name: &str) -> Option<(f64, Option<f64>)> {
    let ([y, mo, d, h, mi, s], zone) = wall_of(v, name)?;
    let (one, other) = tz::zoned_to_utc_both(y, mo, d, h, mi, s, zone);
    Some((one as f64, other.map(|t| t as f64)))
}
fn clip_start(v: &Car, rel: &str) -> Option<f64> {
    start_of(v, rel.rsplit('/').next().unwrap_or(rel))
}

/// Read the viewer's measured times once per day, without opening any clips. Standalone CAN
/// contexts without a viewer supply their own offsets and have no index version to check.
struct Timing<'a> {
    ctx: &'a dyn CanCtx,
    car: &'a Car,
    index: Option<Lates>,
    offsets: Vec<(String, Option<u32>)>,
}

enum Seen {
    Index(Measurements),
    Offsets(Vec<(String, Option<u32>)>),
}

impl<'a> Timing<'a> {
    fn new(ctx: &'a dyn CanCtx, car: &'a Car) -> Self {
        Self { ctx, car, index: clip_starts::lates(&car.id), offsets: Vec::new() }
    }

    fn unchanged(&self, seen: &Seen) -> bool {
        match (&self.index, seen) {
            (Some(index), Seen::Index(days)) => index.unchanged(days),
            (None, Seen::Offsets(before)) => {
                let rels: Vec<_> = before.iter().map(|(r, _)| r.as_str()).collect();
                self.ctx.lates(&self.car.id, &rels).into_iter().eq(before.iter().map(|(_, l)| *l))
            }
            _ => false,
        }
    }

    fn seen(&mut self) -> Arc<Seen> {
        Arc::new(match &self.index {
            Some(index) => Seen::Index(index.measurements()),
            None => Seen::Offsets(std::mem::take(&mut self.offsets)),
        })
    }

    /// Cover the name AND the earlier start, for both occurrences of a repeated hour. The
    /// two 62-second spans cover every possible correction while the measurement is missing.
    /// What is asked to be deleted still goes by clip_start alone.
    fn stay_starts(&mut self, rel: &str) -> impl Iterator<Item = f64> {
        let (one, other) = starts_of(self.car, rel.rsplit('/').next().unwrap_or(rel)).map_or((None, None), |(a, b)| (Some(a), b));
        let late = match &self.index {
            Some(index) => index.offset(rel),
            None => {
                let late = self.ctx.lates(&self.car.id, &[rel]).into_iter().next().flatten();
                self.offsets.push((rel.to_string(), late));
                late
            }
        };
        let by = late.unwrap_or_else(|| {
            if crate::footage::classify(rel).is_some_and(|f| f.typ == "RecentClips" && f.camera.is_some()) { MAX_LATE } else { 0 }
        });
        [one, other].into_iter().flatten().flat_map(move |t| std::iter::once(t).chain((by > 0).then_some(t - by as f64 * 1000.0)))
    }
}
fn is_mp4(rel: &str) -> bool {
    rel.to_ascii_lowercase().ends_with(".mp4")
}

#[derive(Debug, Clone, Copy)]
pub struct Keep {
    pub with_footage: bool,
    pub delete_unlinked: bool,
    pub unlinked_days: f64,
}

pub struct Plan {
    todo: Vec<(String, String, f64, f64, &'static str)>,
    pending: usize,
    held: Vec<(f64, f64)>,
    oldest: f64,
    reached: Vec<Reached>,
    settled: Vec<Reached>,
}

pub struct CanPrune {
    pub ctx: Arc<dyn CanCtx>,
    pub logs: Arc<CanLogs>,
    pub trust: Arc<CanTrust>,
    /// the log's data taken out of the index (and the sync told); `dropped` follows
    pub drop: Box<dyn Fn(&str, &str) + Send + Sync>,
    /// the index's note of the logs dropped so far written (once for many)
    pub dropped: Box<dyn Fn() + Send + Sync>,
    pub on_change: Box<dyn Fn(&str) + Send + Sync>,
    /// the car's Sentry USB still holds footage it has not copied (its status file)
    pub usb_waits: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pub now: Box<dyn Fn() -> f64 + Send + Sync>,
    pub batch: usize,
    pub fresh_ms: f64,
    pub soon_ms: f64,
    running: Mutex<HashMap<String, bool>>,
    timers: Mutex<HashMap<String, f64>>,
    /// the start of each car's oldest clip on the share (see `oldest_kept`), with the scan's
    /// generation and time zone it was worked out for
    oldest: Mutex<HashMap<String, ((u64, String), Option<f64>, Arc<Seen>)>>,
    /// every clip start each car keeps (see `kept_starts`), with the scan's generation, time
    /// zone, Recycle Bin and protected clips it was worked out for
    kept: Mutex<HashMap<String, (KeptSig, Arc<Vec<f64>>, Arc<Seen>)>>,
    /// held across every read-modify-write of 'can-dropping'
    dropping: Mutex<()>,
}

type KeptSig = (u64, String, Vec<String>, Vec<String>);

impl CanPrune {
    pub fn new(ctx: Arc<dyn CanCtx>, logs: Arc<CanLogs>, trust: Arc<CanTrust>, drop: Box<dyn Fn(&str, &str) + Send + Sync>, on_change: Box<dyn Fn(&str) + Send + Sync>) -> CanPrune {
        CanPrune { ctx, logs, trust, drop, dropped: Box::new(|| {}), on_change, usb_waits: Box::new(|_| false), now: Box::new(super::util::now_ms), batch: BATCH, fresh_ms: FRESH_MS, soon_ms: 30_000.0, running: Mutex::new(HashMap::new()), timers: Mutex::new(HashMap::new()), oldest: Mutex::new(HashMap::new()), kept: Mutex::new(HashMap::new()), dropping: Mutex::new(()) }
    }

    /// The logs noted in 'can-dropping'.
    fn dropping_now(&self) -> Result<Vec<(String, String)>, String> {
        let v = self.ctx.setting("can-dropping")?.unwrap_or(Value::Null);
        let text = |v: &Value, i: usize| v.get(i).and_then(|x| x.as_str()).map(String::from);
        Ok(v.as_array().map(|a| a.iter().filter_map(|x| Some((text(x, 0)?, text(x, 1)?))).collect()).unwrap_or_default())
    }
    fn note_dropping(&self, change: impl FnOnce(&mut Vec<(String, String)>)) {
        let _g = self.dropping.lock().unwrap();
        let kept = self.dropping_now().and_then(|mut list| {
            change(&mut list);
            self.ctx.set_setting("can-dropping", Value::Array(list.iter().map(|(k, nm)| json!([k, nm])).collect()))
        });
        if let Err(e) = kept {
            self.ctx.log("warn", &format!("CAN logs: the logs being deleted were not noted: {e}"));
        }
    }

    /// These logs' data taken out of the index; their files are deleted already.
    fn drop_all(&self, logs: &[(String, String)]) {
        for (i, (key, name)) in logs.iter().enumerate() {
            (self.drop)(key, name);
            if (i + 1) % SAVE_EVERY == 0 {
                (self.dropped)();
            }
        }
        if !logs.is_empty() {
            (self.dropped)();
        }
    }

    /// At start: the index data of logs whose files were deleted just before the server stopped
    /// (see `with_footage`). A log noted there whose file is still here was not deleted: it stays.
    pub fn finish_drops(&self) {
        let noted = match self.dropping_now() {
            Ok(l) => l,
            Err(e) => {
                self.ctx.log("warn", &format!("CAN logs: what a restart left to tidy could not be read: {e}"));
                return;
            }
        };
        if noted.is_empty() {
            return;
        }
        let gone: Vec<(String, String)> = noted.iter().filter(|(_, name)| self.logs.size_of(name).is_none()).cloned().collect();
        self.drop_all(&gone);
        let noted: HashSet<(String, String)> = noted.into_iter().collect();
        self.note_dropping(|l| l.retain(|x| !noted.contains(x)));
    }

    // (a setting that cannot be read is an error here: nothing is deleted, nor written over, on a guess)
    /// The keys mapped to a car in the Nerd settings (keysOf).
    pub fn keys_of(&self, vid: &str) -> Result<Vec<String>, String> {
        let map = self.ctx.setting("can-vehicles")?.filter(|v| json::truthy(Some(v))).unwrap_or(json!({}));
        let Value::Object(m) = map else { return Ok(Vec::new()) };
        Ok(json::ordered_keys(&m).into_iter().filter(|k| m[*k].as_str() == Some(vid)).cloned().collect())
    }

    pub fn settings(&self) -> Result<Keep, String> {
        let mut k = Keep { with_footage: true, delete_unlinked: true, unlinked_days: UNLINKED_DAYS };
        if let Some(Value::Object(m)) = self.ctx.setting("can-keep")?.filter(|v| json::truthy(Some(v))) {
            if let Some(v) = m.get("withFootage") {
                k.with_footage = json::truthy(Some(v));
            }
            if let Some(v) = m.get("deleteUnlinked") {
                k.delete_unlinked = json::truthy(Some(v));
            }
            if let Some(v) = m.get("unlinkedDays") {
                k.unlinked_days = v.as_f64().unwrap_or(f64::NAN);
            }
        }
        Ok(k)
    }
    fn settings_json(&self) -> Result<Map<String, Value>, String> {
        let mut o = Map::new();
        o.insert("withFootage".into(), json!(true));
        o.insert("deleteUnlinked".into(), json!(true));
        o.insert("unlinkedDays".into(), json!(7));
        if let Some(Value::Object(m)) = self.ctx.setting("can-keep")?.filter(|v| json::truthy(Some(v))) {
            for (k, v) in m {
                o.insert(k, v);
            }
        }
        Ok(o)
    }
    fn any_on(c: &Keep) -> bool {
        c.with_footage || c.delete_unlinked
    }
    fn load_state(&self, vid: &str) -> Result<Map<String, Value>, String> {
        let mut o = Map::new();
        o.insert("gone".into(), json!([]));
        o.insert("last".into(), Value::Null);
        if let Some(Value::Object(m)) = self.ctx.setting(&format!("can-prune:{}", vid))?.filter(|v| json::truthy(Some(v))) {
            for (k, v) in m {
                o.insert(k, v);
            }
        }
        Ok(o)
    }
    fn gone_of(st: &Map<String, Value>) -> Vec<(f64, f64, f64)> {
        st.get("gone").and_then(|g| g.as_array()).map(|a| a.iter().filter_map(|g| g.as_array().map(|x| (x.first().and_then(|v| v.as_f64()).unwrap_or(f64::NAN), x.get(1).and_then(|v| v.as_f64()).unwrap_or(f64::NAN), x.get(2).and_then(|v| v.as_f64()).unwrap_or(f64::NAN)))).collect()).unwrap_or_default()
    }
    /// The notes kept as "reached" or "oldest".
    fn notes_in(st: &Map<String, Value>, key: &str) -> Vec<Reached> {
        st.get(key).and_then(|g| g.as_array()).map(|a| a.iter().filter_map(|r| Some((r.get(0)?.as_f64()?, r.get(1)?.as_f64()?))).collect()).unwrap_or_default()
    }
    fn gone_value(g: &[(f64, f64, f64)]) -> Value {
        Value::Array(g.iter().map(|x| json!([n(x.0), n(x.1), n(x.2)])).collect())
    }

    fn footage_of(&self, v: &Car) -> Result<Vec<f64>, String> {
        let mut set: HashSet<i64> = HashSet::new();
        let mut timing = Timing::new(&*self.ctx, v);
        let mut add = |rel: &str| set.extend(timing.stay_starts(rel).map(|t| t as i64));
        if let Some(s) = self.ctx.scan_of(&v.id) {
            for f in s.files.iter().filter(|f| f.kind == "clip") {
                add(&f.rel);
            }
        }
        // (the Recycle Bin and protected clips are footage too: unreadable, they are an error, never none)
        for rel in self.ctx.bin_rels(&v.id)?.iter().filter(|r| is_mp4(r)) {
            add(rel);
        }
        for rel in self.ctx.protected_rels(&v.id)?.iter().filter(|r| is_mp4(r)) {
            add(rel);
        }
        let mut out: Vec<f64> = set.into_iter().map(|x| x as f64).collect();
        out.sort_by(|a, b| a.partial_cmp(b).unwrap());
        Ok(out)
    }

    /// Why this car's footage cannot be trusted right now (None: it can).
    fn untrusted(&self, v: &Car) -> Option<String> {
        // (its clip names would be read as UTC, hours off)
        if !v.timezone.is_empty() && !tz::known(&v.timezone) {
            return Some(format!("the car's time zone \"{}\" is not known", super::util::utf16_slice(&v.timezone, 64)));
        }
        if !self.ctx.share_healthy(&v.id) {
            return Some("the share is not reachable".into());
        }
        let Some(s) = self.ctx.scan_head(&v.id).filter(|s| s.scanned) else { return Some("the footage has not been scanned yet".into()) };
        if s.scanning {
            return Some("a scan is running".into());
        }
        if let Some(e) = s.last_error.filter(|e| !e.is_empty()) {
            return Some(format!("the last scan failed ({})", super::util::utf16_slice(&e, 120)));
        }
        if s.error_count > 0 {
            return Some(format!("{} folder(s) or file(s) could not be read in the last scan", s.error_count));
        }
        None
    }

    fn car_of_key(&self, key: &str) -> Result<Option<Car>, String> {
        let mut found = None;
        for v in self.ctx.vehicles() {
            if self.keys_of(&v.id)?.iter().any(|k| k == key) {
                found = Some(v);
                break;
            }
        }
        Ok(found)
    }

    /// The oldest footage this car keeps, for the logs deleted here (see CanLogs::kept): its
    /// clips on the share (the footage index) and its protected clips. Not the Recycle Bin:
    /// footage moved there is deleted for the owner, and "Also delete its CAN data" deletes its
    /// logs with it (counting the bin would ask the bridge for them again at once). Unknown
    /// while its footage cannot be trusted (the rules that delete logs wait then too) or read.
    /// The share's part is worked out once per scan result (its generation, new whenever the
    /// file list is) and time zone, so a status call never copies the file list; the
    /// protected clips are read each time (a protect or unprotect changes no scan).
    pub fn oldest_kept(&self, v: &Car) -> super::logs::Kept {
        use super::logs::Kept;
        if self.untrusted(v).is_some() {
            return Kept::Unknown;
        }
        let Ok(protected) = self.ctx.protected_rels(&v.id) else { return Kept::Unknown };
        let Some(generation) = self.ctx.scan_generation(&v.id) else { return Kept::Unknown };
        let sig = (generation, v.timezone.clone());
        let mut timing = Timing::new(&*self.ctx, v);
        let cached = self.oldest.lock().unwrap().get(&v.id).filter(|c| c.0 == sig).map(|c| (c.1, c.2.clone()));
        let share = match cached {
            Some((o, seen)) if timing.unchanged(&seen) => o,
            _ => {
                let Some(s) = self.ctx.scan_of(&v.id) else { return Kept::Unknown };
                let o = s.files.iter().filter(|f| f.kind == "clip").flat_map(|f| timing.stay_starts(&f.rel)).reduce(f64::min);
                // (keyed by the generation of the scan read, not the one asked before it)
                self.oldest.lock().unwrap().insert(v.id.clone(), ((s.generation, v.timezone.clone()), o, timing.seen()));
                o
            }
        };
        let own = protected.iter().filter(|r| is_mp4(r)).flat_map(|rel| timing.stay_starts(rel)).chain(share).reduce(f64::min);
        own.map_or(Kept::Nothing, Kept::Since)
    }

    /// Every clip start this car keeps, sorted: its clips on the share, in the Recycle Bin and
    /// protected, what the rules link logs to (see `plan`). None while its footage cannot be
    /// trusted or read.
    /// Worked out again only when the scan result (its generation), the time zone, the Recycle
    /// Bin, the protected clips or the measured times change.
    pub fn kept_starts(&self, v: &Car) -> Option<Arc<Vec<f64>>> {
        if self.untrusted(v).is_some() {
            return None;
        }
        self.starts_of(v).ok()
    }

    fn starts_of(&self, v: &Car) -> Result<Arc<Vec<f64>>, String> {
        let mut bin: Vec<String> = self.ctx.bin_rels(&v.id)?.into_iter().filter(|r| is_mp4(r)).collect();
        let mut protected: Vec<String> = self.ctx.protected_rels(&v.id)?.into_iter().filter(|r| is_mp4(r)).collect();
        // (sorted: the protected clips come from a set, in another order each time they are read)
        bin.sort_unstable();
        protected.sort_unstable();
        let generation = self.ctx.scan_generation(&v.id).ok_or("no scan")?;
        let sig: KeptSig = (generation, v.timezone.clone(), bin, protected);
        let mut timing = Timing::new(&*self.ctx, v);
        let cached = self.kept.lock().unwrap().get(&v.id).filter(|c| c.0 == sig).map(|c| (c.1.clone(), c.2.clone()));
        if let Some((starts, seen)) = cached {
            if timing.unchanged(&seen) {
                return Ok(starts);
            }
        }
        let s = self.ctx.scan_of(&v.id).ok_or("no scan")?;
        let rels = s.files.iter().filter(|f| f.kind == "clip").map(|f| &f.rel).chain(&sig.2).chain(&sig.3);
        let set: HashSet<i64> = rels.flat_map(|rel| timing.stay_starts(rel)).map(|t| t as i64).collect();
        let mut out: Vec<f64> = set.into_iter().map(|x| x as f64).collect();
        out.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let out = Arc::new(out);
        // (keyed by the generation of the scan read, not the one asked before it)
        let sig = (s.generation, sig.1, sig.2, sig.3);
        self.kept.lock().unwrap().insert(v.id.clone(), (sig, out.clone(), timing.seen()));
        Ok(out)
    }

    /// pairing(key): name -> 'paired' | 'none' for one key's logs, or None (not mapped, or its car
    /// not scanned yet); an error when what it needs cannot be read (GET /api/can/files answers it).
    pub fn pairing(&self, key: &str) -> Result<Option<HashMap<String, &'static str>>, String> {
        let Some(v) = self.car_of_key(key)? else { return Ok(None) };
        if !self.ctx.scan_head(&v.id).is_some_and(|s| s.scanned) {
            return Ok(None);
        }
        let starts = self.starts_of(&v)?;
        Ok(Some(spans(&self.logs.rows_of(key)).into_iter().map(|s| (s.row.name.clone(), if overlaps(&starts, s.from, s.to) { "paired" } else { "none" })).collect()))
    }

    fn pending_log(&self, key: &str, name: &str) -> bool {
        let rec = self.trust.record(key, name);
        let side = self.logs.state_of(&format!("{}.json", name)).map(|s| s.0).unwrap_or_else(|_| "partial".into());
        rec.is_none() || rec.as_ref().and_then(|r| r.get("status")).and_then(|s| s.as_str()) == Some("waiting") || side == "partial"
    }

    /// deleteWith: "Also delete its CAN data" (dryRun: only counted). The footage moved already:
    /// settings that cannot be read are logged and are its answer's `skip`.
    pub fn delete_with(&self, vid: &str, rels: &[String], until: Option<f64>, by: &str, dry_run: bool) -> Value {
        let Some(v) = self.ctx.vehicle(vid) else { return json!({ "removed": 0, "kept": 0, "pending": 0, "skip": "no such car" }) };
        self.with_footage(&v, rels, until, by, dry_run).unwrap_or_else(|e| {
            if !dry_run {
                self.ctx.log("warn", &format!("CAN logs of {} not deleted with its footage: the settings could not be read: {e}", v.name));
            }
            let why = "the CAN settings could not be read";
            if dry_run { json!({ "logs": 0, "kept": 0, "skip": why }) } else { json!({ "removed": 0, "kept": 0, "pending": 0, "skip": why }) }
        })
    }

    /// The dry run a Recycle Bin preview shows ({ logs, kept[, skip] }); an error when the settings
    /// it needs cannot be read (the preview answers 500, not a count without them).
    pub fn preview_with(&self, vid: &str, rels: &[String], until: Option<f64>) -> Result<Value, String> {
        let Some(v) = self.ctx.vehicle(vid) else { return Ok(json!({ "removed": 0, "kept": 0, "pending": 0, "skip": "no such car" })) };
        self.with_footage(&v, rels, until, "", true)
    }

    fn with_footage(&self, v: &Car, rels: &[String], until: Option<f64>, by: &str, dry_run: bool) -> Result<Value, String> {
        let vid = v.id.as_str();
        let keys = self.keys_of(vid)?;
        if keys.is_empty() {
            return Ok(json!({ "removed": 0, "kept": 0, "pending": 0, "skip": "no CAN Bridge key is mapped to this car" }));
        }
        let limit = until.filter(|x| x.is_finite());
        let going: HashSet<&String> = rels.iter().collect();
        let mut asked: Vec<f64> = rels.iter().filter_map(|r| clip_start(v, r)).map(|t| t as i64).collect::<HashSet<_>>().into_iter().map(|t| t as f64).collect();
        asked.sort_by(|a, b| a.partial_cmp(b).unwrap());
        if asked.is_empty() && limit.is_none() {
            return Ok(if dry_run { json!({ "logs": 0, "kept": 0 }) } else { json!({ "removed": 0, "kept": 0, "pending": 0 }) });
        }
        let mut result = Ok(Value::Null);
        // the logs to delete, and those of them deleted
        let mut todo: Vec<(String, String)> = Vec::new();
        let mut gone: Vec<(String, String)> = Vec::new();
        self.ctx.with_bin_lock(vid, &mut || {
            if let Some(why) = self.untrusted(v) {
                if !dry_run {
                    self.ctx.log("warn", &format!("CAN logs of {} not deleted with its footage: {}", v.name, why));
                }
                result = Ok(if dry_run { json!({ "logs": 0, "kept": 0, "skip": why }) } else { json!({ "removed": 0, "kept": 0, "pending": 0, "skip": why }) });
                return;
            }
            let mut stay: HashSet<i64> = HashSet::new();
            let mut timing = Timing::new(&*self.ctx, v);
            if let Some(s) = self.ctx.scan_of(vid) {
                for f in s.files.iter().filter(|f| f.kind == "clip" && !going.contains(&f.rel)) {
                    stay.extend(timing.stay_starts(&f.rel).map(|t| t as i64));
                }
            }
            let protected = match self.ctx.protected_rels(vid) {
                Ok(p) => p,
                Err(e) => {
                    result = Err(e);
                    return;
                }
            };
            for rel in protected.iter().filter(|r| is_mp4(r)) {
                stay.extend(timing.stay_starts(rel).map(|t| t as i64));
            }
            let mut stays: Vec<f64> = stay.into_iter().map(|x| x as f64).collect();
            stays.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let (mut kept, mut pending, mut logs) = (0, 0, 0);
            for key in &keys {
                let all = spans(&self.logs.rows_of(key));
                let elsewhere = Elsewhere::new(&all, &stays, &asked);
                for (i, s) in all.iter().enumerate() {
                    let wanted = limit.is_some_and(|l| s.to <= l) || overlaps(&asked, s.from, s.to);
                    if !wanted {
                        continue;
                    }
                    if overlaps(&stays, s.from, s.to) || elsewhere.doubt(i) {
                        kept += 1;
                        continue;
                    }
                    if dry_run {
                        logs += 1;
                        continue;
                    }
                    if self.pending_log(key, &s.row.name) {
                        pending += 1;
                        continue;
                    }
                    todo.push((key.clone(), s.row.name.clone()));
                }
            }
            if dry_run {
                result = Ok(json!({ "logs": logs, "kept": kept }));
                return;
            }
            // (noted before the first is deleted: stopped before their data is out of the index
            // too, the next start finishes it, see `finish_drops`)
            if !todo.is_empty() {
                self.note_dropping(|l| l.extend(todo.iter().cloned()));
            }
            let burying = self.trust.burying();
            for (key, name) in &todo {
                // (with its tombstone: see CanLogs::delete_log)
                if let Err(e) = self.logs.delete_log(name, "with-footage") {
                    if e.status != 404 {
                        self.ctx.log("warn", &format!("CAN log {}: not deleted: {}", name, e.message));
                        continue;
                    }
                    // (already gone: not deleted on purpose here, see CanTrust::lost)
                    self.trust.lost(key, name);
                }
                gone.push((key.clone(), name.clone()));
                if gone.len() % SAVE_EVERY == 0 {
                    burying.save();
                }
            }
            drop(burying);
            let removed = gone.len();
            if removed > 0 {
                self.ctx.log("info", &format!("CAN logs: removed {} with footage moved to the Recycle Bin (car {})", removed, v.name));
                self.ctx.audit(
                    "info",
                    &format!(
                        "CAN logs deleted with footage moved to the Recycle Bin (car {}): {}, {}{}{}{}",
                        v.name,
                        removed,
                        gone[0].1,
                        if removed > 1 { format!(" to {}", gone[removed - 1].1) } else { String::new() },
                        limit.map(|l| format!(", every log through {}", tz::iso(l as i64 - 1))).unwrap_or_default(),
                        if by.is_empty() { String::new() } else { format!(": {}", by) }
                    ),
                );
            }
            result = Ok(json!({ "removed": removed, "kept": kept, "pending": pending }));
        });
        // (out of the index once the lock is free: for each log it goes through its half hour of
        // minute files, and a Protect or Restore of this car waited for all of it)
        self.drop_all(&gone);
        if !todo.is_empty() {
            let mine: HashSet<(String, String)> = todo.into_iter().collect();
            self.note_dropping(|l| l.retain(|x| !mine.contains(x)));
        }
        if !gone.is_empty() {
            (self.on_change)(vid);
        }
        result
    }

    /// footageGone: footage deleted for good; its minutes are remembered and the car looked at soon.
    pub fn footage_gone(&self, vid: &str, rels: &[String]) {
        let Some(v) = self.ctx.vehicle(vid) else { return };
        let mut st = match self.load_state(vid) {
            Ok(st) => st,
            Err(e) => {
                // (its logs stay until another rule takes them)
                self.ctx.log("warn", &format!("CAN logs of {}: footage deleted for good was not noted: {e}", v.name));
                return;
            }
        };
        let at = (self.now)();
        let mut starts: Vec<f64> = rels.iter().filter_map(|r| clip_start(&v, r)).map(|t| t as i64).collect::<HashSet<_>>().into_iter().map(|t| t as f64).collect();
        starts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut gone = Self::gone_of(&st);
        for t in starts {
            match gone.last_mut() {
                Some(last) if last.2 == at && t <= last.1 => last.1 = last.1.max(t + CLIP_MS),
                _ => gone.push((t, t + CLIP_MS, at)),
            }
        }
        if gone.len() > 50_000 {
            gone = gone[gone.len() - 50_000..].to_vec();
        }
        st.insert("gone".into(), Self::gone_value(&gone));
        if let Err(e) = self.ctx.set_setting(&format!("can-prune:{}", vid), Value::Object(st)) {
            self.ctx.log("warn", &format!("CAN logs of {}: footage deleted for good was not noted: {e}", v.name));
        }
        self.soon(vid, self.soon_ms);
    }

    /// soon(vid, ms): a run of this car after ms (a later call moves it).
    pub fn soon(&self, vid: &str, ms: f64) {
        self.timers.lock().unwrap().insert(vid.to_string(), (self.now)() + ms);
    }

    /// The timers that are due run now (called every second by the area's ticker).
    pub fn tick(&self) {
        let now = (self.now)();
        let due: Vec<String> = {
            let mut t = self.timers.lock().unwrap();
            let d: Vec<String> = t.iter().filter(|(_, at)| **at <= now).map(|(k, _)| k.clone()).collect();
            for k in &d {
                t.remove(k);
            }
            d
        };
        for vid in due {
            self.check(&vid);
        }
    }

    fn plan(&self, v: &Car, gone_in: &[(f64, f64, f64)], reached_in: &[Reached], settled_in: &[Reached], cfg: &Keep) -> Result<Plan, String> {
        let keys = self.keys_of(&v.id).map_err(|e| format!("the CAN settings could not be read ({e})"))?;
        if keys.is_empty() {
            return Err("no CAN Bridge key is mapped to this car".into());
        }
        let mut why = self.untrusted(v);
        if why.is_none() || why.as_deref() == Some("the footage has not been scanned yet") {
            let s = self.ctx.scan_of(&v.id);
            let fresh = s.as_ref().is_some_and(|s| s.scanned && (self.now)() - s.scanned_at.unwrap_or(0.0) < self.fresh_ms);
            if !fresh {
                if let Err(e) = self.ctx.rescan(&v.id) {
                    return Err(format!("the footage could not be scanned ({})", e));
                }
                why = self.untrusted(v);
            }
        }
        if let Some(w) = why {
            return Err(w);
        }
        let mut out: Option<Result<Plan, String>> = None;
        self.ctx.with_bin_lock(&v.id, &mut || {
            if let Some(again) = self.untrusted(v) {
                out = Some(Err(again));
                return;
            }
            let starts = match self.footage_of(v) {
                Ok(s) => s,
                Err(e) => {
                    out = Some(Err(format!("the Recycle Bin or the protected clips could not be read ({e})")));
                    return;
                }
            };
            if starts.is_empty() {
                out = Some(Err("the car has no footage at all (a share outage looks the same): nothing is deleted".into()));
                return;
            }
            let oldest = starts[0];
            let mut gone = gone_in.to_vec();
            gone.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            let gone_starts: Vec<f64> = gone.iter().map(|g| g.0).collect();
            let mut max_end: Vec<f64> = Vec::new();
            for (i, g) in gone.iter().enumerate() {
                max_end.push(g.1.max(if i > 0 { max_end[i - 1] } else { f64::NEG_INFINITY }));
            }
            let in_gone = |from: f64, to: f64| {
                let i = lower_bound(&gone_starts, to);
                i > 0 && max_end[i - 1] > from
            };
            let now = (self.now)();
            let unlinked_before = now - cfg.unlinked_days * DAY_MS;
            let (reached, reached_to) = reached_of(reached_in, &starts, now, cfg.unlinked_days);
            let (settled, settled_to) = settled_of(settled_in, oldest, now, cfg.unlinked_days);
            let usb_waits = (self.usb_waits)(&v.id);
            let going = gone_clips(&gone);
            let mut todo = Vec::new();
            for key in &keys {
                let all = spans(&self.logs.rows_of(key));
                let linked: Vec<bool> = all.iter().map(|s| overlaps(&starts, s.from, s.to)).collect();
                let mut elsewhere: Option<Elsewhere> = None;
                for (i, s) in all.iter().enumerate() {
                    if linked[i] {
                        continue;
                    }
                    let gone_here = cfg.with_footage && in_gone(s.from, s.to) && !elsewhere.get_or_insert_with(|| Elsewhere::new(&all, &starts, &going)).doubt(i);
                    let old = cfg.with_footage && !usb_waits && s.to < oldest.min(settled_to) - MARGIN_MS;
                    // (its clips may still come while the car is away, or only old footage is here:
                    // footage of a day or more after it must have been here that long too)
                    let waited = || cfg.delete_unlinked && !usb_waits && s.to.max(s.row.mtime_ms) < unlinked_before && s.to + DAY_MS < reached_to;
                    if !gone_here && !old && !(waited() && !zone_doubt(&all, &linked, i, &starts)) {
                        continue;
                    }
                    todo.push((key.clone(), s.row.name.clone(), s.from, s.to, if gone_here { "footage" } else if old { "old" } else { "unlinked" }));
                }
            }
            let mut keep = Vec::new();
            let mut pending = 0;
            let mut held = Vec::new();
            for t in todo {
                if self.pending_log(&t.0, &t.1) {
                    pending += 1;
                    if t.4 == "footage" {
                        held.push((t.2, t.3));
                    }
                    continue;
                }
                keep.push(t);
            }
            out = Some(Ok(Plan { todo: keep, pending, held, oldest, reached, settled }));
        });
        out.unwrap_or_else(|| Err("locked".into()))
    }

    fn done(&self, vid: &str, last: Map<String, Value>) -> Value {
        let mut l = Map::new();
        l.insert("at".into(), n((self.now)()));
        for (k, v) in last {
            l.insert(k, v);
        }
        // (the last run is a note for the Nerd settings: one that was not kept is logged)
        let kept = self.load_state(vid).and_then(|mut s| {
            s.insert("last".into(), Value::Object(l.clone()));
            self.ctx.set_setting(&format!("can-prune:{}", vid), Value::Object(s))
        });
        if let Err(e) = kept {
            self.ctx.log("warn", &format!("CAN logs of {vid}: the last run was not noted: {e}"));
        }
        (self.on_change)(vid);
        Value::Object(l)
    }

    fn run(&self, vid: &str) -> Option<Value> {
        let v = self.ctx.vehicle(vid)?;
        let (st, cfg) = match (self.load_state(vid), self.settings()) {
            (Ok(st), Ok(cfg)) => (st, cfg),
            (Err(e), _) | (_, Err(e)) => {
                // (looked at again on the next run)
                self.ctx.log("warn", &format!("CAN logs of {}: not looked at now, the settings could not be read: {e}", v.name));
                return Some(json!({ "removed": 0, "skip": "the settings could not be read" }));
            }
        };
        let skip = |why: &str| {
            let mut m = Map::new();
            m.insert("removed".into(), json!(0));
            m.insert("skip".into(), json!(why));
            m
        };
        if !Self::any_on(&cfg) {
            return Some(self.done(vid, skip("turned off")));
        }
        let gone = Self::gone_of(&st);
        let p = match self.plan(&v, &gone, &Self::notes_in(&st, "reached"), &Self::notes_in(&st, "oldest"), &cfg) {
            Ok(p) => p,
            Err(why) => {
                if !gone.is_empty() {
                    self.ctx.log("info", &format!("CAN logs of {}: not looked at now: {}", v.name, why));
                }
                return Some(self.done(vid, skip(&why)));
            }
        };
        let take: Vec<_> = p.todo.iter().take(self.batch).collect();
        let mut removed = 0usize;
        let mut names = Vec::new();
        let mut by_why: HashMap<&str, usize> = HashMap::new();
        let burying = self.trust.burying();
        for (i, t) in take.iter().enumerate() {
            if i > 0 && i % SAVE_EVERY == 0 {
                burying.save();
                (self.dropped)();
            }
            if i > 0 && i % 50 == 0 && self.untrusted(&v).is_some() {
                break;
            }
            if !self.settings().is_ok_and(|c| Self::any_on(&c)) {
                break;
            }
            // (with its tombstone: see CanLogs::delete_log)
            // (with the span the rule judged: see CanLogs::buried_older)
            if let Err(e) = self.logs.delete_log_span(&t.1, t.4, Some(t.3)) {
                if e.status != 404 {
                    self.ctx.log("warn", &format!("CAN log {}: not deleted: {}", t.1, e.message));
                    continue;
                }
                // (already gone: not deleted on purpose here, see CanTrust::lost)
                self.trust.lost(&t.0, &t.1);
            }
            (self.drop)(&t.0, &t.1);
            removed += 1;
            names.push(t.1.clone());
            *by_why.entry(t.4).or_default() += 1;
        }
        drop(burying);
        if removed > 0 {
            (self.dropped)();
        }
        let more = p.todo.len() as i64 - removed as i64;
        let at = (self.now)();
        let seen: HashSet<String> = gone.iter().map(|g| format!("{},{},{}", json::num_str(g.0), json::num_str(g.1), json::num_str(g.2))).collect();
        // (gone footage that was not tidied away is only looked at again)
        let tidied = self.load_state(vid).and_then(|mut s| {
            if more <= 0 && cfg.with_footage {
                let cur = Self::gone_of(&s);
                let kept: Vec<(f64, f64, f64)> = cur
                    .into_iter()
                    .filter(|g| !seen.contains(&format!("{},{},{}", json::num_str(g.0), json::num_str(g.1), json::num_str(g.2))) || (at - g.2 < GONE_KEEP_MS && p.held.iter().any(|(a, b)| g.0 < *b && g.1 > *a)))
                    .collect();
                s.insert("gone".into(), Self::gone_value(&kept));
            }
            for (key, notes) in [("reached", &p.reached), ("oldest", &p.settled)] {
                s.insert(key.into(), Value::Array(notes.iter().map(|r| json!([n(r.0), n(r.1)])).collect()));
            }
            self.ctx.set_setting(&format!("can-prune:{}", vid), Value::Object(s))
        });
        if let Err(e) = tidied {
            self.ctx.log("warn", &format!("CAN logs of {}: the gone footage was not tidied: {e}", v.name));
        }
        let (f, o, u) = (*by_why.get("footage").unwrap_or(&0), *by_why.get("old").unwrap_or(&0), *by_why.get("unlinked").unwrap_or(&0));
        if removed > 0 {
            let parts: Vec<String> = [
                (f > 0).then(|| format!("{} with their footage deleted", f)),
                (o > 0).then(|| format!("{} older than the car's oldest footage", o)),
                (u > 0).then(|| format!("{} not linked to footage after {} days", u, json::num_str(cfg.unlinked_days))),
            ]
            .into_iter()
            .flatten()
            .collect();
            let parts = parts.join(", ");
            self.ctx.log("info", &format!("CAN logs: removed {} ({}) (car {})", removed, parts, v.name));
            self.ctx.audit(
                "info",
                &format!("CAN logs deleted (car {}): {} ({}), {}{}: automatic (Nerd settings, Keeping logs)", v.name, removed, parts, names[0], if removed > 1 { format!(" to {}", names[names.len() - 1]) } else { String::new() }),
            );
        }
        if more > 0 && removed > 0 {
            self.soon(vid, 60_000.0);
        }
        let mut last = Map::new();
        for (k, val) in [("removed", json!(removed)), ("footage", json!(f)), ("old", json!(o)), ("unlinked", json!(u)), ("pending", json!(p.pending)), ("more", json!(more.max(0))), ("oldestFootage", n(p.oldest))] {
            last.insert(k.into(), val);
        }
        Some(self.done(vid, last))
    }

    /// check(vid): one run per car at a time; asked during one: once more after it.
    pub fn check(&self, vid: &str) -> Option<Value> {
        {
            let mut r = self.running.lock().unwrap();
            if let Some(again) = r.get_mut(vid) {
                *again = true;
                return None;
            }
            r.insert(vid.to_string(), false);
        }
        let mut out;
        loop {
            out = self.run(vid);
            let mut r = self.running.lock().unwrap();
            if r.get(vid) == Some(&true) {
                r.insert(vid.to_string(), false);
                continue;
            }
            r.remove(vid);
            break;
        }
        out
    }

    /// sweep(): every car (the hourly look).
    pub fn sweep(&self) {
        match self.settings() {
            Ok(c) if Self::any_on(&c) => {}
            Ok(_) => return,
            Err(e) => {
                self.ctx.log("warn", &format!("CAN logs: the hourly look waits, the settings could not be read: {e}"));
                return;
            }
        }
        for v in self.ctx.vehicles() {
            self.check(&v.id);
        }
    }

    /// set(input): the "Keeping logs" settings; an error when they could not be read or kept.
    pub fn set(&self, input: &Value) -> Result<Value, String> {
        let cur = self.settings()?;
        let days = input.get("unlinkedDays").map(|d| json::js_number(Some(d))).unwrap_or(f64::NAN);
        let next = Keep {
            with_footage: input.get("withFootage").and_then(|v| v.as_bool()).unwrap_or(cur.with_footage),
            delete_unlinked: input.get("deleteUnlinked").and_then(|v| v.as_bool()).unwrap_or(cur.delete_unlinked),
            unlinked_days: if days.fract() == 0.0 && (1.0..=365.0).contains(&days) { days } else { cur.unlinked_days },
        };
        let v = json!({ "withFootage": next.with_footage, "deleteUnlinked": next.delete_unlinked, "unlinkedDays": n(next.unlinked_days) });
        self.ctx.set_setting("can-keep", v.clone())?;
        if Self::any_on(&next) {
            for car in self.ctx.vehicles() {
                self.soon(&car.id, 5000.0);
            }
        }
        Ok(v)
    }

    pub fn status(&self) -> Result<Value, String> {
        let mut o = self.settings_json()?;
        let mut cars = Map::new();
        for v in self.ctx.vehicles() {
            let last = self.load_state(&v.id)?.get("last").cloned().unwrap_or(Value::Null);
            cars.insert(v.id.clone(), last);
        }
        o.insert("cars".into(), Value::Object(cars));
        Ok(Value::Object(o))
    }
}

#[cfg(test)]
mod tests {
    use super::super::ctx::{FootFile, Scan};
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    const KEY: &str = "abcdef123456";
    const MIN: f64 = 60_000.0;

    struct Ctx {
        data: PathBuf,
        zone: &'static str,
        settings: Mutex<HashMap<String, Value>>,
        clips: Mutex<Vec<String>>,
        protected: Mutex<Vec<String>>,
        late: Mutex<Option<u32>>,
        /// the car's Recycle Bin lock
        bin: Mutex<()>,
        generation: AtomicU64,
        /// copies of the whole scan (its file list)
        copies: AtomicUsize,
    }
    impl CanCtx for Ctx {
        fn with_bin_lock(&self, _: &str, f: &mut dyn FnMut()) {
            let _held = self.bin.lock().unwrap();
            f()
        }
        fn scan_head(&self, _: &str) -> Option<Scan> {
            Some(Scan { scanned: true, scanned_at: Some(0.0), generation: self.generation.load(Ordering::SeqCst), ..Default::default() })
        }
        fn scan_generation(&self, _: &str) -> Option<u64> {
            Some(self.generation.load(Ordering::SeqCst))
        }
        fn protected_rels(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(self.protected.lock().unwrap().clone())
        }
        fn lates(&self, _: &str, rels: &[&str]) -> Vec<Option<u32>> {
            let late = *self.late.lock().unwrap();
            rels.iter().map(|r| if r.contains("_13-00-10-") { late } else { Some(0) }).collect()
        }
        fn data_dir(&self) -> PathBuf {
            self.data.clone()
        }
        fn setting(&self, key: &str) -> Result<Option<Value>, String> {
            Ok(self.settings.lock().unwrap().get(key).cloned())
        }
        fn set_setting(&self, key: &str, value: Value) -> Result<(), String> {
            self.settings.lock().unwrap().insert(key.into(), value);
            Ok(())
        }
        fn vehicles(&self) -> Vec<Car> {
            vec![Car { id: "car1".into(), name: "Car".into(), timezone: self.zone.into(), root: None, studio_root: None, car: None }]
        }
        fn scan_of(&self, _: &str) -> Option<Scan> {
            self.copies.fetch_add(1, Ordering::SeqCst);
            let files = self.clips.lock().unwrap().iter().map(|c| FootFile { rel: format!("RecentClips/{c}"), kind: "clip".into(), camera: Some("front".into()) }).collect();
            Some(Scan { scanned: true, scanned_at: Some(0.0), files, generation: self.generation.load(Ordering::SeqCst), ..Default::default() })
        }
        fn rescan(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn announce(&self, _: &str) {}
        fn audit(&self, _: &str, _: &str) {}
        fn log(&self, _: &str, _: &str) {}
    }

    /// A car with a fake clock, its logs judged (not signed) as they arrive.
    struct Bench {
        prune: CanPrune,
        ctx: Arc<Ctx>,
        clock: Arc<Mutex<f64>>,
        dir: PathBuf,
    }
    impl Bench {
        fn new(tag: &str, zone: &'static str) -> Bench {
            let data = std::env::temp_dir().join(format!("can-prune-{}-{}", std::process::id(), tag));
            let _ = std::fs::remove_dir_all(&data);
            let dir = data.join("can");
            std::fs::create_dir_all(dir.join(KEY)).unwrap();
            let ctx = Arc::new(Ctx { data, zone, settings: Mutex::new(HashMap::new()), clips: Mutex::new(Vec::new()), protected: Mutex::default(), late: Mutex::default(), bin: Mutex::new(()), generation: AtomicU64::new(0), copies: AtomicUsize::new(0) });
            ctx.settings.lock().unwrap().insert("can-vehicles".into(), json!({ KEY: "car1" }));
            let logs = CanLogs::new(dir.clone(), Box::new(|| f64::INFINITY), Box::new(super::super::util::now_ms));
            let trust = CanTrust::new(dir.clone(), Box::new(super::super::util::now_ms));
            logs.set_trust(trust.clone());
            let clock = Arc::new(Mutex::new(0.0));
            let mut prune = CanPrune::new(ctx.clone(), logs, trust, Box::new(|_, _| {}), Box::new(|_| {}));
            let c = clock.clone();
            prune.now = Box::new(move || *c.lock().unwrap());
            Bench { prune, ctx, clock, dir }
        }
        /// A log of this minute, here since then.
        fn log(&self, t: f64) -> String {
            let s: String = tz::iso(t as i64)[..19].chars().filter(|c| *c != '-' && *c != ':').collect();
            let name = format!("{KEY}_{s}Z_1.log.xz");
            let file = self.dir.join(KEY).join(&name);
            std::fs::write(&file, &name).unwrap();
            std::fs::write(self.dir.join(KEY).join(format!("{name}.json")), "{}").unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(t as u64)).unwrap();
            self.prune.trust.check(KEY, &name);
            name
        }
        /// A clip of this minute, named by the clock of `zone`.
        fn clip(&self, t: f64, zone: &str) {
            let (y, mo, d, h, mi, s) = tz::parts(zone, t as i64);
            self.ctx.clips.lock().unwrap().push(format!("{y:04}-{mo:02}-{d:02}_{h:02}-{mi:02}-{s:02}-front.mp4"));
        }
        fn check_at(&self, now: f64) -> i64 {
            *self.clock.lock().unwrap() = now;
            let out = self.prune.check("car1").unwrap();
            assert!(out.get("skip").is_none(), "{out}");
            out["unlinked"].as_i64().unwrap()
        }
        /// The clip of this minute deleted from the share; its path.
        fn unclip(&self, t: f64, zone: &str) -> String {
            self.clip(t, zone);
            let name = self.ctx.clips.lock().unwrap().pop().unwrap();
            self.ctx.clips.lock().unwrap().retain(|c| *c != name);
            format!("RecentClips/{name}")
        }
        fn here(&self, name: &str) -> bool {
            self.dir.join(KEY).join(name).exists()
        }
    }
    fn day(d: f64) -> f64 {
        tz::utc_ms(2026, 9, 1, 17, 0, 0) as f64 + d * DAY_MS
    }

    #[test]
    fn kept_and_protected_late_clips_keep_the_previous_log_in_both_cleanups() {
        let t = tz::utc_ms(2026, 9, 1, 13, 0, 0) as f64;
        for protected in [true, false] {
            for late in [Some(25), None] {
                let b = Bench::new(&format!("late-{protected}-{late:?}"), "UTC");
                *b.ctx.late.lock().unwrap() = late;
                let log = b.log(t - MIN);
                let gone = [b.unclip(t - MIN, "UTC")];
                if protected {
                    b.ctx.protected.lock().unwrap().push("RecentClips/2026-09-01_13-00-10-back.mp4".into());
                } else {
                    b.clip(t + 10_000.0, "UTC");
                }
                b.clip(t + 45_000.0, "UTC");
                let preview = b.prune.preview_with("car1", &gone, None).unwrap();
                assert_eq!(preview, json!({ "logs": 0, "kept": 1 }), "protected={protected}, late={late:?}");
                assert_eq!(b.prune.delete_with("car1", &gone, None, "admin", false)["removed"], 0);
                b.prune.footage_gone("car1", &gone);
                b.check_at(t + DAY_MS);
                assert!(b.here(&log));
                let _ = std::fs::remove_dir_all(&b.ctx.data);
            }
        }
    }

    #[test]
    fn measured_late_starts_refresh_coverage_without_a_rescan() {
        let b = Bench::new("late-cache", "UTC");
        let v = b.ctx.vehicle("car1").unwrap();
        let t = tz::utc_ms(2026, 9, 1, 13, 0, 0) as f64;
        let log = b.log(t - MIN);
        b.clip(t + 10_000.0, "UTC");
        for (late, early) in [(Some(0), 10_000.0), (Some(25), -15_000.0), (None, -49_000.0)] {
            *b.ctx.late.lock().unwrap() = late;
            let starts = b.prune.kept_starts(&v).unwrap();
            assert!(starts.contains(&(t + 10_000.0)) && starts.contains(&(t + early)), "{late:?}: {starts:?}");
            assert_eq!(b.prune.oldest_kept(&v), super::super::logs::Kept::Since(t + early));
            assert_eq!(b.prune.pairing(KEY).unwrap().unwrap()[&log], if early < 0.0 { "paired" } else { "none" });
        }
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn the_logs_of_a_car_away_for_more_than_a_week_wait_for_its_footage() {
        let b = Bench::new("away", "UTC");
        (0..20).for_each(|m| b.clip(day(0.0) + m as f64 * MIN, "UTC"));
        let mut names = Vec::new();
        for d in 1..=3 {
            names.extend((0..20).map(|m| b.log(day(d as f64) + m as f64 * MIN)));
        }
        // days later, only footage from before the trip is here
        assert_eq!((b.check_at(day(4.0)), b.check_at(day(12.0)), b.check_at(day(20.0))), (0, 0, 0));
        // home: every minute of it but one (a clip runs a little into the next minute)
        for d in 1..=3 {
            (0..20).filter(|m| d != 2 || ![6, 7].contains(m)).for_each(|m| b.clip(day(d as f64) + m as f64 * MIN, "UTC"));
        }
        assert_eq!((b.check_at(day(21.0)), b.check_at(day(27.0))), (0, 0), "that footage is here for less than a week");
        assert_eq!(b.check_at(day(28.5)), 1);
        for (i, name) in names.iter().enumerate() {
            assert_eq!(b.here(name), i != 27, "{name}");
        }
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn a_trip_into_another_time_zone_keeps_its_logs() {
        // the car's zone is Chicago, the trip's clips are named in Pacific time
        let b = Bench::new("zone", "America/Chicago");
        let trip: Vec<String> = (0..40).map(|m| b.log(day(1.0) + m as f64 * MIN)).collect();
        (0..40).for_each(|m| b.clip(day(1.0) + m as f64 * MIN, "America/Los_Angeles"));
        // a day with logs and no clips at all, and footage after it
        let none: Vec<String> = (0..5).map(|m| b.log(day(4.0) + m as f64 * MIN)).collect();
        b.clip(day(8.0), "America/Chicago");
        assert_eq!(b.check_at(day(9.0)), 0);
        assert_eq!(b.check_at(day(17.0)), 5);
        assert!(trip.iter().all(|n| b.here(n)), "the trip's logs stay");
        assert!(none.iter().all(|n| !b.here(n)));
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn nothing_is_not_linked_while_the_sentry_usb_still_holds_footage() {
        let mut b = Bench::new("usb", "UTC");
        b.clip(day(0.0), "UTC");
        let name = b.log(day(2.0));
        b.clip(day(5.0), "UTC");
        assert_eq!(b.check_at(day(6.0)), 0);
        b.prune.usb_waits = Box::new(|_| true);
        assert_eq!(b.check_at(day(14.0)), 0);
        assert!(b.here(&name));
        b.prune.usb_waits = Box::new(|_| false);
        assert_eq!(b.check_at(day(15.0)), 1);
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn deleting_one_drive_of_a_trip_in_another_zone_keeps_the_logs_of_the_others() {
        // clips named in Pacific time are read in Chicago's, two hours early: those of the second
        // drive land on the logs of the first, those of the third on the second's
        const LA: &str = "America/Los_Angeles";
        for (tag, deleted) in [("trip-two", 1), ("trip-three", 2)] {
            for at_once in [false, true] {
                let b = Bench::new(&format!("{tag}-{at_once}"), "America/Chicago");
                let min = |drive: i32, m: i32| day(1.0) + (drive * 120 + m) as f64 * MIN;
                let mut names = Vec::new();
                for drive in 0..=deleted {
                    names.extend((0..30).map(|m| b.log(min(drive, m))));
                    (0..30).for_each(|m| b.clip(min(drive, m), LA));
                }
                *b.clock.lock().unwrap() = day(1.5);
                let rels: Vec<String> = (0..30).map(|m| b.unclip(min(deleted, m), LA)).collect();
                if at_once {
                    let dry = b.prune.preview_with("car1", &rels, None).unwrap();
                    assert_eq!((dry["logs"].as_i64(), dry["kept"].as_i64()), (Some(0), Some(30)), "{dry}");
                    assert_eq!(b.prune.delete_with("car1", &rels, None, "admin", false)["removed"], 0);
                } else {
                    b.prune.footage_gone("car1", &rels);
                    b.check_at(day(1.5));
                }
                assert!(names.iter().all(|n| b.here(n)), "{tag}");
                let _ = std::fs::remove_dir_all(&b.ctx.data);
            }
        }
    }

    #[test]
    fn deleting_one_drive_at_home_deletes_exactly_its_logs() {
        const HOME: &str = "America/Chicago";
        for at_once in [false, true] {
            let b = Bench::new(&format!("home-{at_once}"), HOME);
            let min = |drive: i32, m: i32| day(1.0) + (drive * 120 + m) as f64 * MIN;
            let mut names = Vec::new();
            for drive in 0..4 {
                names.extend((0..30).map(|m| b.log(min(drive, m))));
                (0..30).for_each(|m| b.clip(min(drive, m), HOME));
            }
            // clips with no log (the bridge was off)
            (0..10).for_each(|m| b.clip(min(5, m), HOME));
            *b.clock.lock().unwrap() = day(1.5);
            let rels: Vec<String> = (0..30).map(|m| b.unclip(min(3, m), HOME)).collect();
            if at_once {
                assert_eq!(b.prune.delete_with("car1", &rels, None, "admin", false)["removed"], 30);
            } else {
                b.prune.footage_gone("car1", &rels);
                b.check_at(day(1.5));
            }
            for (i, n) in names.iter().enumerate() {
                assert_eq!(b.here(n), i < 90, "{i}");
            }
            let _ = std::fs::remove_dir_all(&b.ctx.data);
        }
    }

    #[test]
    fn deleted_logs_leave_the_index_once_the_recycle_bin_lock_is_free() {
        let mut b = Bench::new("unlocked", "UTC");
        let names: Vec<String> = (0..60).map(|m| b.log(day(1.0) + m as f64 * MIN)).collect();
        (0..60).for_each(|m| b.clip(day(1.0) + m as f64 * MIN, "UTC"));
        *b.clock.lock().unwrap() = day(1.5);
        let rels: Vec<String> = (0..55).map(|m| b.unclip(day(1.0) + m as f64 * MIN, "UTC")).collect();
        // (free, noted) at each log taken out of the index, and how often that was written
        let seen = Arc::new(Mutex::new(Vec::new()));
        let saves = Arc::new(AtomicUsize::new(0));
        let (ctx, s) = (b.ctx.clone(), seen.clone());
        b.prune.drop = Box::new(move |_, name| {
            let noted = ctx.settings.lock().unwrap()["can-dropping"].to_string().contains(name);
            s.lock().unwrap().push((name.to_string(), ctx.bin.try_lock().is_ok(), noted));
        });
        let s = saves.clone();
        b.prune.dropped = Box::new(move || {
            s.fetch_add(1, Ordering::SeqCst);
        });
        let out = b.prune.delete_with("car1", &rels, None, "admin", false);
        let gone: Vec<String> = seen.lock().unwrap().iter().map(|x| x.0.clone()).collect();
        assert_eq!(out["removed"].as_u64(), Some(gone.len() as u64), "{out}");
        assert!(gone.len() > 50 && gone.iter().all(|n| !b.here(n)));
        assert_eq!(names.iter().filter(|n| b.here(n)).count(), 60 - gone.len(), "the rest stays");
        assert!(seen.lock().unwrap().iter().all(|x| x.1 && x.2), "never under the lock, and noted until done");
        assert_eq!(saves.load(Ordering::SeqCst), 2, "once in 50 and at the end");
        assert_eq!(b.ctx.settings.lock().unwrap()["can-dropping"], json!([]));
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn a_delete_cut_off_by_a_restart_is_finished_at_start() {
        let mut b = Bench::new("restart", "UTC");
        let here = b.log(day(1.0));
        let gone = format!("{KEY}_20260902T180000Z_1.log.xz");
        b.ctx.settings.lock().unwrap().insert("can-dropping".into(), json!([[KEY, gone], [KEY, here]]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        b.prune.drop = Box::new(move |key, name| s.lock().unwrap().push((key.to_string(), name.to_string())));
        b.prune.finish_drops();
        assert_eq!(*seen.lock().unwrap(), vec![(KEY.to_string(), gone)], "a log still here was not deleted");
        assert_eq!(b.ctx.settings.lock().unwrap()["can-dropping"], json!([]));
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn pairing_copies_the_file_list_once_per_scan() {
        let b = Bench::new("pairing", "UTC");
        let name = b.log(day(1.0));
        for _ in 0..5 {
            assert_eq!(b.prune.pairing(KEY).unwrap().unwrap()[&name], "none");
        }
        assert_eq!(b.ctx.copies.load(Ordering::SeqCst), 1);
        b.clip(day(1.0), "UTC");
        b.ctx.generation.fetch_add(1, Ordering::SeqCst);
        assert_eq!(b.prune.pairing(KEY).unwrap().unwrap()[&name], "paired");
        assert_eq!(b.ctx.copies.load(Ordering::SeqCst), 2);
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn logs_older_than_the_footage_wait_while_older_footage_still_arrives() {
        let mut b = Bench::new("filling", "UTC");
        b.ctx.settings.lock().unwrap().insert("can-keep".into(), json!({ "deleteUnlinked": false }));
        let names: Vec<String> = (0..6).map(|d| b.log(day(d as f64 * 10.0))).collect();
        // a new share, filled with its newest clips first
        b.clip(day(50.0), "UTC");
        assert_eq!((b.check_at(day(51.0)), b.check_at(day(57.0))), (0, 0));
        b.clip(day(30.0), "UTC");
        assert_eq!((b.check_at(day(59.0)), b.check_at(day(65.0))), (0, 0));
        assert!([0, 1, 2, 3, 5].iter().all(|&i| b.here(&names[i])));
        // the Sentry USB still holds footage: nothing is old yet
        b.prune.usb_waits = Box::new(|_| true);
        b.check_at(day(67.0));
        assert!(b.here(&names[0]));
        // that footage has been the oldest for a week: what is older goes
        b.prune.usb_waits = Box::new(|_| false);
        b.check_at(day(67.5));
        for (i, n) in names.iter().enumerate() {
            assert_eq!(b.here(n), i > 2, "{i}");
        }
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn the_oldest_footage_settles_after_its_days_and_again_when_older_comes() {
        let (n, t) = settled_of(&[], day(0.0), day(1.0), 7.0);
        assert_eq!((n.clone(), t), (vec![(day(0.0), day(1.0))], f64::NEG_INFINITY));
        // footage deleted as it ages: the oldest of a week ago counts
        let (n, t) = settled_of(&n, day(5.0), day(6.0), 7.0);
        assert_eq!(t, f64::NEG_INFINITY);
        let (n, t) = settled_of(&n, day(5.0), day(8.0), 7.0);
        assert_eq!(t, day(0.0));
        assert_eq!(settled_of(&n, day(5.0), day(13.0), 7.0), (vec![(day(5.0), day(6.0))], day(5.0)));
        // older footage turned up: the wait starts again
        assert_eq!(settled_of(&n, day(-9.0), day(13.0), 7.0), (vec![(day(-9.0), day(13.0))], f64::NEG_INFINITY));
    }

    #[test]
    fn a_car_whose_time_zone_is_not_known_keeps_its_logs() {
        let b = Bench::new("nozone", "Nope/Zone");
        b.clip(day(3.0), "UTC");
        let name = b.log(day(1.0));
        let rel = "RecentClips/2026-09-02_17-00-00-front.mp4".to_string();
        b.prune.footage_gone("car1", &[rel.clone()]);
        *b.clock.lock().unwrap() = day(40.0);
        let out = b.prune.check("car1").unwrap();
        assert!(out["skip"].as_str().unwrap().contains("Nope/Zone"), "{out}");
        assert!(b.prune.delete_with("car1", &[rel], None, "admin", false)["skip"].is_string());
        assert!(b.here(&name));
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn an_older_zone_name_deletes_the_logs_of_its_own_drive() {
        let b = Bench::new("oldname", "US/Central");
        let noon = tz::utc_ms(2026, 1, 15, 18, 0, 0) as f64;
        let (own, other) = (b.log(noon), b.log(noon - 6.0 * 3_600_000.0));
        b.clip(noon - 6.0 * 3_600_000.0, "America/Chicago");
        let out = b.prune.delete_with("car1", &["RecentClips/2026-01-15_12-00-00-front.mp4".to_string()], None, "admin", false);
        assert_eq!(out["removed"], 1, "{out}");
        assert!(!b.here(&own) && b.here(&other));
        let _ = std::fs::remove_dir_all(&b.ctx.data);
    }

    #[test]
    fn a_clip_dated_in_the_future_does_not_say_the_footage_came() {
        let (r, past) = reached_of(&[], &[day(0.0), day(300.0)], day(1.0), 7.0);
        assert_eq!((r.clone(), past), (vec![(day(0.0), day(1.0))], f64::NEG_INFINITY));
        let (r, past) = reached_of(&r, &[day(0.0), day(9.0), day(300.0)], day(10.0), 7.0);
        assert_eq!((r.clone(), past), (vec![(day(0.0), day(1.0)), (day(9.0), day(10.0))], day(0.0)));
        // the older note goes once it is no longer needed
        assert_eq!(reached_of(&r, &[day(9.0)], day(18.0), 7.0), (vec![(day(9.0), day(10.0))], day(9.0)));
    }
}
