//! CAN logs live and die with their footage (server/canPrune.js): a log is
//! paired with the footage of its car that covers its minute; logs whose
//! footage was deleted for good, logs older than all of the car's footage,
//! and logs no footage covers after N days are deleted, never while the
//! car's footage cannot be trusted. "No footage covers it" counts only once
//! footage from after the log has been here that long too (`Reached`: before,
//! the car may still be away with its clips), and never while the log fits a
//! clip some hours off (`zone_doubt`: a trip into another time zone).
//! "Also delete its CAN data" deletes the logs of footage moved to the
//! Recycle Bin at once.
//!
//!   db 'can-keep'         { withFootage, deleteUnlinked, unlinkedDays }
//!   db 'can-prune:<vid>'  { gone: [[from, to, at], ...], reached: [[start, at], ...], last: { at, removed, ... } }

use super::ctx::{Car, CanCtx};
use super::json::{self, n};
use super::logs::{CanLogs, Row};
use super::trust::CanTrust;
use super::tz;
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
/// trust.json is written once in so many deletes of a run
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
fn clip_start(v: &Car, rel: &str) -> Option<f64> {
    start_of(v, rel.rsplit('/').next().unwrap_or(rel))
}
/// Every start a clip that stays may have: both times of the hour that comes twice when the
/// clocks go back, so the logs of neither are taken for logs with no footage. (What is asked to
/// be deleted goes by `clip_start` alone.)
fn stay_starts(v: &Car, rel: &str) -> std::iter::Flatten<std::array::IntoIter<Option<f64>, 2>> {
    let both = wall_of(v, rel.rsplit('/').next().unwrap_or(rel)).map(|([y, mo, d, h, mi, s], zone)| tz::zoned_to_utc_both(y, mo, d, h, mi, s, zone));
    let (one, other) = both.map_or((None, None), |(a, b)| (Some(a as f64), b.map(|t| t as f64)));
    [one, other].into_iter().flatten()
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
}

pub struct CanPrune {
    pub ctx: Arc<dyn CanCtx>,
    pub logs: Arc<CanLogs>,
    pub trust: Arc<CanTrust>,
    /// the log's data taken out of the index (and the sync told)
    pub drop: Box<dyn Fn(&str, &str) + Send + Sync>,
    pub on_change: Box<dyn Fn(&str) + Send + Sync>,
    /// the car's Sentry USB still holds footage it has not copied (its status file)
    pub usb_waits: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pub now: Box<dyn Fn() -> f64 + Send + Sync>,
    pub batch: usize,
    pub fresh_ms: f64,
    pub soon_ms: f64,
    running: Mutex<HashMap<String, bool>>,
    timers: Mutex<HashMap<String, f64>>,
    covers: Mutex<HashMap<String, (String, Arc<Vec<f64>>)>>,
    /// the start of each car's oldest clip on the share (see `oldest_kept`), with the scan's
    /// generation and time zone it was worked out for
    oldest: Mutex<HashMap<String, ((u64, String), Option<f64>)>>,
    /// every clip start each car keeps (see `kept_starts`), with the scan's generation, time
    /// zone, Recycle Bin and protected clips it was worked out for
    kept: Mutex<HashMap<String, (KeptSig, Arc<Vec<f64>>)>>,
}

type KeptSig = (u64, String, Vec<String>, Vec<String>);

impl CanPrune {
    pub fn new(ctx: Arc<dyn CanCtx>, logs: Arc<CanLogs>, trust: Arc<CanTrust>, drop: Box<dyn Fn(&str, &str) + Send + Sync>, on_change: Box<dyn Fn(&str) + Send + Sync>) -> CanPrune {
        CanPrune { ctx, logs, trust, drop, on_change, usb_waits: Box::new(|_| false), now: Box::new(super::util::now_ms), batch: BATCH, fresh_ms: FRESH_MS, soon_ms: 30_000.0, running: Mutex::new(HashMap::new()), timers: Mutex::new(HashMap::new()), covers: Mutex::new(HashMap::new()), oldest: Mutex::new(HashMap::new()), kept: Mutex::new(HashMap::new()) }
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
    fn reached_in(st: &Map<String, Value>) -> Vec<Reached> {
        st.get("reached").and_then(|g| g.as_array()).map(|a| a.iter().filter_map(|r| Some((r.get(0)?.as_f64()?, r.get(1)?.as_f64()?))).collect()).unwrap_or_default()
    }
    fn gone_value(g: &[(f64, f64, f64)]) -> Value {
        Value::Array(g.iter().map(|x| json!([n(x.0), n(x.1), n(x.2)])).collect())
    }

    fn footage_of(&self, v: &Car) -> Result<Vec<f64>, String> {
        let mut set: HashSet<i64> = HashSet::new();
        let mut add = |rel: &str| set.extend(stay_starts(v, rel).map(|t| t as i64));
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

    fn starts_of(&self, v: &Car) -> Result<Arc<Vec<f64>>, String> {
        let s = self.ctx.scan_of(&v.id);
        let bin = self.ctx.bin_rels(&v.id)?;
        let sig = format!("{:?}|{}|{}|{}|{}|{}", s.as_ref().and_then(|x| x.scanned_at), s.as_ref().map_or(0, |x| x.files.len()), s.as_ref().map_or(0, |x| x.generation), bin.len(), self.ctx.protected_rels(&v.id)?.len(), v.timezone);
        if let Some((sg, starts)) = self.covers.lock().unwrap().get(&v.id) {
            if *sg == sig {
                return Ok(starts.clone());
            }
        }
        let starts = Arc::new(self.footage_of(v)?);
        self.covers.lock().unwrap().insert(v.id.clone(), (sig, starts.clone()));
        Ok(starts)
    }

    /// Why this car's footage cannot be trusted right now (None: it can).
    fn untrusted(&self, v: &Car) -> Option<String> {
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
        let cached = self.oldest.lock().unwrap().get(&v.id).filter(|c| c.0 == sig).map(|c| c.1);
        let share = match cached {
            Some(o) => o,
            None => {
                let Some(s) = self.ctx.scan_of(&v.id) else { return Kept::Unknown };
                let o = s.files.iter().filter(|f| f.kind == "clip").flat_map(|f| stay_starts(v, &f.rel)).fold(None, |o: Option<f64>, t| Some(o.map_or(t, |o| o.min(t))));
                // (keyed by the generation of the scan read, not the one asked before it)
                self.oldest.lock().unwrap().insert(v.id.clone(), ((s.generation, v.timezone.clone()), o));
                o
            }
        };
        let own = protected.iter().filter(|r| is_mp4(r)).flat_map(|rel| stay_starts(v, rel)).fold(share, |o, t| Some(o.map_or(t, |o| o.min(t))));
        own.map_or(Kept::Nothing, Kept::Since)
    }

    /// Every clip start this car keeps, sorted: its clips on the share, in the Recycle Bin and
    /// protected, what the rules link logs to (see `plan`). None while its footage cannot be
    /// trusted or read.
    /// Worked out again only when the scan result (its generation), the time zone, the Recycle
    /// Bin or the protected clips change, so a status call never copies the file list.
    pub fn kept_starts(&self, v: &Car) -> Option<Arc<Vec<f64>>> {
        if self.untrusted(v).is_some() {
            return None;
        }
        let mut bin: Vec<String> = self.ctx.bin_rels(&v.id).ok()?.into_iter().filter(|r| is_mp4(r)).collect();
        let mut protected: Vec<String> = self.ctx.protected_rels(&v.id).ok()?.into_iter().filter(|r| is_mp4(r)).collect();
        // (sorted: the protected clips come from a set, in another order each time they are read)
        bin.sort_unstable();
        protected.sort_unstable();
        let generation = self.ctx.scan_generation(&v.id)?;
        let sig: KeptSig = (generation, v.timezone.clone(), bin, protected);
        if let Some((sg, starts)) = self.kept.lock().unwrap().get(&v.id) {
            if *sg == sig {
                return Some(starts.clone());
            }
        }
        let s = self.ctx.scan_of(&v.id)?;
        let mut set: HashSet<i64> = s.files.iter().filter(|f| f.kind == "clip").flat_map(|f| stay_starts(v, &f.rel)).map(|t| t as i64).collect();
        set.extend(sig.2.iter().chain(sig.3.iter()).flat_map(|rel| stay_starts(v, rel)).map(|t| t as i64));
        let mut out: Vec<f64> = set.into_iter().map(|x| x as f64).collect();
        out.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let out = Arc::new(out);
        // (keyed by the generation of the scan read, not the one asked before it)
        let sig = (s.generation, sig.1, sig.2, sig.3);
        self.kept.lock().unwrap().insert(v.id.clone(), (sig, out.clone()));
        Some(out)
    }

    /// pairing(key): name -> 'paired' | 'none' for one key's logs, or None (not mapped, or its car
    /// not scanned yet); an error when what it needs cannot be read (GET /api/can/files answers it).
    pub fn pairing(&self, key: &str) -> Result<Option<HashMap<String, &'static str>>, String> {
        let Some(v) = self.car_of_key(key)? else { return Ok(None) };
        if !self.ctx.scan_of(&v.id).is_some_and(|s| s.scanned) {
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
        self.ctx.with_bin_lock(vid, &mut || {
            if let Some(why) = self.untrusted(v) {
                if !dry_run {
                    self.ctx.log("warn", &format!("CAN logs of {} not deleted with its footage: {}", v.name, why));
                }
                result = Ok(if dry_run { json!({ "logs": 0, "kept": 0, "skip": why }) } else { json!({ "removed": 0, "kept": 0, "pending": 0, "skip": why }) });
                return;
            }
            let mut stay: HashSet<i64> = HashSet::new();
            if let Some(s) = self.ctx.scan_of(vid) {
                for f in s.files.iter().filter(|f| f.kind == "clip" && !going.contains(&f.rel)) {
                    stay.extend(stay_starts(v, &f.rel).map(|t| t as i64));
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
                stay.extend(stay_starts(v, rel).map(|t| t as i64));
            }
            let mut stays: Vec<f64> = stay.into_iter().map(|x| x as f64).collect();
            stays.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let (mut removed, mut kept, mut pending, mut logs) = (0, 0, 0, 0);
            let mut names: Vec<String> = Vec::new();
            let burying = self.trust.burying();
            for key in &keys {
                for s in spans(&self.logs.rows_of(key)) {
                    let wanted = limit.is_some_and(|l| s.to <= l) || overlaps(&asked, s.from, s.to);
                    if !wanted {
                        continue;
                    }
                    if overlaps(&stays, s.from, s.to) {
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
                    // (with its tombstone: see CanLogs::delete_log)
                    if let Err(e) = self.logs.delete_log(&s.row.name, "with-footage") {
                        if e.status != 404 {
                            self.ctx.log("warn", &format!("CAN log {}: not deleted: {}", s.row.name, e.message));
                            continue;
                        }
                        // (already gone: not deleted on purpose here, see CanTrust::lost)
                        self.trust.lost(key, &s.row.name);
                    }
                    (self.drop)(key, &s.row.name);
                    removed += 1;
                    if removed % SAVE_EVERY == 0 {
                        burying.save();
                    }
                    names.push(s.row.name.clone());
                }
            }
            drop(burying);
            if dry_run {
                result = Ok(json!({ "logs": logs, "kept": kept }));
                return;
            }
            if removed > 0 {
                self.ctx.log("info", &format!("CAN logs: removed {} with footage moved to the Recycle Bin (car {})", removed, v.name));
                self.ctx.audit(
                    "info",
                    &format!(
                        "CAN logs deleted with footage moved to the Recycle Bin (car {}): {}, {}{}{}{}",
                        v.name,
                        removed,
                        names[0],
                        if removed > 1 { format!(" to {}", names[names.len() - 1]) } else { String::new() },
                        limit.map(|l| format!(", every log through {}", tz::iso(l as i64 - 1))).unwrap_or_default(),
                        if by.is_empty() { String::new() } else { format!(": {}", by) }
                    ),
                );
                (self.on_change)(vid);
            }
            result = Ok(json!({ "removed": removed, "kept": kept, "pending": pending }));
        });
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

    fn plan(&self, v: &Car, gone_in: &[(f64, f64, f64)], reached_in: &[Reached], cfg: &Keep) -> Result<Plan, String> {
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
            let usb_waits = cfg.delete_unlinked && (self.usb_waits)(&v.id);
            let mut todo = Vec::new();
            for key in &keys {
                let all = spans(&self.logs.rows_of(key));
                let linked: Vec<bool> = all.iter().map(|s| overlaps(&starts, s.from, s.to)).collect();
                for (i, s) in all.iter().enumerate() {
                    if linked[i] {
                        continue;
                    }
                    let gone_here = cfg.with_footage && in_gone(s.from, s.to);
                    let old = cfg.with_footage && s.to < oldest - MARGIN_MS;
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
            out = Some(Ok(Plan { todo: keep, pending, held, oldest, reached }));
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
        let p = match self.plan(&v, &gone, &Self::reached_in(&st), &cfg) {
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
            s.insert("reached".into(), Value::Array(p.reached.iter().map(|r| json!([n(r.0), n(r.1)])).collect()));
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

    const KEY: &str = "abcdef123456";
    const MIN: f64 = 60_000.0;

    struct Ctx {
        data: PathBuf,
        zone: &'static str,
        settings: Mutex<HashMap<String, Value>>,
        clips: Mutex<Vec<String>>,
    }
    impl CanCtx for Ctx {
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
            let files = self.clips.lock().unwrap().iter().map(|c| FootFile { rel: format!("RecentClips/{c}"), kind: "clip".into(), camera: Some("front".into()) }).collect();
            Some(Scan { scanned: true, scanned_at: Some(0.0), files, ..Default::default() })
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
            let ctx = Arc::new(Ctx { data, zone, settings: Mutex::new(HashMap::new()), clips: Mutex::new(Vec::new()) });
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
        fn here(&self, name: &str) -> bool {
            self.dir.join(KEY).join(name).exists()
        }
    }
    fn day(d: f64) -> f64 {
        tz::utc_ms(2026, 9, 1, 17, 0, 0) as f64 + d * DAY_MS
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
    fn a_clip_dated_in_the_future_does_not_say_the_footage_came() {
        let (r, past) = reached_of(&[], &[day(0.0), day(300.0)], day(1.0), 7.0);
        assert_eq!((r.clone(), past), (vec![(day(0.0), day(1.0))], f64::NEG_INFINITY));
        let (r, past) = reached_of(&r, &[day(0.0), day(9.0), day(300.0)], day(10.0), 7.0);
        assert_eq!((r.clone(), past), (vec![(day(0.0), day(1.0)), (day(9.0), day(10.0))], day(0.0)));
        // the older note goes once it is no longer needed
        assert_eq!(reached_of(&r, &[day(9.0)], day(18.0), 7.0), (vec![(day(9.0), day(10.0))], day(9.0)));
    }
}
