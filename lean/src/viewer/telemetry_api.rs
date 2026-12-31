//! /api/telemetry (server/telemetry.js Telemetry.forFile): a clip's records
//! for the dashboard, [timestamp ms, base64 record] per frame, read with
//! telemetry.rs and cached under DATA_PATH/telemetry by file, size and
//! modification time (the Node server's names: sha1 of "t2|path|size|mtime"),
//! so a converted clip (new size and time) is read again. At most
//! `telemetryReads` clips are read at once; the cache keeps the newest 4,000.
//!
//! The line on a map (?every=8) needs every 8th frame alone: it is read and
//! cached by itself (<key>-8.json) until the whole clip is.

use super::js;
use bytes::Bytes;
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_FILE: u64 = 1024 * 1024 * 1024;
const MAX_CACHE_FILES: usize = 4000;

/// scanner.js limiter: at most max() at once, read each time. Who waits for the clip on the
/// screen goes first, then the lines on the map (every clip of a day), then background readers
/// (the speed index's full reads): each waits while one before it waits, and may take one slot
/// over max() while readers after it hold them all.
pub struct Limiter {
    max: Box<dyn Fn() -> usize + Send + Sync>,
    busy: Mutex<Busy>,
    freed: Condvar,
}

/// Who a slot is for, the first to go first.
#[derive(Clone, Copy, PartialEq)]
enum For {
    Screen,
    Line,
    Background,
}

#[derive(Default)]
struct Busy {
    /// reads now, and of those the ones for a line on a map and in the background
    now: usize,
    line: usize,
    background: usize,
    /// waiting for a slot: for the screen, for a line on a map, in the background
    waiting: usize,
    line_waiting: usize,
    background_waiting: usize,
}

impl Busy {
    fn waiting_for(&mut self, who: For) -> &mut usize {
        match who {
            For::Screen => &mut self.waiting,
            For::Line => &mut self.line_waiting,
            For::Background => &mut self.background_waiting,
        }
    }

    fn room(&self, who: For, max: usize) -> bool {
        // (reads that go as soon as this one or sooner: one more may start while they are fewer
        // than max, but never more than one over it in all)
        let (first, ahead) = match who {
            For::Screen => (true, self.now - self.line - self.background),
            For::Line => (self.waiting == 0, self.now - self.background),
            For::Background => (self.waiting == 0 && self.line_waiting == 0, self.now),
        };
        first && (self.now < max || (ahead < max && self.now < max + 1))
    }

    /// One read more of these, or one less.
    fn count(&mut self, who: For, more: bool) {
        let step = |n: &mut usize| if more { *n += 1 } else { *n -= 1 };
        step(&mut self.now);
        match who {
            For::Screen => {}
            For::Line => step(&mut self.line),
            For::Background => step(&mut self.background),
        }
    }
}

pub struct Slot<'a>(&'a Limiter, For);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.busy.lock().unwrap().count(self.1, false);
        self.0.freed.notify_all();
    }
}

impl Limiter {
    pub fn new(max: impl Fn() -> usize + Send + Sync + 'static) -> Arc<Limiter> {
        Arc::new(Limiter { max: Box::new(max), busy: Mutex::new(Busy::default()), freed: Condvar::new() })
    }
    /// Wait for a free slot; it is given back when the slot is dropped.
    pub fn take(&self) -> Slot<'_> {
        self.take_by(For::Screen, None).expect("waits until there is one")
    }
    /// take(), but None when no slot came free by `until` (one free now is given even after it).
    pub fn take_until(&self, until: Instant) -> Option<Slot<'_>> {
        self.take_by(For::Screen, Some(until))
    }
    /// take_until() for a line on a map: after those who wait for the clip on the screen.
    pub fn take_line_until(&self, until: Instant) -> Option<Slot<'_>> {
        self.take_by(For::Line, Some(until))
    }
    /// A slot for background reading: only while nobody waits for one of the others.
    pub fn take_background(&self) -> Slot<'_> {
        self.take_by(For::Background, None).expect("waits until there is one")
    }
    fn take_by(&self, who: For, until: Option<Instant>) -> Option<Slot<'_>> {
        let mut b = self.busy.lock().unwrap();
        *b.waiting_for(who) += 1;
        let got = loop {
            if b.room(who, (self.max)().max(1)) {
                break true;
            }
            b = match until {
                None => self.freed.wait(b).unwrap(),
                Some(until) => {
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break false;
                    }
                    self.freed.wait_timeout(b, left).unwrap().0
                }
            };
        };
        *b.waiting_for(who) -= 1;
        if got {
            b.count(who, true);
        }
        let last = *b.waiting_for(who) == 0;
        drop(b);
        if last && who != For::Background {
            // (those who go later wait for nobody to be waiting: a slot left free goes to them)
            self.freed.notify_all();
        }
        got.then(|| Slot(self, who))
    }
}

/// Requests that may wait for their turn at once, in all and for one caller. Each one waiting
/// holds a server thread, and the same threads check sessions and sign people in: past this a
/// request is told to try again instead.
pub const WAITING_MOST: usize = 100;
pub const WAITING_EACH: usize = 60;
/// How long a request waits in line before it is told to try again.
pub const LINE_WAIT: Duration = Duration::from_secs(30);

/// The places of requests that wait (see WAITING_MOST).
pub struct Places {
    most: usize,
    each: usize,
    held: Mutex<HashMap<String, usize>>,
}

/// A caller's place; given back when it is dropped.
pub struct Place<'a>(&'a Places, String);

impl Places {
    pub fn new(most: usize, each: usize) -> Places {
        Places { most, each, held: Mutex::new(HashMap::new()) }
    }
    /// A place for `who`; None when all are taken, or this caller has its share.
    pub fn take(&self, who: &str) -> Option<Place<'_>> {
        let mut held = self.held.lock().unwrap();
        if held.values().sum::<usize>() >= self.most || held.get(who).is_some_and(|n| *n >= self.each) {
            return None;
        }
        *held.entry(who.to_string()).or_insert(0) += 1;
        Some(Place(self, who.to_string()))
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut held = self.0.held.lock().unwrap();
        if let Some(n) = held.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                held.remove(&self.1);
            }
        }
    }
}

/// The answer to a request that found no place, or waited too long: never kept, and not "this
/// clip has none".
pub fn busy() -> Refused {
    Refused(503, "The server is busy reading other clips. Try again in a moment.".into())
}

pub fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Why there is no answer: (HTTP status, message)
#[derive(Debug, Clone)]
pub struct Refused(pub u16, pub String);

type Pending = Arc<(Mutex<Option<Result<Bytes, Refused>>>, Condvar)>;

pub struct Telemetry {
    pub dir: PathBuf,
    pub limit: Arc<Limiter>,
    pending: Mutex<HashMap<String, Pending>>,
    since_sweep: Mutex<usize>,
    /// the requests waiting for a clip that is not cached
    pub waiting: Places,
    /// how long one waits in line (LINE_WAIT)
    pub line_wait: Duration,
}

/// The records as the dashboard takes them: {"v":1,"frames":[[ms, base64], …]}
pub fn body_of(frames: &[(f64, Vec<u8>)]) -> String {
    text_of("{\"v\":1,\"frames\":[", frames)
}

/// The records of a line on a map, as every_8th writes them.
fn line_of(frames: &[(f64, Vec<u8>)]) -> String {
    text_of("{\"v\":1,\"every\":8,\"frames\":[", frames)
}

fn text_of(head: &str, frames: &[(f64, Vec<u8>)]) -> String {
    let mut s = String::from(head);
    for (i, (t, rec)) in frames.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push('[');
        s.push_str(&js::num(*t).to_string());
        s.push_str(",\"");
        s.push_str(&base64(rec));
        s.push_str("\"]");
    }
    s.push_str("]}");
    s
}

/// A body with every 8th frame and the last, for a line on a map. `"every":8` in it says so: a
/// page asks for this of any server, and thins the whole answer of an older one itself. None for
/// a body without frames (or not as body_of writes it): that one is answered as it is.
pub fn every_8th(body: &[u8]) -> Option<String> {
    let frames = std::str::from_utf8(body).ok()?.strip_prefix("{\"v\":1,\"frames\":[[")?.strip_suffix("]]}")?;
    // (a frame is a number and base64 text: neither holds a bracket)
    let frames: Vec<&str> = frames.split("],[").collect();
    let last = frames.len() - 1;
    let kept: Vec<&str> = frames.into_iter().enumerate().filter(|(i, _)| i % 8 == 0 || *i == last).map(|(_, f)| f).collect();
    Some(format!("{{\"v\":1,\"every\":8,\"frames\":[[{}]]}}", kept.join("],[")))
}

/// A whole body thinned for a line on a map (one without frames as it is).
fn thin(body: Bytes) -> Bytes {
    every_8th(&body).map_or(body, Bytes::from)
}

/// The name a clip's line is cached and read under.
fn line_name(key: &str) -> String {
    format!("{key}-8")
}

impl Telemetry {
    pub fn new(dir: PathBuf, limit: Arc<Limiter>) -> Telemetry {
        Telemetry { dir, limit, pending: Mutex::new(HashMap::new()), since_sweep: Mutex::new(0), waiting: Places::new(WAITING_MOST, WAITING_EACH), line_wait: LINE_WAIT }
    }

    /// Telemetry.key: the cache key of a file as it is now
    pub fn key(real: &Path, md: &std::fs::Metadata) -> String {
        let m = js::js_round(crate::scanner::ms_of(md.mtime(), md.mtime_nsec()));
        js::sha1_hex(format!("t2|{}|{}|{}", real.to_string_lossy(), md.size(), js::num(m)).as_bytes())
    }

    /// The file a clip's records are read from: itself, but for a front camera's file that does
    /// not open (the car lost power while writing it) the first of the same moment's other
    /// cameras that opens and has records, when any does. Err: the server is too busy to tell.
    /// `line`: asked for a line on a map (it waits its turn as one).
    pub fn source(&self, real: &Path, who: &str, line: bool) -> Result<PathBuf, Refused> {
        let opens = |p: &Path| std::fs::File::open(p).is_ok_and(|f| crate::mp4::open_tree(&f).is_ok());
        let own = || Ok(real.to_path_buf());
        let Some(stem) = real.to_str().and_then(|p| p.strip_suffix("-front.mp4")) else { return own() };
        let Ok((_, key)) = self.identity(real) else { return own() };
        // (records read from it before: it is fine)
        let none = body_of(&[]).len() as u64;
        let kept = |name: &str| std::fs::metadata(self.cache_file(name)).is_ok_and(|m| m.len() > none);
        if kept(&key) || kept(&line_name(&key)) || opens(real) {
            return own();
        }
        for cam in ["back", "left_repeater", "right_repeater", "left_pillar", "right_pillar"] {
            let p = PathBuf::from(format!("{stem}-{cam}.mp4"));
            if !std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) || !opens(&p) {
                continue;
            }
            let found = self.identity(&p).and_then(|(md, key)| if line { self.line(&p, &md, &key, who) } else { self.body(&p, &md, &key, who) });
            match found {
                Ok(body) if body.len() as u64 > none => return Ok(p),
                Err(e) if e.0 == 503 => return Err(e),
                _ => {}
            }
        }
        own()
    }

    /// (key, body) for a clip; real must already be checked.
    pub fn for_file(&self, real: &Path, who: &str) -> Result<(String, Bytes), Refused> {
        let (md, key) = self.identity(real)?;
        self.body(real, &md, &key, who).map(|body| (key, body))
    }

    /// A clip's metadata and key (its ETag) after for_file's checks: what a conditional
    /// request is answered with before anything else is read.
    pub fn identity(&self, real: &Path) -> Result<(std::fs::Metadata, String), Refused> {
        let md = std::fs::metadata(real).map_err(|_| Refused(500, "Internal error".into()))?;
        if !md.is_file() {
            return Err(Refused(404, "Not a file".into()));
        }
        if md.size() > MAX_FILE {
            return Err(Refused(413, "File too large".into()));
        }
        let key = Self::key(real, &md);
        Ok((md, key))
    }

    /// The body of a clip as identity() found it: the cached one, else read once for every
    /// request waiting for it (they share the one body). `who` asks: when too many wait, or the
    /// line does not move, the answer is busy().
    pub fn body(&self, real: &Path, md: &std::fs::Metadata, key: &str, who: &str) -> Result<Bytes, Refused> {
        if let Some(body) = self.cached(key) {
            return Ok(body);
        }
        self.once(key, who, |until| {
            let slot = self.limit.take_until(until).ok_or_else(busy)?;
            self.read_whole(Some(slot), real, md.size(), key)
        })
    }

    /// A clip's records for CAN matching: from the cache, or read and kept for everyone. It takes
    /// no slot, so the clip on the screen and the lines on the map never wait behind it; a page
    /// that asks for the same clip meanwhile shares this read.
    pub fn for_can(&self, real: &Path) -> Result<Bytes, Refused> {
        let (md, key) = self.identity(real)?;
        if let Some(body) = self.cached(&key) {
            return Ok(body);
        }
        self.once(&key, "can", |_| self.read_whole(None, real, md.size(), &key))
    }

    /// body() for a line on a map: every 8th frame and the last. Of a clip not read whole before,
    /// only those frames are read, where that does; it waits behind the clip on the screen.
    pub fn line(&self, real: &Path, md: &std::fs::Metadata, key: &str, who: &str) -> Result<Bytes, Refused> {
        let name = line_name(key);
        if let Some(body) = self.cached(key) {
            return Ok(thin(body));
        }
        if let Some(body) = self.cached(&name) {
            return Ok(body);
        }
        // (the whole clip is being read now: its answer does)
        let whole = self.pending.lock().unwrap().get(key).cloned();
        if let Some(job) = whole {
            let _place = self.waiting.take(who).ok_or_else(busy)?;
            return Self::answer_of(&job, Instant::now() + self.line_wait * 2).map(thin);
        }
        self.once(&name, who, |until| {
            let slot = self.limit.take_line_until(until).ok_or_else(busy)?;
            // (read whole while this one waited)
            if let Some(body) = self.cached(key) {
                return Ok(thin(body));
            }
            match crate::telemetry::read_every_8th(real, md.size()) {
                Some(frames) => {
                    drop(slot);
                    let body = Bytes::from(line_of(&frames));
                    self.keep(&name, &body);
                    Ok(body)
                }
                None => self.read_whole(Some(slot), real, md.size(), key).map(thin),
            }
        })
    }

    fn cache_file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.json"))
    }

    fn cached(&self, name: &str) -> Option<Bytes> {
        std::fs::read_to_string(self.cache_file(name)).ok().filter(|b| !b.is_empty()).map(Bytes::from)
    }

    /// Every record of a clip, read in this slot (CAN matching has none) and cached.
    fn read_whole(&self, slot: Option<Slot>, real: &Path, size: u64, key: &str) -> Result<Bytes, Refused> {
        let read = crate::telemetry::read_records(real, size);
        drop(slot);
        let body = match read {
            Ok(frames) => Bytes::from(body_of(&frames)),
            Err(crate::telemetry::Fail::Parse(_)) => Bytes::from(body_of(&[])),
            Err(crate::telemetry::Fail::Io(e)) => {
                eprintln!("GET /api/telemetry: {e}");
                return Err(Refused(500, "Internal error".into()));
            }
        };
        self.keep(key, &body);
        // (the line on a map is made from this one now)
        let _ = std::fs::remove_file(self.cache_file(&line_name(key)));
        Ok(body)
    }

    fn keep(&self, name: &str, body: &Bytes) {
        // (a file of its own each time: a clip may be read whole for its line and for itself at once)
        static WRITES: AtomicU64 = AtomicU64::new(0);
        let cached = self.cache_file(name);
        let _ = std::fs::create_dir_all(&self.dir);
        let tmp = PathBuf::from(format!("{}.{}.{}.tmp", cached.display(), std::process::id(), WRITES.fetch_add(1, Ordering::Relaxed)));
        if std::fs::write(&tmp, body).and_then(|_| std::fs::rename(&tmp, &cached)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        let mut n = self.since_sweep.lock().unwrap();
        *n += 1;
        if *n >= 100 {
            *n = 0;
            self.sweep();
        }
    }

    /// `read` once for every request asking for `name` meanwhile; it is told until when to wait
    /// in line.
    fn once(&self, name: &str, who: &str, read: impl FnOnce(Instant) -> Result<Bytes, Refused>) -> Result<Bytes, Refused> {
        let _place = self.waiting.take(who).ok_or_else(busy)?;
        let asked = Instant::now();
        let (job, mine) = {
            let mut p = self.pending.lock().unwrap();
            match p.get(name) {
                Some(j) => (j.clone(), false),
                None => {
                    let j: Pending = Arc::new((Mutex::new(None), Condvar::new()));
                    p.insert(name.to_string(), j.clone());
                    (j, true)
                }
            }
        };
        if mine {
            let out = read(asked + self.line_wait);
            // (out of the pending first: whoever asks from now on is not given a busy answer of before)
            self.pending.lock().unwrap().remove(name);
            *job.0.lock().unwrap() = Some(out);
            job.1.notify_all();
        }
        // (one who shares the job waits for its place in line and for the read)
        Self::answer_of(&job, asked + self.line_wait * 2)
    }

    fn answer_of(job: &Pending, until: Instant) -> Result<Bytes, Refused> {
        let mut r = job.0.lock().unwrap();
        while r.is_none() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(busy());
            }
            r = job.1.wait_timeout(r, left).unwrap().0;
        }
        r.clone().unwrap()
    }

    /// Keep the cache to the newest MAX_CACHE_FILES results.
    pub fn sweep(&self) {
        let Ok(list) = std::fs::read_dir(&self.dir) else { return };
        let mut names: Vec<(f64, PathBuf)> = list
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
            .map(|e| (e.metadata().map(|m| crate::scanner::ms_of(m.mtime(), m.mtime_nsec())).unwrap_or(0.0), e.path()))
            .collect();
        if names.len() <= MAX_CACHE_FILES {
            return;
        }
        names.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let n = names.len() - MAX_CACHE_FILES;
        for (_, p) in names.into_iter().take(n) {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_as_buffer_writes_it() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd, 0x00]), "//79AA==");
        assert_eq!(body_of(&[(0.0, vec![8, 1]), (83.33333333333333, vec![1])]), r#"{"v":1,"frames":[[0,"CAE="],[83.33333333333333,"AQ=="]]}"#);
    }
    #[test]
    fn every_8th_frame_and_the_last() {
        let of = |n: usize| body_of(&(0..n).map(|i| (i as f64 * 27.5, vec![24, i as u8])).collect::<Vec<_>>());
        for (n, want) in [(1, vec![0]), (2, vec![0, 1]), (8, vec![0, 7]), (9, vec![0, 8]), (20, vec![0, 8, 16, 19])] {
            let thin = every_8th(of(n).as_bytes()).unwrap();
            let rest = body_of(&want.iter().map(|&i| (i as f64 * 27.5, vec![24, i as u8])).collect::<Vec<_>>());
            assert_eq!(thin.replace("\"every\":8,", ""), rest, "{n} frames");
            assert!(thin.starts_with("{\"v\":1,\"every\":8,\"frames\":[["));
        }
        assert_eq!(every_8th(of(0).as_bytes()), None, "no frames");
        assert_eq!(every_8th(b"{\"other\":1}"), None);
    }
    #[test]
    fn a_damaged_front_files_records_are_read_from_another_camera_that_has_them() {
        use crate::viewer::testkit::{clip, drive, tmp};
        let dir = tmp("telemetry-source");
        let t = Telemetry::new(dir.join("cache"), Limiter::new(|| 2));
        let cam = |c: &str| dir.join(format!("2026-12-12_20-00-00-{c}.mp4"));
        std::fs::write(cam("front"), b"\0\0\0\x18ftypmp42 and nothing more").unwrap();
        // none of the others has any: the front file's own (empty) answer, kept
        clip(&cam("back"), 4, &[None; 8], 4);
        std::fs::write(cam("left_repeater"), b"").unwrap();
        let source = |p: PathBuf| t.source(&p, "a", false).unwrap();
        assert_eq!(source(cam("front")), cam("front"));
        assert_eq!(&t.for_file(&cam("front"), "a").unwrap().1[..], body_of(&[]).as_bytes());
        // one has: its records, also after the empty answer was kept
        drive(&cam("right_repeater"), &[10.0, 11.0], 41.0, -87.0);
        assert_eq!(source(cam("front")), cam("right_repeater"));
        assert_eq!(t.source(&cam("front"), "a", true).unwrap(), cam("right_repeater"), "for the line on the map too");
        // only a front file that does not open: never one that opens, nor another camera's
        assert_eq!(source(cam("left_repeater")), cam("left_repeater"));
        clip(&cam("front"), 4, &[None; 8], 4);
        assert_eq!(source(cam("front")), cam("front"));
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn requests_that_wait_too_long_or_are_too_many_are_told_to_try_again() {
        use crate::viewer::testkit::{drive, tmp};
        let dir = tmp("telemetry-busy");
        let limit = Limiter::new(|| 1);
        let mut t = Telemetry::new(dir.join("cache"), limit.clone());
        t.line_wait = Duration::from_millis(400);
        t.waiting = Places::new(4, 3);
        let t = Arc::new(t);
        let clips: Vec<PathBuf> = (0..3).map(|i| dir.join(format!("2026-12-12_20-0{i}-00-front.mp4"))).collect();
        for c in &clips {
            drive(c, &[10.0, 11.0], 41.0, -87.0);
        }
        let held = limit.take();
        let ask = |i: usize, who: &'static str| {
            let (t, c) = (t.clone(), clips[i].clone());
            std::thread::spawn(move || t.for_file(&c, who).map(|_| ()).map_err(|e| e.0))
        };
        // (two of them share one clip's read)
        let waiting = vec![ask(0, "a"), ask(0, "a"), ask(1, "a")];
        while t.waiting.held.lock().unwrap().values().sum::<usize>() < 3 {
            std::thread::yield_now();
        }
        let began = Instant::now();
        assert_eq!(t.for_file(&clips[2], "a").unwrap_err().0, 503, "this caller has its share");
        assert!(began.elapsed() < Duration::from_millis(300), "told at once");
        assert_eq!(ask(2, "b").join().unwrap(), Err(503), "another caller waits, but not for ever");
        for w in waiting {
            assert_eq!(w.join().unwrap(), Err(503));
        }
        assert!(t.pending.lock().unwrap().is_empty() && t.waiting.held.lock().unwrap().is_empty());
        assert_eq!(limit.busy.lock().unwrap().waiting, 0);
        // nothing was kept of it: the same clips are read once there is room
        drop(held);
        for c in &clips {
            assert!(t.for_file(c, "a").unwrap().1.len() > body_of(&[]).len());
        }
        // a cached clip needs no place
        let _all: Vec<_> = (0..3).map(|_| t.waiting.take("a").unwrap()).collect();
        assert!(t.for_file(&clips[0], "a").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// the clip's metadata and key, and its line on a map
    fn line(t: &Telemetry, clip: &Path) -> (String, Result<Bytes, Refused>) {
        let (md, key) = t.identity(clip).unwrap();
        let got = t.line(clip, &md, &key, "a");
        (key, got)
    }

    #[test]
    fn a_line_on_a_map_is_read_and_kept_by_itself_until_the_whole_clip_is() {
        use crate::viewer::testkit::{clip, drive, tmp};
        let dir = tmp("telemetry-line");
        let t = Telemetry::new(dir.join("cache"), Limiter::new(|| 1));
        let front = dir.join("2026-12-12_20-00-00-front.mp4");
        drive(&front, &[10.0, 11.0, 12.0, 13.0, 14.0], 41.0, -87.0);
        let kept = || {
            let mut names: Vec<String> = std::fs::read_dir(&t.dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        let (key, thinned) = line(&t, &front);
        let thinned = thinned.unwrap();
        assert_eq!(kept(), [format!("{key}-8.json")], "the whole clip was not read for it");
        // from its cache: not a byte of the clip's
        std::fs::write(t.cache_file(&line_name(&key)), "kept").unwrap();
        assert_eq!(&line(&t, &front).1.unwrap()[..], b"kept");
        // the whole one has every frame, takes its place, and is what the line is made of
        let whole = t.for_file(&front, "a").unwrap().1;
        assert_eq!(whole.iter().filter(|c| **c == b'[').count(), 21, "20 frames");
        assert_eq!(kept(), [format!("{key}.json")]);
        assert_eq!(every_8th(&whole).unwrap().as_bytes(), &thinned[..]);
        assert_eq!(line(&t, &front).1.unwrap(), thinned);
        assert_eq!(kept(), [format!("{key}.json")]);
        // a clip without records: read whole, its empty answer kept as before
        let parked = dir.join("2026-12-12_20-01-00-front.mp4");
        clip(&parked, 4, &[None; 20], 4);
        let (key, none) = line(&t, &parked);
        assert_eq!(&none.unwrap()[..], body_of(&[]).as_bytes());
        assert!(kept().contains(&format!("{key}.json")) && kept().len() == 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A read of this kind on a thread of its own, which notes its name and rests in its slot.
    fn reader(l: &Arc<Limiter>, order: &Arc<Mutex<Vec<&'static str>>>, name: &'static str, who: For) -> std::thread::JoinHandle<bool> {
        let (l, order) = (l.clone(), order.clone());
        std::thread::spawn(move || {
            let slot = l.take_by(who, Some(Instant::now() + Duration::from_secs(20)));
            if slot.is_some() {
                order.lock().unwrap().push(name);
                std::thread::sleep(Duration::from_millis(20));
            }
            slot.is_some()
        })
    }

    fn until_waiting(l: &Limiter, waiting: (usize, usize, usize)) {
        loop {
            let b = l.busy.lock().unwrap();
            if (b.waiting, b.line_waiting, b.background_waiting) == waiting {
                return;
            }
            drop(b);
            std::thread::yield_now();
        }
    }

    #[test]
    fn the_clip_on_the_screen_goes_before_the_lines_on_the_map_and_those_before_the_index() {
        let l = Limiter::new(|| 1);
        let far = || Instant::now() + Duration::from_secs(20);
        let line = l.take_line_until(far()).unwrap();
        // one over the limit for the screen, at once, and no more than one
        let screen = l.take_until(Instant::now()).expect("not behind a line on a map");
        assert!(l.take_until(Instant::now()).is_none() && l.take_line_until(Instant::now()).is_none());
        assert_eq!(l.busy.lock().unwrap().now, 2);
        // all of them wait, the last to go first in line
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut all = vec![reader(&l, &order, "index", For::Background)];
        until_waiting(&l, (0, 0, 1));
        all.extend((0..3).map(|_| reader(&l, &order, "line", For::Line)));
        until_waiting(&l, (0, 3, 1));
        all.push(reader(&l, &order, "screen", For::Screen));
        until_waiting(&l, (1, 3, 1));
        drop(line);
        std::thread::sleep(Duration::from_millis(30));
        assert!(order.lock().unwrap().is_empty(), "the screen's own read has the one slot");
        drop(screen);
        assert!(all.into_iter().all(|h| h.join().unwrap()));
        assert_eq!(*order.lock().unwrap(), ["screen", "line", "line", "line", "index"]);
        let b = l.busy.lock().unwrap();
        assert_eq!((b.now, b.line, b.background, b.waiting, b.line_waiting, b.background_waiting), (0, 0, 0, 0, 0, 0));
    }

    #[test]
    fn lines_on_the_map_go_on_after_a_wait_for_the_screen_was_given_up() {
        let l = Limiter::new(|| 2);
        let (a, _b) = (l.take(), l.take());
        // (it waits for one of the two, and gives up)
        let l2 = l.clone();
        let screen = std::thread::spawn(move || l2.take_until(Instant::now() + Duration::from_secs(2)).is_some());
        until_waiting(&l, (1, 0, 0));
        let order = Arc::new(Mutex::new(Vec::new()));
        let line = reader(&l, &order, "line", For::Line);
        until_waiting(&l, (1, 1, 0));
        assert!(!screen.join().unwrap());
        assert!(order.lock().unwrap().is_empty());
        drop(a);
        assert!(line.join().unwrap());
    }

    #[test]
    fn a_wait_with_a_time_limit_still_takes_a_free_slot() {
        let l = Limiter::new(|| 1);
        let now = Instant::now();
        let first = l.take_until(now).expect("one is free");
        assert!(l.take_until(now + Duration::from_millis(30)).is_none());
        assert_eq!(l.busy.lock().unwrap().now, 1);
        assert_eq!(l.busy.lock().unwrap().waiting, 0);
        drop(first);
        assert!(l.take_until(now).is_some());
        assert_eq!(l.busy.lock().unwrap().now, 0);
    }
    #[test]
    fn a_limiter_lets_max_at_once() {
        let l = Limiter::new(|| 2);
        let a = l.take();
        let _b = l.take();
        assert_eq!(l.busy.lock().unwrap().now, 2);
        drop(a);
        let _c = l.take();
        assert_eq!(l.busy.lock().unwrap().now, 2);
    }

    #[test]
    fn a_viewer_read_does_not_wait_behind_background_reads() {
        let l = Limiter::new(|| 2);
        let _a = l.take_background();
        let _b = l.take_background();
        let v = l.take();
        assert_eq!(l.busy.lock().unwrap().now, 3, "one over the limit for the Viewer");
        // a second Viewer read waits for a slot, and background reads wait behind it
        let l2 = l.clone();
        let waiter = std::thread::spawn(move || {
            let _s = l2.take();
        });
        while l.busy.lock().unwrap().waiting == 0 {
            std::thread::yield_now();
        }
        drop(v);
        waiter.join().unwrap();
        assert_eq!(l.busy.lock().unwrap().now, 2);
        assert_eq!(l.busy.lock().unwrap().background, 2);
    }

    #[test]
    fn background_reads_wait_while_a_viewer_read_waits() {
        let l = Limiter::new(|| 1);
        let first = l.take();
        let order = Arc::new(Mutex::new(Vec::new()));
        let (l2, o2) = (l.clone(), order.clone());
        let viewer = std::thread::spawn(move || {
            let _s = l2.take();
            o2.lock().unwrap().push("viewer");
        });
        while l.busy.lock().unwrap().waiting == 0 {
            std::thread::yield_now();
        }
        let (l3, o3) = (l.clone(), order.clone());
        let background = std::thread::spawn(move || {
            let _s = l3.take_background();
            o3.lock().unwrap().push("background");
        });
        drop(first);
        viewer.join().unwrap();
        background.join().unwrap();
        // (one slot: the background read gets it only after the Viewer read let it go)
        assert_eq!(*order.lock().unwrap(), vec!["viewer", "background"]);
    }

    #[test]
    fn a_slot_left_free_when_the_last_waiting_viewer_read_gets_in_goes_to_a_background_read() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::time::{Duration, Instant};
        for _ in 0..50 {
            let l = Limiter::new(|| 2);
            let (f1, f2) = (l.take(), l.take());
            let (l2, l3) = (l.clone(), l.clone());
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            // a Viewer read waits for one of the two slots and keeps it until the background read is in
            let viewer = std::thread::spawn(move || {
                let s = l2.take();
                rx.recv().unwrap();
                drop(s);
            });
            while l.busy.lock().unwrap().waiting == 0 {
                std::thread::yield_now();
            }
            let got = Arc::new(AtomicBool::new(false));
            let g2 = got.clone();
            let background = std::thread::spawn(move || {
                let _s = l3.take_background();
                g2.store(true, SeqCst);
            });
            // (the background read waits before the slots are freed: it can only get in by the
            // notification the last waiting Viewer read sends when it gets in)
            while l.busy.lock().unwrap().background_waiting == 0 {
                std::thread::yield_now();
            }
            drop(f1);
            drop(f2);
            let t = Instant::now();
            while !got.load(SeqCst) {
                assert!(t.elapsed() < Duration::from_secs(2), "the background read was left waiting with a slot free");
                std::thread::yield_now();
            }
            tx.send(()).unwrap();
            viewer.join().unwrap();
            background.join().unwrap();
        }
    }
}
