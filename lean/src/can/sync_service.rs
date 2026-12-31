//! The CAN sync's service (server/canSync.js createCanSync): the cache per
//! car key (<DATA>/can-index/<key>/sync.json), a clip worked out on its own
//! when the Viewer asks, its whole drive in the background, and what a newly
//! indexed log covers forgotten and worked out again.

use super::ctx::{CanCtx, Car, Scan};
use super::json::{self, n};
use super::sync::{clip_duration, estimate_clip, solve_drive_late, telemetry_frames, DriveClip, Estimate, Frame, Series, SEARCH_MS, SYNC_FORMAT};
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

pub type SeriesFn = Box<dyn Fn(&[String], f64, f64) -> Series + Send + Sync>;

struct Front {
    rel: String,
    real: PathBuf,
    start: f64,
}

/// A clip of a drive as `solve_recording` worked it out.
struct Solved {
    real: PathBuf,
    /// its name's time, and the time its estimate counts from (its real start when named late)
    start: f64,
    from: f64,
    late: Option<u32>,
    stamp: String,
    dur: f64,
    failed: bool,
}

/// A recording with front clips, as `indexed` looks for the ones a log runs over.
#[derive(Debug, Clone, PartialEq)]
struct RecSpan {
    /// its first front clip, and the recording that clip is found in (the first that lists it)
    rel: String,
    id: String,
    /// the starts of its first and last front clip
    first: f64,
    last: f64,
}
/// A car's recordings in one scan result and time zone.
struct Spans {
    generation: u64,
    zone: String,
    list: Vec<RecSpan>,
    /// each front clip, and the first recording that lists it
    fronts: HashMap<String, Arc<str>>,
}
impl Spans {
    fn of(v: &Car, scan: &Scan) -> Spans {
        let cams = CanSync::cams(scan);
        let mut first: HashMap<String, Arc<str>> = HashMap::new();
        let mut list = Vec::new();
        for rec in &scan.recordings {
            let fronts = CanSync::fronts_of(v, &rec.clip_rels, &cams);
            let (Some(a), Some(z)) = (fronts.first(), fronts.last()) else { continue };
            // (whether a clip is a front clip does not depend on the recording: the first one
            // here is the first of all that lists it)
            let own: Arc<str> = Arc::from(rec.id.as_str());
            for f in &fronts {
                first.entry(f.rel.clone()).or_insert_with(|| own.clone());
            }
            let id = first.get(a.rel.as_str()).unwrap_or(&own);
            list.push(RecSpan { rel: a.rel.clone(), id: id.to_string(), first: a.start, last: z.start });
        }
        Spans { generation: scan.generation, zone: v.timezone.clone(), list, fronts: first }
    }
    /// The recordings with a front clip at or around from..to.
    fn over(&self, from: f64, to: f64) -> impl Iterator<Item = &RecSpan> {
        self.list.iter().filter(move |r| !(r.first > to + 60_000.0 || r.last + 60_000.0 < from))
    }
}

pub struct CanSync {
    pub dir: PathBuf,
    pub ctx: Arc<dyn CanCtx>,
    pub series: SeriesFn,
    pub keys_for: Box<dyn Fn(&str) -> Vec<String> + Send + Sync>,
    pub idle: Box<dyn Fn() -> bool + Send + Sync>,
    pub pause_ms: u64,
    /// how long stamps moved to converted clips wait to be written together (see `save_later`)
    pub save_later_ms: u64,
    stores: Mutex<HashMap<String, Value>>,
    todo: Mutex<IndexMap<String, (String, String)>>,
    running: Mutex<bool>,
    cv: Condvar,
    status: Mutex<(bool, u64, usize, Option<String>)>,
    /// the start worked out for a clip of the hour that comes twice (see `start_for`), by its CAN
    /// keys and file; forgotten when a log is indexed
    passes: Mutex<HashMap<(String, PathBuf), f64>>,
    /// each car's recordings (see `spans_of`)
    spans: Mutex<HashMap<String, Arc<Spans>>>,
    /// the stores changed by `clip_replaced` and not written yet
    unsaved: Mutex<HashSet<String>>,
    /// one store is written at a time: a write never puts an older one back
    saving: Mutex<()>,
}

fn front_of(real: &Path) -> PathBuf {
    let s = real.to_string_lossy();
    let lower = s.to_lowercase();
    for cam in ["front", "back", "left_repeater", "right_repeater", "left_pillar", "right_pillar"] {
        let suffix = format!("-{}.mp4", cam);
        if lower.ends_with(&suffix) {
            return PathBuf::from(format!("{}-front.mp4", &s[..s.len() - suffix.len()]));
        }
    }
    real.to_path_buf()
}

fn stamp(size: u64, mtime_ms: f64) -> String {
    format!("{}/{}", size, json::num_str(json::round(mtime_ms)))
}

fn stamp_of(p: &Path) -> Option<String> {
    let st = std::fs::metadata(p).ok()?;
    Some(stamp(st.len(), super::util::mtime_ms(&st)))
}

fn late_ms(late: Option<u32>) -> f64 {
    late.map_or(0.0, |l| l as f64 * 1000.0)
}

/// The late seconds a stored clip was worked out with (none in one from before they were known).
fn late_in(e: &Value) -> Option<u32> {
    e.get("late").and_then(|x| x.as_u64()).map(|x| x as u32)
}

fn relative(root: &Path, p: &Path) -> Option<String> {
    let r = p.strip_prefix(root).ok()?;
    let s = r.to_string_lossy().into_owned();
    (!s.is_empty() && !s.starts_with("..")).then_some(s)
}

impl CanSync {
    pub fn new(dir: PathBuf, ctx: Arc<dyn CanCtx>, series: SeriesFn, keys_for: Box<dyn Fn(&str) -> Vec<String> + Send + Sync>) -> CanSync {
        CanSync { dir, ctx, series, keys_for, idle: Box::new(|| true), pause_ms: 200, save_later_ms: 20_000, stores: Mutex::new(HashMap::new()), todo: Mutex::new(IndexMap::new()), running: Mutex::new(false), cv: Condvar::new(), status: Mutex::new((false, 0, 0, None)), passes: Mutex::new(HashMap::new()), spans: Mutex::new(HashMap::new()), unsaved: Mutex::new(HashSet::new()), saving: Mutex::new(()) }
    }

    fn file_of(&self, key: &str) -> PathBuf {
        self.dir.join(key).join("sync.json")
    }
    fn with_store<T>(&self, key: &str, f: impl FnOnce(&mut Value) -> T) -> T {
        let mut s = self.stores.lock().unwrap();
        if !s.contains_key(key) {
            let data = super::util::read_json(&self.file_of(key))
                .filter(|d| d.get("v").and_then(|v| v.as_str()) == Some(SYNC_FORMAT) && d.get("clips").is_some_and(|c| c.is_object()))
                .unwrap_or_else(|| json!({ "v": SYNC_FORMAT, "clips": {} }));
            s.insert(key.to_string(), data);
        }
        f(s.get_mut(key).unwrap())
    }
    fn save(&self, key: &str) {
        let _one = self.saving.lock().unwrap();
        let text = self.with_store(key, |d| json::stringify(d));
        let _ = std::fs::create_dir_all(self.dir.join(key));
        if let Err(e) = super::format::write_synced(&self.file_of(key), text.as_bytes()) {
            self.ctx.log("warn", &format!("CAN sync: {}", e));
        }
    }

    /// Write a store a little later, together with what changes until then: a conversion replaces
    /// clip after clip, and each write is the whole file. A stop before it only means those clips
    /// are matched again.
    fn save_later(self: &Arc<Self>, key: &str) {
        {
            let mut u = self.unsaved.lock().unwrap();
            let first = u.is_empty();
            u.insert(key.to_string());
            if !first {
                return;
            }
        }
        let me = Arc::downgrade(self);
        let wait = std::time::Duration::from_millis(self.save_later_ms);
        let started = std::thread::Builder::new().name("can-sync-save".into()).spawn(move || {
            std::thread::sleep(wait);
            if let Some(me) = me.upgrade() {
                me.save_waiting();
            }
        });
        if started.is_err() {
            self.save_waiting();
        }
    }
    fn save_waiting(&self) {
        let keys = std::mem::take(&mut *self.unsaved.lock().unwrap());
        for key in &keys {
            self.save(key);
        }
    }

    /// The converter saved a clip in the place of its original: the original's match is kept for
    /// it, so neither the clip nor its drive is read and matched again. `path`: the clip's file;
    /// `old_size`, `old_mtime_ms`: the original as it was encoded (stat's mtimeMs); `output`:
    /// the converted file's. `exact_times`: every shown frame was verified to be within 1 ms of
    /// the original's time (a match is kept to less than a millisecond, so "in the same second"
    /// is not enough). Anything not as told leaves the clip to be matched like a new one. Reads
    /// the share a little: call it off the converter's own thread.
    pub fn clip_replaced(self: &Arc<Self>, path: &Path, old_size: u64, old_mtime_ms: f64, output: crate::scanner::ClipIdentity, exact_times: bool) {
        // (only front clips have a match of their own)
        if !exact_times || front_of(path).as_path() != path {
            return;
        }
        let Some(md) = output.at(path) else { return };
        let was = stamp(old_size, old_mtime_ms);
        let now = stamp(md.len(), super::util::mtime_ms(&md));
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        for v in self.ctx.vehicles() {
            let Some(root) = &v.root else { continue };
            let Some(rel) = Self::rel_of(&v, path).or_else(|| Self::rel_of(&v, &real)) else { continue };
            let keys = (self.keys_for)(&v.id);
            if keys.is_empty() {
                continue;
            }
            let at = root.join(rel).to_string_lossy().into_owned();
            let key = Self::store_key(&keys);
            let moved = self.with_store(&key, |d| {
                let Some(e) = d["clips"].get_mut(&at) else { return false };
                if e.get("stamp").and_then(|x| x.as_str()) != Some(was.as_str()) {
                    return false;
                }
                e["stamp"] = json!(now);
                true
            });
            if moved {
                self.save_later(&key);
            }
        }
    }

    fn rel_of(v: &Car, real: &Path) -> Option<String> {
        let root = v.root.as_ref()?;
        relative(root, real).or_else(|| std::fs::canonicalize(root).ok().and_then(|r| relative(&r, real)))
    }

    fn cams(scan: &Scan) -> HashMap<&str, Option<&str>> {
        scan.files.iter().map(|f| (f.rel.as_str(), f.camera.as_deref())).collect()
    }

    fn fronts_of(v: &Car, clip_rels: &[String], cams: &HashMap<&str, Option<&str>>) -> Vec<Front> {
        let Some(root) = v.root.as_ref() else { return Vec::new() };
        let mut out: Vec<Front> = clip_rels
            .iter()
            .filter(|r| cams.get(r.as_str()).copied().flatten().or_else(|| r.to_lowercase().ends_with("-front.mp4").then_some("front")) == Some("front"))
            .filter_map(|rel| super::prune::start_of(v, rel.rsplit('/').next().unwrap_or(rel)).map(|start| Front { rel: rel.clone(), real: root.join(rel), start }))
            .collect();
        out.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
        out
    }

    fn recording_of(&self, v: &Car, rel: &str) -> Option<(String, Vec<Front>)> {
        let scan = self.ctx.scan_of(&v.id)?;
        let rec = scan.recordings.iter().find(|r| r.clip_rels.iter().any(|x| x == rel))?;
        Some((rec.id.clone(), Self::fronts_of(v, &rec.clip_rels, &Self::cams(&scan))))
    }

    /// a clip's frames, and whether its file did not answer
    fn frames_of(&self, real: &Path) -> (Vec<Frame>, bool) {
        match self.ctx.telemetry(real) {
            Ok(body) => (telemetry_frames(&body), false),
            Err(_) => (Vec::new(), true),
        }
    }

    fn estimate(&self, keys: &[String], real: &Path, start: f64) -> Estimate {
        let (frames, failed) = self.frames_of(real);
        self.estimate_at(keys, &frames, failed, start)
    }

    /// estimate for a clip that may be named late: around its real start (`late` seconds before
    /// `named`), and around its name only when nothing matches there and the match at the name is
    /// clearly good. Also the time the result's offset counts from.
    fn estimate_late(&self, keys: &[String], real: &Path, named: f64, late: Option<u32>) -> (f64, Estimate) {
        let (frames, failed) = self.frames_of(real);
        let at = named - late_ms(late);
        let e = self.estimate_at(keys, &frames, failed, at);
        if late.is_some() && !frames.is_empty() && !e.matched() {
            let old = self.estimate_at(keys, &frames, failed, named);
            if old.clearly_good() {
                return (named, old);
            }
        }
        (at, e)
    }

    /// How late the clip `rel` is named (whole seconds), when the server knows it is.
    fn late_of(&self, v: &Car, rel: &str) -> Option<u32> {
        self.ctx.lates(&v.id, &[rel]).into_iter().next().flatten()
    }
    /// The same in ms for a clip's file; 0 when it is not late.
    pub fn late_ms_of(&self, v: &Car, real: &Path) -> f64 {
        late_ms(Self::rel_of(v, real).and_then(|rel| self.late_of(v, &rel)))
    }

    fn estimate_at(&self, keys: &[String], frames: &[Frame], failed: bool, start: f64) -> Estimate {
        let d = clip_duration(frames);
        let dur = if d == 0.0 || d.is_nan() { 60_000.0 } else { d };
        let s = if frames.is_empty() { IndexMap::new() } else { (self.series)(keys, start - SEARCH_MS - 2000.0, start + dur + SEARCH_MS + 2000.0) };
        let mut e = estimate_clip(frames, &s, start);
        e.failed = failed;
        e
    }

    fn store_key(keys: &[String]) -> String {
        let mut k = keys.to_vec();
        k.sort();
        k[0].clone()
    }
    fn keys_tag(keys: &[String]) -> String {
        let mut k = keys.to_vec();
        k.sort();
        k.join(",")
    }

    /// A clip's start: its name's. In the hour that comes twice when the clocks go back the name
    /// does not say which one: the one there is CAN data of, and with data of both the one whose
    /// data fits the clip's own telemetry better. When that does not tell either, the name's
    /// usual time, as before. `real`: the clip's file, when it may be read.
    pub fn start_for(&self, v: &Car, keys: &[String], name: &str, real: Option<&Path>) -> Option<f64> {
        let (one, other) = super::prune::starts_of(v, name)?;
        let (Some(other), false) = (other, keys.is_empty()) else { return Some(one) };
        let front = real.map(front_of);
        let id = front.clone().map(|f| (Self::keys_tag(keys), f));
        if let Some(t) = id.as_ref().and_then(|id| self.passes.lock().unwrap().get(id).copied()) {
            return Some(t);
        }
        let has = |t: f64| (self.series)(keys, t - SEARCH_MS, t + 60_000.0 + SEARCH_MS).values().any(|p| !p.is_empty());
        let start = match (has(one), has(other), &front) {
            (true, true, Some(f)) => {
                let (a, b) = (self.estimate(keys, f, one), self.estimate(keys, f, other));
                // (a file that does not answer now: not remembered)
                if a.failed || b.failed {
                    return Some(one);
                }
                let fit = |e: &Estimate| (["clock", "speed"].iter().position(|m| *m == e.result.method).unwrap_or(2), e.result.matches);
                if fit(&b) > fit(&a) { other } else { one }
            }
            (false, true, _) => other,
            _ => one,
        };
        if let Some(id) = id {
            self.passes.lock().unwrap().insert(id, start);
        }
        Some(start)
    }

    /// forClip: a clip's sync (worked out on its own now, for its whole drive in the background).
    pub fn for_clip(self: &Arc<Self>, v: &Car, keys: &[String], real: &Path, start: f64) -> Option<Value> {
        if keys.is_empty() {
            return None;
        }
        let front = front_of(real);
        let stamp = stamp_of(&front)?;
        let key = Self::store_key(keys);
        let rel = Self::rel_of(v, &front);
        let at = match (&rel, &v.root) {
            (Some(r), Some(root)) => root.join(r).to_string_lossy().into_owned(),
            _ => front.to_string_lossy().into_owned(),
        };
        let tag = Self::keys_tag(keys);
        let late = rel.as_ref().and_then(|r| self.late_of(v, r));
        let had = self.with_store(&key, |d| d["clips"].get(&at).cloned());
        if let Some(h) = had {
            if h.get("stamp").and_then(|x| x.as_str()) == Some(stamp.as_str()) && h.get("keys").and_then(|x| x.as_str()) == Some(tag.as_str()) && h.get("start").and_then(|x| x.as_f64()) == Some(start) && late_in(&h) == late {
                if !json::truthy(h.get("drive")) {
                    if let Some(r) = &rel {
                        self.queue(v, r);
                    }
                }
                return h.get("sync").cloned();
            }
        }
        let (from, est) = self.estimate_late(keys, &front, start, late);
        let sync = est.result.clone().shifted(from - start).to_json();
        if est.failed {
            return Some(sync);
        }
        let rec = rel.as_ref().and_then(|r| self.recording_id(v, r));
        let mut entry = json!({ "stamp": stamp, "keys": tag, "start": n(start), "end": n(from + if est.dur != 0.0 { est.dur } else { 60_000.0 }), "rec": rec, "drive": !est.has_can, "sync": sync.clone() });
        if let Some(l) = late {
            entry["late"] = json!(l);
        }
        self.with_store(&key, |d| d["clips"].as_object_mut().unwrap().insert(at.clone(), entry));
        self.save(&key);
        if est.has_can {
            if let Some(r) = &rel {
                self.queue(v, r);
            }
        }
        Some(sync)
    }

    fn queue(self: &Arc<Self>, v: &Car, rel: &str) {
        let Some(id) = self.recording_id(v, rel) else { return };
        self.enqueue(v, rel, &id);
    }

    /// The first recording that lists a clip. A front clip's is kept with the car's spans; any
    /// other clip is looked for in the scan itself, a copy of the car's whole file list.
    fn recording_id(&self, v: &Car, rel: &str) -> Option<String> {
        if let Some(id) = self.spans_of(v).and_then(|s| s.fronts.get(rel).cloned()) {
            return Some(id.to_string());
        }
        let scan = self.ctx.scan_of(&v.id)?;
        scan.recordings.into_iter().find(|r| r.clip_rels.iter().any(|x| x == rel)).map(|r| r.id)
    }

    fn enqueue(self: &Arc<Self>, v: &Car, rel: &str, rec_id: &str) {
        let id = format!("{}|{}", v.id, rec_id);
        {
            let mut t = self.todo.lock().unwrap();
            if !t.contains_key(&id) {
                t.insert(id, (v.id.clone(), rel.to_string()));
            }
            self.status.lock().unwrap().2 = t.len();
        }
        self.run();
    }

    fn run(self: &Arc<Self>) {
        {
            let mut r = self.running.lock().unwrap();
            if *r {
                return;
            }
            *r = true;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            me.status.lock().unwrap().0 = true;
            loop {
                let job = {
                    let mut t = me.todo.lock().unwrap();
                    let j = t.shift_remove_index(0);
                    me.status.lock().unwrap().2 = t.len();
                    j
                };
                let Some((_, (vid, rel))) = job else { break };
                match me.solve_recording(&vid, &rel) {
                    Ok(()) => me.status.lock().unwrap().1 += 1,
                    Err(e) => {
                        me.ctx.log("warn", &format!("CAN sync: {}", e));
                        me.status.lock().unwrap().3 = Some(e);
                    }
                }
            }
            *me.running.lock().unwrap() = false;
            me.status.lock().unwrap().0 = false;
            me.cv.notify_all();
            if !me.todo.lock().unwrap().is_empty() {
                me.run();
            }
        });
    }

    fn solve_recording(&self, vid: &str, rel: &str) -> Result<(), String> {
        let Some(v) = self.ctx.vehicle(vid) else { return Ok(()) };
        let keys = (self.keys_for)(vid);
        if keys.is_empty() {
            return Ok(());
        }
        let Some((rec_id, mut fronts)) = self.recording_of(&v, rel) else { return Ok(()) };
        if fronts.is_empty() {
            return Ok(());
        }
        for c in &mut fronts {
            let name = c.rel.rsplit('/').next().unwrap_or(&c.rel);
            c.start = self.start_for(&v, &keys, name, Some(&c.real)).unwrap_or(c.start);
        }
        fronts.sort_by(|a, b| a.start.total_cmp(&b.start));
        let rels: Vec<&str> = fronts.iter().map(|c| c.rel.as_str()).collect();
        let lates = self.ctx.lates(vid, &rels);
        let mut meta: Vec<Solved> = Vec::new();
        let mut dc: Vec<DriveClip> = Vec::new();
        for (c, late) in fronts.iter().zip(lates) {
            while !(self.idle)() {
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            let Some(stamp) = stamp_of(&c.real) else { continue };
            let (from, est) = self.estimate_late(&keys, &c.real, c.start, late);
            meta.push(Solved { real: c.real.clone(), start: c.start, from, late, stamp, dur: if est.dur != 0.0 { est.dur } else { 60_000.0 }, failed: est.failed });
            dc.push(DriveClip { start: from, est });
            if self.pause_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(self.pause_ms));
            }
        }
        let is_late: Vec<bool> = meta.iter().map(|m| m.late.is_some()).collect();
        // (each offset counted from the clip's name again)
        let results: Vec<_> = solve_drive_late(dc, &is_late).into_iter().zip(&meta).map(|(r, m)| r.shifted(m.from - m.start)).collect();
        let key = Self::store_key(&keys);
        let tag = Self::keys_tag(&keys);
        self.with_store(&key, |d| {
            let m = d["clips"].as_object_mut().unwrap();
            for (c, r) in meta.iter().zip(&results) {
                if c.failed {
                    continue;
                }
                let mut entry = json!({ "stamp": c.stamp, "keys": tag, "start": n(c.start), "end": n(c.from + c.dur), "rec": rec_id, "drive": true, "sync": r.to_json() });
                if let Some(l) = c.late {
                    entry["late"] = json!(l);
                }
                m.insert(c.real.to_string_lossy().into_owned(), entry);
            }
        });
        self.save(&key);
        if let Some(best) = results.iter().find(|r| r.method == "edges-drive") {
            self.ctx.log(
                "info",
                &format!("CAN sync: {}'s drive: {} ms, {} edges, ±{} ms", rel.rsplit('/').next().unwrap_or(rel), json::num_str(best.offset_ms), best.matches, best.spread_ms.map(json::num_str).unwrap_or_else(|| "null".into())),
            );
        }
        Ok(())
    }

    /// The car's recordings, worked out once per scan result (its generation) and time zone:
    /// `indexed` asks for each log, up to hundreds in a row, and a clip's page for each clip not
    /// matched with its drive yet, and the scan is a copy of the car's whole file list.
    fn spans_of(&self, v: &Car) -> Option<Arc<Spans>> {
        v.root.as_ref()?;
        let generation = self.ctx.scan_generation(&v.id)?;
        if let Some(s) = self.spans.lock().unwrap().get(&v.id) {
            if s.generation == generation && s.zone == v.timezone {
                return Some(s.clone());
            }
        }
        let s = Arc::new(Spans::of(v, &self.ctx.scan_of(&v.id)?));
        self.spans.lock().unwrap().insert(v.id.clone(), s.clone());
        Some(s)
    }

    /// indexed: a log was indexed; the drives it covers are worked out again.
    pub fn indexed(self: &Arc<Self>, key: &str, from: f64, to: f64) {
        if !from.is_finite() || !to.is_finite() {
            return;
        }
        self.passes.lock().unwrap().clear();
        let mut cars = Vec::new();
        let mut stores: Vec<String> = vec![key.to_string()];
        for v in self.ctx.vehicles() {
            let keys = (self.keys_for)(&v.id);
            if !keys.iter().any(|k| k == key) {
                continue;
            }
            let sk = Self::store_key(&keys);
            if !stores.contains(&sk) {
                stores.push(sk);
            }
            cars.push(v);
        }
        for k in &stores {
            self.forget(k, from, to);
        }
        for v in cars {
            let Some(spans) = self.spans_of(&v) else { continue };
            for r in spans.over(from, to) {
                // (scanned again meanwhile: the recording is looked up in the new result)
                if self.ctx.scan_generation(&v.id) == Some(spans.generation) {
                    self.enqueue(&v, &r.rel, &r.id);
                } else {
                    self.queue(&v, &r.rel);
                }
            }
        }
    }

    fn forget(&self, key: &str, from: f64, to: f64) {
        let changed = self.with_store(key, |d| {
            let m = d["clips"].as_object_mut().unwrap();
            let mut recs: Vec<String> = Vec::new();
            let mut lone: Vec<String> = Vec::new();
            for (real, e) in m.iter() {
                let end = e.get("end").and_then(|x| x.as_f64()).unwrap_or(f64::NAN);
                let start = e.get("start").and_then(|x| x.as_f64()).unwrap_or(f64::NAN) - late_ms(late_in(e));
                if end >= from - 60_000.0 && start <= to + 60_000.0 {
                    match e.get("rec").and_then(|r| r.as_str()).filter(|r| !r.is_empty()) {
                        Some(r) => recs.push(r.to_string()),
                        None => lone.push(real.clone()),
                    }
                }
            }
            let before = m.len();
            m.retain(|real, e| !(lone.contains(real) || e.get("rec").and_then(|r| r.as_str()).filter(|r| !r.is_empty()).is_some_and(|r| recs.iter().any(|x| x == r))));
            m.len() != before
        });
        if changed {
            self.save(key);
        }
    }

    pub fn status(&self) -> Value {
        let s = self.status.lock().unwrap();
        json!({ "running": s.0, "drives": s.1, "pending": s.2, "lastError": s.3 })
    }

    /// Once the background is done (for tests).
    pub fn settled(&self) {
        let mut r = self.running.lock().unwrap();
        while *r {
            r = self.cv.wait(r).unwrap();
        }
    }
}

#[cfg(test)]
mod span_tests {
    use super::super::ctx::{FootFile, Rec};
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    struct Counted {
        scan: Mutex<Scan>,
        generation: AtomicU64,
        zone: Mutex<String>,
        copies: AtomicUsize,
    }
    impl CanCtx for Counted {
        fn data_dir(&self) -> PathBuf {
            std::env::temp_dir()
        }
        fn setting(&self, _: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn set_setting(&self, _: &str, _: Value) -> Result<(), String> {
            Ok(())
        }
        fn vehicles(&self) -> Vec<Car> {
            vec![Car { id: "car1".into(), name: "Car".into(), timezone: self.zone.lock().unwrap().clone(), root: Some("/none".into()), studio_root: None, car: None }]
        }
        fn scan_of(&self, _: &str) -> Option<Scan> {
            self.copies.fetch_add(1, Ordering::SeqCst);
            Some(Scan { generation: self.generation.load(Ordering::SeqCst), ..self.scan.lock().unwrap().clone() })
        }
        fn scan_generation(&self, _: &str) -> Option<u64> {
            Some(self.generation.load(Ordering::SeqCst))
        }
        fn rescan(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn announce(&self, _: &str) {}
        fn audit(&self, _: &str, _: &str) {}
        fn log(&self, _: &str, _: &str) {}
    }

    /// Recordings of minutes across midnight and the hour that comes twice in Chicago, out of
    /// order, one clip in two of them, one recording without a front clip.
    fn catalogue() -> Scan {
        let clip = |day: &str, time: &str, cam: &str| format!("RecentClips/{day}/{day}_{time}-00-{cam}.mp4");
        let recs = vec![
            ("late", vec![clip("2026-11-01", "00-01", "front"), clip("2026-10-31", "23-58", "front"), clip("2026-10-31", "23-58", "back")]),
            ("twice", vec![clip("2026-11-01", "01-30", "front"), clip("2026-11-01", "01-31", "front")]),
            ("again", vec![clip("2026-11-01", "01-30", "front"), clip("2026-11-01", "03-10", "front")]),
            ("rear", vec![clip("2026-11-01", "01-32", "back")]),
            ("noon", vec![clip("2026-11-01", "12-00", "front")]),
        ];
        let files = recs.iter().flat_map(|r| r.1.iter()).map(|rel| FootFile { rel: rel.clone(), kind: "clip".into(), camera: Some(if rel.ends_with("-front.mp4") { "front" } else { "back" }.into()) }).collect();
        let recordings = recs.into_iter().map(|(id, clip_rels)| Rec { id: id.into(), clip_rels, start_key: None }).collect();
        Scan { scanned: true, files, recordings, ..Default::default() }
    }

    fn sync() -> (Arc<CanSync>, Arc<Counted>) {
        sync_of(vec!["abcdef123456".to_string()])
    }
    fn sync_of(keys: Vec<String>) -> (Arc<CanSync>, Arc<Counted>) {
        let ctx = Arc::new(Counted { scan: Mutex::new(catalogue()), generation: AtomicU64::new(1), zone: Mutex::new("America/Chicago".into()), copies: AtomicUsize::new(0) });
        // (a folder with no sync.json of its own: nothing is forgotten, so nothing is written)
        let dir = std::env::temp_dir().join(format!("can-sync-spans-none-{}", std::process::id()));
        (Arc::new(CanSync::new(dir, ctx.clone(), Box::new(|_, _, _| IndexMap::new()), Box::new(move |_| keys.clone()))), ctx)
    }

    #[test]
    fn many_logs_copy_the_scan_once() {
        let (sync, ctx) = sync();
        let far = super::super::tz::utc_ms(2026, 1, 1, 0, 0, 0) as f64;
        let hundred = || (0..100).for_each(|m| sync.indexed("abcdef123456", far + m as f64 * 60_000.0, far + (m + 1) as f64 * 60_000.0));
        let copies = || ctx.copies.load(Ordering::SeqCst);
        hundred();
        assert_eq!(copies(), 1);
        // another scan result, another time zone: worked out again, once
        ctx.generation.fetch_add(1, Ordering::SeqCst);
        hundred();
        assert_eq!(copies(), 2);
        *ctx.zone.lock().unwrap() = "Europe/Berlin".into();
        hundred();
        assert_eq!(copies(), 3);
    }

    #[test]
    fn clips_asked_for_again_and_again_copy_the_scan_once() {
        // (no CAN keys: the background has nothing to do, so every copy is one of the asking)
        let (sync, ctx) = sync_of(Vec::new());
        let car = ctx.vehicles().remove(0);
        let copies = || ctx.copies.load(Ordering::SeqCst);
        let scan = catalogue();
        let front = scan.recordings[1].clip_rels[0].clone();
        (0..100).for_each(|_| sync.queue(&car, &front));
        assert_eq!(copies(), 1);
        ctx.generation.fetch_add(1, Ordering::SeqCst);
        (0..100).for_each(|_| sync.queue(&car, &front));
        assert_eq!(copies(), 2);
        // every clip gets the first recording that lists it, whether or not it is a front clip
        for rel in scan.recordings.iter().flat_map(|r| &r.clip_rels) {
            let walk = scan.recordings.iter().find(|r| r.clip_rels.contains(rel)).map(|r| r.id.clone());
            assert!(walk.is_some());
            assert_eq!(sync.recording_id(&car, rel), walk, "{rel}");
        }
        assert_eq!(sync.recording_id(&car, &front).as_deref(), Some("twice"));
        assert_eq!(sync.recording_id(&car, "RecentClips/2026-11-01/2026-11-01_05-00-00-front.mp4"), None);
        sync.settled();
    }

    #[test]
    fn the_recordings_found_are_those_of_a_walk_through_the_whole_scan() {
        let (sync, ctx) = sync();
        let car = ctx.vehicles().remove(0);
        let scan = ctx.scan_of("car1").unwrap();
        let spans = sync.spans_of(&car).unwrap();
        let cams = CanSync::cams(&scan);
        let mut found = 0;
        let from0 = super::super::tz::utc_ms(2026, 11, 1, 4, 0, 0) as f64;
        // (every 5 minutes from an hour before midnight in Chicago to the next evening)
        for step in 0..240 {
            let from = from0 + step as f64 * 300_000.0;
            let to = from + 32.0 * 60_000.0;
            let mut walk = Vec::new();
            for rec in &scan.recordings {
                let fronts = CanSync::fronts_of(&car, &rec.clip_rels, &cams);
                if fronts.is_empty() || fronts[0].start > to + 60_000.0 || fronts[fronts.len() - 1].start + 60_000.0 < from {
                    continue;
                }
                let rel = fronts[0].rel.clone();
                let id = scan.recordings.iter().find(|r| r.clip_rels.contains(&rel)).unwrap().id.clone();
                walk.push((rel, id));
            }
            let kept: Vec<(String, String)> = spans.over(from, to).map(|r| (r.rel.clone(), r.id.clone())).collect();
            assert_eq!(kept, walk, "step {step}");
            found += kept.len();
        }
        assert!(found > 0);
        // the clip in two recordings goes by the first of them
        assert_eq!(spans.list.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["late", "twice", "twice", "noon"]);
    }
}

#[cfg(test)]
mod pass_tests {
    use super::*;

    struct NoCtx;
    impl CanCtx for NoCtx {
        fn data_dir(&self) -> PathBuf {
            std::env::temp_dir()
        }
        fn setting(&self, _: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn set_setting(&self, _: &str, _: Value) -> Result<(), String> {
            Ok(())
        }
        fn vehicles(&self) -> Vec<Car> {
            Vec::new()
        }
        fn scan_of(&self, _: &str) -> Option<Scan> {
            None
        }
        fn rescan(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn share_healthy(&self, _: &str) -> bool {
            true
        }
        fn announce(&self, _: &str) {}
        fn audit(&self, _: &str, _: &str) {}
    }

    #[test]
    fn a_clip_of_the_hour_that_comes_twice_starts_where_its_can_data_is() {
        let utc = |h| super::super::tz::utc_ms(2026, 11, 1, h, 30, 0) as f64;
        let start = |data_at: Option<f64>, name: &str| {
            let series: SeriesFn = Box::new(move |_, from, to| data_at.filter(|t| *t >= from && *t <= to).map(|t| ("DI_vehicleSpeed".to_string(), vec![(t, 1.0)])).into_iter().collect());
            let sync = CanSync::new(std::env::temp_dir(), Arc::new(NoCtx), series, Box::new(|_| Vec::new()));
            let car = Car { id: "car1".into(), name: "Car".into(), timezone: "America/Chicago".into(), root: None, studio_root: None, car: None };
            sync.start_for(&car, &["abcdef123456".to_string()], name, None)
        };
        const CLIP: &str = "2026-11-01_01-30-00-front.mp4";
        assert_eq!(start(Some(utc(6) + 5000.0), CLIP), Some(utc(6)), "the first pass");
        assert_eq!(start(Some(utc(7) + 5000.0), CLIP), Some(utc(7)), "the second");
        assert_eq!(start(None, CLIP), Some(utc(6)), "no data: as before");
        // any other hour has one time
        assert_eq!(start(Some(utc(7)), "2026-11-01_03-30-00-front.mp4"), Some(utc(9)));
        assert_eq!(start(None, "notes.txt"), None);
    }
}

#[cfg(test)]
mod late_tests {
    use super::super::ctx::{FootFile, Rec};
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    const KEY: &str = "abcdef123456";
    /// named 25 s late; the next clip follows it
    const LATE: &str = "RecentClips/2026-03-02/2026-03-02_13-00-51-front.mp4";
    const NEXT: &str = "RecentClips/2026-03-02/2026-03-02_13-01-26-front.mp4";

    /// The car's speed (km/h) at a UTC time.
    fn speed(ms: f64) -> f64 {
        let s = (ms / 1000.0) % 100_000.0;
        60.0 + 14.0 * (s / 7.0).sin() + 10.0 * (s / 2.3).sin() + 8.0 * (s / 4.1).sin()
    }
    fn named(rel: &str) -> f64 {
        super::super::prune::start_of(&car(Path::new("/none")), rel.rsplit('/').next().unwrap()).unwrap()
    }
    fn car(root: &Path) -> Car {
        Car { id: "car1".into(), name: "Car".into(), timezone: String::new(), root: Some(root.to_path_buf()), studio_root: None, car: None }
    }

    struct Drive {
        root: PathBuf,
        /// what the server knows of LATE, and where its footage really starts
        late: Mutex<Option<u32>>,
        starts: f64,
        reads: AtomicUsize,
    }
    impl CanCtx for Drive {
        fn data_dir(&self) -> PathBuf {
            self.root.clone()
        }
        fn setting(&self, _: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn set_setting(&self, _: &str, _: Value) -> Result<(), String> {
            Ok(())
        }
        fn vehicles(&self) -> Vec<Car> {
            vec![car(&self.root)]
        }
        fn scan_of(&self, _: &str) -> Option<Scan> {
            let files = [LATE, NEXT].iter().map(|r| FootFile { rel: r.to_string(), kind: "clip".into(), camera: Some("front".into()) }).collect();
            Some(Scan { scanned: true, files, recordings: vec![Rec { id: "drive".into(), clip_rels: vec![LATE.into(), NEXT.into()], start_key: None }], ..Default::default() })
        }
        fn lates(&self, _: &str, rels: &[&str]) -> Vec<Option<u32>> {
            let late = *self.late.lock().unwrap();
            rels.iter().map(|r| late.filter(|_| *r == LATE)).collect()
        }
        fn rescan(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn announce(&self, _: &str) {}
        fn audit(&self, _: &str, _: &str) {}
        fn log(&self, _: &str, _: &str) {}
        fn telemetry(&self, real: &Path) -> Result<Value, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let start = if real.ends_with(LATE) { self.starts } else { named(NEXT) + 400.0 };
            let frames: Vec<Value> = (0..1200)
                .map(|i| {
                    let t = i as f64 * 50.0;
                    let mut b = vec![0x25u8];
                    b.extend_from_slice(&((speed(start + t) / 3.6) as f32).to_le_bytes());
                    json!([t, super::super::trust::base64(&b)])
                })
                .collect();
            Ok(json!({ "frames": frames }))
        }
    }

    /// The two clips on disk, LATE's footage starting at `starts`, and CAN data of the whole hour.
    fn drive(late: Option<u32>, starts: f64) -> (Arc<CanSync>, Arc<Drive>) {
        static N: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!("can-sync-late-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&root);
        for rel in [LATE, NEXT] {
            std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            std::fs::write(root.join(rel), rel).unwrap();
        }
        let ctx = Arc::new(Drive { root: root.clone(), late: Mutex::new(late), starts, reads: AtomicUsize::new(0) });
        let series: SeriesFn = Box::new(|_, from, to| {
            let pts: Vec<(f64, f64)> = ((from / 100.0).ceil() as i64..=(to / 100.0).floor() as i64).map(|i| i as f64 * 100.0).map(|t| (t, speed(t))).collect();
            IndexMap::from([("DI_vehicleSpeed".to_string(), pts)])
        });
        let mut sync = CanSync::new(root.join("can-index"), ctx.clone(), series, Box::new(|_| vec![KEY.to_string()]));
        sync.pause_ms = 0;
        (Arc::new(sync), ctx)
    }
    fn ask(sync: &Arc<CanSync>, ctx: &Drive, rel: &str) -> f64 {
        let got = sync.for_clip(&car(&ctx.root), &[KEY.to_string()], &ctx.root.join(rel), named(rel)).unwrap();
        got["offsetMs"].as_f64().unwrap()
    }
    fn kept(sync: &CanSync, ctx: &Drive, rel: &str) -> Value {
        sync.with_store(KEY, |d| d["clips"][&*ctx.root.join(rel).to_string_lossy()].clone())
    }
    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 30.0
    }

    #[test]
    fn a_late_clip_is_matched_at_its_real_start_and_an_old_entry_is_made_again_once() {
        let real = named(LATE) - 24_600.0;
        // before: nothing within 10 s of the name
        let (sync, ctx) = drive(None, real);
        assert_eq!(ask(&sync, &ctx, LATE), 0.0);
        sync.settled();
        assert!(kept(&sync, &ctx, LATE).get("late").is_none());
        let next = kept(&sync, &ctx, NEXT);
        assert!(near(next["sync"]["offsetMs"].as_f64().unwrap(), 400.0));
        // the server learns it is late: asked again, found, and kept
        *ctx.late.lock().unwrap() = Some(25);
        assert!(near(ask(&sync, &ctx, LATE), -24_600.0));
        sync.settled();
        let e = kept(&sync, &ctx, LATE);
        assert_eq!((e["late"].as_u64(), e["start"].as_f64(), e["drive"].as_bool()), (Some(25), Some(named(LATE)), Some(true)));
        assert!(near(e["sync"]["offsetMs"].as_f64().unwrap(), -24_600.0));
        // the clip beside it is as it was
        assert_eq!(kept(&sync, &ctx, NEXT), next);
        let reads = ctx.reads.load(Ordering::SeqCst);
        assert!(near(ask(&sync, &ctx, LATE), -24_600.0));
        ask(&sync, &ctx, NEXT);
        sync.settled();
        assert_eq!(ctx.reads.load(Ordering::SeqCst), reads, "made again once");
        let _ = std::fs::remove_dir_all(&ctx.root);
    }

    /// Converts LATE in place (`text`: its new bytes); its size and time before, and the new file.
    fn convert(ctx: &Drive, text: &str) -> (u64, f64, crate::scanner::ClipIdentity) {
        let clip = ctx.root.join(LATE);
        let md = std::fs::metadata(&clip).unwrap();
        std::fs::write(&clip, text).unwrap();
        (md.len(), super::super::util::mtime_ms(&md), crate::scanner::ClipIdentity::of(&std::fs::metadata(&clip).unwrap()))
    }

    #[test]
    fn a_clip_converted_in_place_keeps_its_match_only_when_its_times_are_exact() {
        let (sync, ctx) = drive(None, named(LATE) + 400.0);
        let clip = ctx.root.join(LATE);
        ask(&sync, &ctx, LATE);
        sync.settled();
        let before = kept(&sync, &ctx, LATE);
        assert_eq!(before["drive"], json!(true));
        let reads = || ctx.reads.load(Ordering::SeqCst);
        let had = reads();
        let (size, mtime, new) = convert(&ctx, "smaller");
        // not exact, or not the original the match was made from, or not the file told of
        sync.clip_replaced(&clip, size, mtime, new, false);
        sync.clip_replaced(&clip, size + 1, mtime, new, true);
        sync.clip_replaced(&clip, size, mtime + 1000.0, new, true);
        let mut larger = new;
        larger.size += 1;
        sync.clip_replaced(&clip, size, mtime, larger, true);
        assert_eq!(kept(&sync, &ctx, LATE), before);
        assert!(sync.unsaved.lock().unwrap().is_empty());
        // as told: the same match, with nothing read or queued
        sync.clip_replaced(&clip, size, mtime, new, true);
        let mut want = before.clone();
        want["stamp"] = json!(stamp_of(&clip).unwrap());
        assert_ne!(want, before);
        assert_eq!(kept(&sync, &ctx, LATE), want);
        assert!(near(ask(&sync, &ctx, LATE), 400.0));
        sync.settled();
        assert_eq!(reads(), had);
        // converted again with other times: matched again
        let (size, mtime, new) = convert(&ctx, "smaller still, other times");
        sync.clip_replaced(&clip, size, mtime, new, false);
        assert!(near(ask(&sync, &ctx, LATE), 400.0));
        sync.settled();
        assert!(reads() > had);
        let _ = std::fs::remove_dir_all(&ctx.root);
    }

    #[test]
    fn a_same_length_substitute_gets_no_can_match() {
        let (sync, ctx) = drive(None, named(LATE) + 400.0);
        let clip = ctx.root.join(LATE);
        ask(&sync, &ctx, LATE);
        sync.settled();
        let before = kept(&sync, &ctx, LATE);
        let (size, mtime, new) = convert(&ctx, "smaller");
        let other = ctx.root.join("other");
        std::fs::write(&other, b"another").unwrap();
        std::fs::rename(other, &clip).unwrap();
        sync.clip_replaced(&clip, size, mtime, new, true);
        assert_eq!(kept(&sync, &ctx, LATE), before);
        assert!(sync.unsaved.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&ctx.root);
    }

    #[test]
    fn many_replaced_clips_are_written_together() {
        let (sync, ctx) = drive(None, named(LATE) + 400.0);
        let clip = ctx.root.join(LATE);
        ask(&sync, &ctx, LATE);
        sync.settled();
        let file = sync.file_of(KEY);
        let on_disk = || std::fs::read_to_string(&file).unwrap();
        let before = on_disk();
        for text in ["one", "two and", "three and more"] {
            let (size, mtime, new) = convert(&ctx, text);
            sync.clip_replaced(&clip, size, mtime, new, true);
        }
        let last = stamp_of(&clip).unwrap();
        assert_eq!(kept(&sync, &ctx, LATE)["stamp"], json!(last));
        assert_eq!(on_disk(), before, "written a while after the first, not for each");
        assert_eq!(sync.unsaved.lock().unwrap().len(), 1);
        sync.save_waiting();
        assert!(on_disk().contains(&last));
        let _ = std::fs::remove_dir_all(&ctx.root);
    }

    #[test]
    fn a_clear_match_at_the_name_stays_when_the_real_start_has_none() {
        let (sync, ctx) = drive(Some(25), named(LATE) + 400.0);
        assert!(near(ask(&sync, &ctx, LATE), 400.0));
        sync.settled();
        assert!(near(ask(&sync, &ctx, LATE), 400.0));
        sync.settled();
        assert_eq!(ctx.reads.load(Ordering::SeqCst), 3, "one alone, two with the drive");
        assert_eq!(kept(&sync, &ctx, LATE)["late"], json!(25));
        let _ = std::fs::remove_dir_all(&ctx.root);
    }

    #[test]
    fn without_a_match_a_late_clip_stands_at_its_real_start() {
        // (neither the name nor 25 s before it is within 10 s of the footage's CAN data)
        let (sync, ctx) = drive(Some(25), named(LATE) + 17_000.0);
        assert_eq!(ask(&sync, &ctx, LATE), -25_000.0);
        sync.settled();
        let _ = std::fs::remove_dir_all(&ctx.root);
    }
}
