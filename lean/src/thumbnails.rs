//! Recording card thumbnails made from a clip when Tesla saved no thumb.png
//! (a port of server/thumbnails.js): one frame of the front camera, one
//! second in (else the first frame of a very short clip), 320 pixels wide,
//! made once with ffmpeg run as a child process and cached in
//! DATA_PATH/thumbnails under the same name the Node server gives it.
//!
//! ffmpeg only reads the clip (`-protocol_whitelist file`, the clip as its
//! only input); what it writes goes to the cache, never next to the footage.
//! Without ffmpeg there is no thumbnail, as on the Node server.
//!
//! A frame that is practically black (a garage, the camera waking up) is no picture: later moments
//! of the clip are tried, and what is still black is kept as the clip's best under a name of its
//! own (`.dark.jpg`), so it is not made again and the caller can look at another clip. An empty
//! picture (the camera gave none: one flat green, or nothing at all) counts as the blackest there
//! is. Pictures cached before this was looked at are looked at the first time they are asked for.
//! What a look found is kept beside the pictures (`looked-at-2.txt`), so each is looked at once,
//! not once a start.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(60);
/// How long a request waits for its place in line before it gives up (no thumbnail this time)
const WAIT_FOR_PLACE: Duration = Duration::from_secs(90);

/// How many ffmpeg runs make pictures at once: recording card thumbnails and clip strips share it.
/// Places are given in the order they were asked for.
pub struct Slots {
    line: Mutex<Line>,
    freed: Condvar,
    at_once: Box<dyn Fn() -> usize + Send + Sync>,
}

/// (places taken; the next ticket to give; the ticket that goes next; tickets given up)
#[derive(Default)]
struct Line {
    busy: usize,
    next: u64,
    serving: u64,
    left: HashSet<u64>,
}

impl Line {
    /// Past the tickets whose holders stopped waiting
    fn skip_left(&mut self) {
        while self.left.remove(&self.serving) {
            self.serving += 1;
        }
    }
}

/// A run's place; freed when dropped.
pub struct Slot<'a>(&'a Slots);

impl Slots {
    /// `at_once`: how many (at least one), asked whenever one would start.
    pub fn new(at_once: impl Fn() -> usize + Send + Sync + 'static) -> Arc<Slots> {
        Arc::new(Slots { line: Mutex::new(Line::default()), freed: Condvar::new(), at_once: Box::new(at_once) })
    }

    pub fn limit(&self) -> usize {
        (self.at_once)().max(1)
    }

    /// Wait for a free place, after everyone who asked before (a limit raised meanwhile is seen
    /// within half a second).
    pub fn take(&self) -> Slot<'_> {
        self.take_by(None).expect("no deadline")
    }

    /// take, or None once `deadline` passes: the place in line is given up, and those behind go on.
    pub fn take_until(&self, deadline: Instant) -> Option<Slot<'_>> {
        self.take_by(Some(deadline))
    }

    fn take_by(&self, deadline: Option<Instant>) -> Option<Slot<'_>> {
        let mut l = self.line.lock().unwrap();
        let me = l.next;
        l.next += 1;
        loop {
            l.skip_left();
            if l.serving == me && l.busy < self.limit() {
                break;
            }
            let now = Instant::now();
            if deadline.is_some_and(|d| now >= d) {
                l.left.insert(me);
                l.skip_left();
                drop(l);
                self.freed.notify_all();
                return None;
            }
            let wait = deadline.map_or(Duration::from_millis(500), |d| (d - now).min(Duration::from_millis(500)));
            l = self.freed.wait_timeout(l, wait).unwrap().0;
        }
        l.serving += 1;
        l.busy += 1;
        // (the next in line may go too, if there is room)
        self.freed.notify_all();
        Some(Slot(self))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.line.lock().unwrap().busy -= 1;
        self.0.freed.notify_all();
    }
}

/// The server's: as many as the Viewer allows (`Viewer::thumbnails_at_once`), two before it starts.
pub fn server_slots() -> Arc<Slots> {
    static SLOTS: OnceLock<Arc<Slots>> = OnceLock::new();
    SLOTS.get_or_init(|| Slots::new(|| crate::viewer::get().map_or(2, |v| v.thumbnails_at_once()))).clone()
}

/// Cached pictures kept at most in a folder (the newest)
pub const KEPT: usize = 20_000;
/// A prune every so many pictures written
pub const PRUNE_EVERY: usize = 500;
/// A leftover work file (its run ended with the process) goes once it is this old
const STALE_TMP: Duration = Duration::from_secs(10 * 60);

/// Keep the newest `keep` pictures (*.jpg) in `dir`, by time; work files (*.tmp.jpg) are not
/// counted, and go once they are older than any run can be.
pub fn prune(dir: &Path, keep: usize) {
    let Ok(list) = std::fs::read_dir(dir) else { return };
    let now = std::time::SystemTime::now();
    let mut pictures: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for e in list.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".jpg") {
            continue;
        }
        let Ok(m) = e.metadata() else { continue };
        if !m.is_file() {
            continue;
        }
        let at = m.modified().unwrap_or(std::time::UNIX_EPOCH);
        if name.ends_with(".tmp.jpg") {
            if now.duration_since(at).is_ok_and(|age| age > STALE_TMP) {
                let _ = std::fs::remove_file(e.path());
            }
            continue;
        }
        pictures.push((at, e.path()));
    }
    if pictures.len() > keep {
        pictures.sort_by(|a, b| a.0.cmp(&b.0));
        let n = pictures.len() - keep;
        for (_, p) in pictures.into_iter().take(n) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Later moments of a clip (seconds) tried when its picture is practically black
const LATER: [&str; 4] = ["3", "8", "20", "40"];
/// Moments tried after those while there are only empty pictures (a clip of a second or two)
const SOONER: [&str; 3] = ["2", "0.5", "0.2"];
/// None of them is started once the clip's pictures took this long
const LATER_TIME: Duration = Duration::from_secs(15);
/// The first picture took this long: the share is slow
const SLOW: Duration = Duration::from_secs(4);
/// A clip that gave no picture is not tried again for this long
const FAILED_FOR: Duration = Duration::from_secs(120);
/// A 320-wide JPEG of at least this many bytes shows something: it is not looked at
const PLAINLY_LIT: u64 = 12_000;
/// Nor is a thumb.png of Tesla's of at least this many (one flat colour takes a few thousand)
const PLAINLY_SHOWN: u64 = 40_000;
/// What a picture is measured at: this many pixels (32 x 18), red, green and blue
const MEASURED: usize = 32 * 18;

/// How much light is in a picture: `dark`: practically black, nothing to see; `sum`: to find the
/// brightest of several dark ones.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Light {
    dark: bool,
    sum: u32,
    /// found by a look at the picture, not taken for granted: only this is kept over a restart
    measured: bool,
}

const LIT: Light = Light { dark: false, sum: u32::MAX, measured: false };

impl Light {
    /// Looked at, and nothing at all in it: any other picture is better
    fn empty(&self) -> bool {
        self.dark && self.measured && self.sum == 0
    }
}

/// What looks at pictures found, in their folder: a line "<picture> dark|lit <sum>" each, the last
/// one of a picture counts. (Not a *.jpg: `prune` leaves it alone.)
const LOOKED_AT: &str = "looked-at-2.txt";
/// The list before empty pictures were told apart: not read, so that all are looked at once more
const LOOKED_AT_BEFORE: &str = "looked-at.txt";

fn looked_at_line(name: &str, light: &Light) -> String {
    format!("{name} {} {}\n", if light.dark { "dark" } else { "lit" }, light.sum)
}

/// A line of LOOKED_AT; None for one cut short (a power cut) or not of this shape.
fn looked_at(line: &str) -> Option<(&str, Light)> {
    let mut parts = line.strip_suffix('\n')?.split(' ');
    let (name, how, sum) = (parts.next()?, parts.next()?, parts.next()?.parse().ok()?);
    let dark = match how {
        "dark" => true,
        "lit" => false,
        _ => return None,
    };
    parts.next().is_none().then_some((name, Light { dark, sum, measured: true }))
}

/// The green of a pixel that may be of an empty camera picture: no red, no blue. All zeros in the
/// video come out as (0, 77..84, 0) or (0, 135, 0), as the colours are converted.
fn empty_green(p: &[u8]) -> Option<u8> {
    (p[0] <= 20 && p[2] <= 20 && (50..=170).contains(&p[1])).then_some(p[1])
}

/// The light of a picture's pixels (red, green, blue): dark when 95 of 100 are nearly black (a
/// street at night has its lamps and lit road; a closed garage has not). The one even green of an
/// empty camera picture is no light; 95 of 100 of it: nothing at all.
fn light_in(rgb: &[u8]) -> Light {
    let mut greens: Vec<u8> = rgb.chunks_exact(3).filter_map(empty_green).collect();
    greens.sort_unstable();
    let even = greens.get(greens.len() / 2).copied().unwrap_or(0);
    let mut by: Vec<u8> = Vec::with_capacity(rgb.len() / 3);
    let mut empty = 0;
    for p in rgb.chunks_exact(3) {
        if empty_green(p).is_some_and(|g| g.abs_diff(even) <= 12) {
            empty += 1;
            by.push(0);
        } else {
            by.push(((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8);
        }
    }
    if empty * 100 >= by.len() * 95 {
        return Light { dark: true, sum: 0, measured: true };
    }
    by.sort_unstable();
    let high = by.get(by.len() * 95 / 100).copied().unwrap_or(0);
    Light { dark: high < 28, sum: by.iter().map(|g| *g as u32).sum(), measured: true }
}

/// A clip's picture; `dark`: how much light is in it when it is practically black (only the best
/// of the moments tried), None when it shows something.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub file: PathBuf,
    pub dark: Option<u32>,
}

pub struct Thumbnails {
    pub dir: PathBuf,
    /// pictures written (a prune with the first, then every PRUNE_EVERY)
    written: std::sync::atomic::AtomicUsize,
    keep: usize,
    ffmpeg: String,
    /// clips being made now (by their cache file)
    busy: Mutex<HashSet<PathBuf>>,
    changed: Condvar,
    slots: Arc<Slots>,
    /// the light of the pictures looked at (None: LOOKED_AT is not read yet)
    seen: Mutex<Option<HashMap<PathBuf, Light>>>,
    /// clips that gave no picture (by their cache file), and when
    failed: Mutex<HashMap<PathBuf, Instant>>,
    /// Tesla's own small pictures looked at (by `key`): whether they are empty
    teslas: Mutex<HashMap<String, bool>>,
}

/// Run a command without a shell; its exit code, -1 when it could not start or ran too long (proc.js run).
fn run(cmd: &str, args: &[&str]) -> i32 {
    let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return -1 };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code().unwrap_or(-1),
            Ok(None) if started.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return -1;
            }
        }
    }
}

/// A picture with something in it (a power cut can leave one just made empty).
fn has_bytes(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
}

impl Thumbnails {
    pub fn new(dir: PathBuf, ffmpeg: String, concurrency: usize) -> Thumbnails {
        Thumbnails::with_slots(dir, ffmpeg, Slots::new(move || concurrency))
    }

    /// Runs take their place in `slots` (shared with the clip strips in the server).
    pub fn with_slots(dir: PathBuf, ffmpeg: String, slots: Arc<Slots>) -> Thumbnails {
        Thumbnails { dir, written: Default::default(), keep: KEPT, ffmpeg, busy: Mutex::new(HashSet::new()), changed: Condvar::new(), slots, seen: Mutex::default(), failed: Mutex::default(), teslas: Mutex::default() }
    }

    /// The cache file of a clip as it is now: sha1 of "real path|size|floor(mtimeMs)", as thumbnails.js names it.
    pub fn key(real: &Path, md: &std::fs::Metadata) -> String {
        Self::key_of(real, md.size(), crate::scanner::ms_of(md.mtime(), md.mtime_nsec()))
    }

    fn key_of(real: &Path, size: u64, mtime_ms: f64) -> String {
        let mut h = sha1_smol::Sha1::new();
        h.update(format!("{}|{size}|{}", real.to_string_lossy(), mtime_ms.floor() as i64).as_bytes());
        h.digest().to_string()
    }

    /// A clip was converted in place and shows the same frames at the same times: the picture made
    /// of the original, a file of that size and time, is kept for it with what is known of its
    /// light, so ffmpeg does not make it again. Nothing changes when the clip has a picture of its
    /// own already, or the original had none. `real`: the clip's checked real path.
    pub fn carry_over(&self, real: &Path, old_size: u64, old_mtime_ms: f64) {
        let Ok(md) = std::fs::metadata(real) else { return };
        let (old, new) = (Self::key_of(real, old_size, old_mtime_ms), Self::key(real, &md));
        let file = |key: &str, ext: &str| self.dir.join(format!("{key}{ext}"));
        let (out, dark) = (file(&new, ".jpg"), file(&new, ".dark.jpg"));
        // (most clips never had a picture: looked at first, so a request for one of those does not wait
        // here and go without)
        if old == new || !(has_bytes(&file(&old, ".jpg")) || has_bytes(&file(&old, ".dark.jpg"))) {
            return;
        }
        // (its turn is taken as one that makes a picture takes it: a request waits for this one,
        // and a picture being made now is left to be made)
        if !self.busy.lock().unwrap().insert(out.clone()) {
            return;
        }
        if !has_bytes(&out) && !has_bytes(&dark) {
            for (from, to) in [(file(&old, ".jpg"), &out), (file(&old, ".dark.jpg"), &dark)] {
                if !has_bytes(&from) {
                    continue;
                }
                // (read before the file moves: the list only counts pictures that are there)
                let light = self.seen.lock().unwrap().get_or_insert_with(|| self.looked_at_before()).get(&from).copied();
                if std::fs::rename(&from, to).is_ok() {
                    if let Some(light) = light {
                        self.see(to, light);
                    }
                    if let Some(seen) = self.seen.lock().unwrap().as_mut() {
                        seen.remove(&from);
                    }
                }
                break;
            }
        }
        self.busy.lock().unwrap().remove(&out);
        self.changed.notify_all();
    }

    /// A JPEG of this clip (made if needed, again when a power cut left it empty); Ok(None) when
    /// ffmpeg cannot make one (or is not there); Err when the cache could not be written.
    /// `real`: the clip's checked real path.
    pub fn for_clip(&self, real: &Path) -> Result<Option<PathBuf>, String> {
        Ok(self.picture(real)?.map(|p| p.file))
    }

    /// The picture made before, when it is known what it shows: nothing has to run.
    fn known(&self, out: &Path, dark: &Path) -> Option<Picture> {
        for file in [out, dark] {
            let Some(len) = std::fs::metadata(file).ok().filter(|m| m.is_file() && m.len() > 0).map(|m| m.len()) else { continue };
            let seen = self.seen.lock().unwrap().get_or_insert_with(|| self.looked_at_before()).get(file).copied();
            let light = seen.or_else(|| (file == out && len >= PLAINLY_LIT).then_some(LIT))?;
            return Some(Picture { file: file.to_path_buf(), dark: light.dark.then_some(light.sum) });
        }
        None
    }

    /// What LOOKED_AT has of the pictures still there; written again without the rest when it has more.
    fn looked_at_before(&self) -> HashMap<PathBuf, Light> {
        let list = self.dir.join(LOOKED_AT);
        let _ = std::fs::remove_file(self.dir.join(LOOKED_AT_BEFORE));
        let (Ok(kept), Ok(entries)) = (std::fs::read(&list), std::fs::read_dir(&self.dir)) else { return HashMap::new() };
        let there: HashSet<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let text = String::from_utf8_lossy(&kept);
        let mut seen: HashMap<&str, Light> = HashMap::new();
        let mut lines = 0;
        for line in text.split_inclusive('\n') {
            lines += 1;
            if let Some((name, light)) = looked_at(line).filter(|(name, _)| there.contains(*name)) {
                seen.insert(name, light);
            }
        }
        if lines != seen.len() {
            // (one that cannot be written stays as it is: a line lost only costs one more look)
            let tmp = self.dir.join(format!("{LOOKED_AT}.tmp"));
            let left: String = seen.iter().map(|(name, light)| looked_at_line(name, light)).collect();
            if std::fs::write(&tmp, left).and_then(|_| std::fs::rename(&tmp, &list)).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
        seen.into_iter().map(|(name, light)| (self.dir.join(name), light)).collect()
    }

    fn see(&self, file: &Path, light: Light) -> Picture {
        use std::io::Write;
        let mut seen = self.seen.lock().unwrap();
        let seen = seen.get_or_insert_with(|| self.looked_at_before());
        // (now and then those of pictures pruned since are forgotten; prune leaves `keep`, and runs
        // every PRUNE_EVERY)
        if seen.len() > self.keep + 2 * PRUNE_EVERY {
            *seen = self.looked_at_before();
        }
        let was = seen.insert(file.to_path_buf(), light);
        if light.measured && was != Some(light) {
            if let Some(name) = file.file_name().and_then(|n| n.to_str()) {
                // (not written: looked at again after the next start)
                let _ = std::fs::OpenOptions::new().append(true).create(true).open(self.dir.join(LOOKED_AT)).and_then(|mut f| f.write_all(looked_at_line(name, &light).as_bytes()));
            }
        }
        Picture { file: file.to_path_buf(), dark: light.dark.then_some(light.sum) }
    }

    /// The light of a picture just made or cached before; LIT when it cannot be told (not a JPEG,
    /// no ffmpeg): it is shown as it is.
    fn light_of(&self, jpg: &Path) -> Light {
        use std::io::Read;
        let mut head = [0u8; 2];
        let is_jpeg = std::fs::File::open(jpg).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == [0xff, 0xd8];
        if !is_jpeg || std::fs::metadata(jpg).map_or(true, |m| m.len() >= PLAINLY_LIT) {
            return LIT;
        }
        // (named as a work file: one left behind is pruned as they are)
        let raw = PathBuf::from(format!("{}.{}.rgb.tmp.jpg", jpg.to_string_lossy(), std::process::id()));
        self.measure(jpg, &raw).unwrap_or(LIT)
    }

    /// The light of a picture file, by way of the work file `raw`; None when it cannot be told.
    fn measure(&self, picture: &Path, raw: &Path) -> Option<Light> {
        let code = run(&self.ffmpeg, &light_args(&picture.to_string_lossy(), &raw.to_string_lossy()));
        let rgb = if code == 0 { std::fs::read(raw).unwrap_or_default() } else { Vec::new() };
        let _ = std::fs::remove_file(raw);
        (rgb.len() == MEASURED * 3).then(|| light_in(&rgb))
    }

    /// Whether Tesla's own picture (its thumb.png, by its checked real path) is empty; false when
    /// that cannot be told. Only a small one is looked at, once a start.
    pub fn is_empty(&self, real: &Path) -> bool {
        use std::io::Read;
        static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let Ok(md) = std::fs::metadata(real) else { return false };
        let mut head = [0u8; 4];
        if md.len() >= PLAINLY_SHOWN || std::fs::File::open(real).and_then(|mut f| f.read_exact(&mut head)).is_err() || head != *b"\x89PNG" {
            return false;
        }
        let key = Self::key(real, &md);
        if let Some(empty) = self.teslas.lock().unwrap().get(&key).copied() {
            return empty;
        }
        let Some(_place) = self.slots.take_until(Instant::now() + WAIT_FOR_PLACE) else { return false };
        if std::fs::create_dir_all(&self.dir).is_err() {
            return false;
        }
        // (two requests may look at the same one at once: a work file each)
        let n = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let raw = self.dir.join(format!("{key}.{}.{n}.rgb.tmp.jpg", std::process::id()));
        let Some(light) = self.measure(real, &raw) else { return false };
        let mut teslas = self.teslas.lock().unwrap();
        if teslas.len() >= self.keep {
            teslas.clear();
        }
        teslas.insert(key, light.empty());
        light.empty()
    }

    /// for_clip, and whether the picture is practically black.
    pub fn picture(&self, real: &Path) -> Result<Option<Picture>, String> {
        let Ok(md) = std::fs::metadata(real) else { return Ok(None) };
        let key = Self::key(real, &md);
        let (out, dark) = (self.dir.join(format!("{key}.jpg")), self.dir.join(format!("{key}.dark.jpg")));
        if let Some(p) = self.known(&out, &dark) {
            return Ok(Some(p));
        }
        if self.failed.lock().unwrap().get(&out).is_some_and(|at| at.elapsed() < FAILED_FOR) {
            return Ok(None);
        }
        // one run per clip, in a place of `slots`
        {
            let mut b = self.busy.lock().unwrap();
            if b.contains(&out) {
                // (being made for another request: its answer, or none if that takes too long)
                let until = Instant::now() + WAIT_FOR_PLACE + 2 * TIMEOUT;
                while b.contains(&out) {
                    let now = Instant::now();
                    if now >= until {
                        return Ok(None);
                    }
                    b = self.changed.wait_timeout(b, until - now).unwrap().0;
                }
                return Ok(self.known(&out, &dark));
            }
            b.insert(out.clone());
        }
        // (a request waits so long for its place, then has none this time: a page of cards on a
        // slow share cannot hold the server's threads for ever)
        let made = match self.slots.take_until(Instant::now() + WAIT_FOR_PLACE) {
            Some(_place) => {
                let made = self.make(real, &out, &dark);
                if matches!(made, Ok(None)) {
                    let mut failed = self.failed.lock().unwrap();
                    failed.retain(|_, at| at.elapsed() < FAILED_FOR);
                    failed.insert(out.clone(), Instant::now());
                }
                made
            }
            None => Ok(None),
        };
        self.busy.lock().unwrap().remove(&out);
        self.changed.notify_all();
        made
    }

    /// Look at the picture there is, or make one; a black one is made again from other moments of
    /// the clip.
    fn make(&self, real: &Path, out: &Path, dark: &Path) -> Result<Option<Picture>, String> {
        // the best so far, practically black: where it is, its light
        let mut best: Option<Light> = None;
        if has_bytes(out) {
            let light = self.light_of(out);
            if !light.dark {
                return Ok(Some(self.see(out, light)));
            }
            // (cached before black ones were told apart: replaced below if the clip has better)
            std::fs::rename(out, dark).map_err(|e| e.to_string())?;
            best = Some(light);
        } else if has_bytes(dark) {
            let light = self.light_of(dark);
            if !light.empty() {
                return Ok(Some(self.see(dark, Light { dark: true, sum: if light.dark { light.sum } else { 0 }, measured: light.measured })));
            }
            // (an empty one, kept before those were told apart: the clip is tried once more)
            best = Some(light);
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let tmp = PathBuf::from(format!("{}.{}.tmp.jpg", out.to_string_lossy(), std::process::id()));
        let (clip, to) = (real.to_string_lossy(), tmp.to_string_lossy());
        // (ffmpeg can end well and write nothing: a seek past the end of a clip under a second)
        let picture = |seek: Option<&str>| {
            let _ = std::fs::remove_file(&tmp);
            run(&self.ffmpeg, &picture_args(&clip, &to, seek)) == 0 && has_bytes(&tmp)
        };
        let began = Instant::now();
        let mut lit = None;
        let mut in_time = true;
        if best.is_none() {
            // very short clip: the first frame instead
            if !picture(Some("1")) && !picture(None) {
                let _ = std::fs::remove_file(&tmp);
                return Ok(None);
            }
            let light = self.light_of(&tmp);
            if light.dark {
                std::fs::rename(&tmp, dark).map_err(|e| e.to_string())?;
                best = Some(light);
            } else {
                lit = Some(light);
            }
        }
        if lit.is_none() {
            let mut ended = false;
            for (i, at) in LATER.into_iter().chain(SOONER).enumerate() {
                let sooner = i >= LATER.len();
                if began.elapsed() > LATER_TIME {
                    in_time = false;
                    break;
                }
                if sooner && !best.is_some_and(|b| b.empty()) {
                    break;
                }
                // (a slow share: of a dark scene, the later moments are the ones more likely lit)
                if i < 2 && best.is_some_and(|b| !b.empty()) && began.elapsed() > SLOW {
                    continue;
                }
                // (the clip ends before one moment: so it does before those later still)
                if ended && !sooner {
                    continue;
                }
                if !picture(Some(at)) {
                    ended = true;
                    continue;
                }
                let light = self.light_of(&tmp);
                if !light.dark {
                    lit = Some(light);
                    break;
                }
                if best.map_or(true, |b| light.sum > b.sum) {
                    std::fs::rename(&tmp, dark).map_err(|e| e.to_string())?;
                    best = Some(light);
                }
            }
        }
        let made = match lit {
            Some(light) => {
                std::fs::rename(&tmp, out).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_file(dark);
                self.see(out, light)
            }
            None => {
                let _ = std::fs::remove_file(&tmp);
                let best = best.unwrap_or(Light { dark: true, sum: 0, measured: false });
                // (an empty one with moments left to try, on a slow share: they are after the next start)
                self.see(dark, Light { measured: best.measured && (in_time || !best.empty()), ..best })
            }
        };
        if self.written.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % PRUNE_EVERY == 0 {
            prune(&self.dir, self.keep);
        }
        Ok(Some(made))
    }
}

/// The ffmpeg arguments that write a picture's light: MEASURED pixels, three bytes each.
fn light_args<'a>(jpg: &'a str, to: &'a str) -> Vec<&'a str> {
    vec!["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-filter_threads", "1", "-threads", "1", "-protocol_whitelist", "file", "-i", jpg, "-frames:v", "1", "-vf", "scale=32:18:flags=area", "-pix_fmt", "rgb24", "-f", "rawvideo", to]
}

/// The ffmpeg arguments of a card picture: the frame at `seek` seconds or the first one, 320 wide.
fn picture_args<'a>(clip: &'a str, to: &'a str, seek: Option<&'a str>) -> Vec<&'a str> {
    // (one scaling thread: ffmpeg otherwise starts one per CPU to scale this one frame, each
    // with its own buffers, about 1 MB a thread; the picture is the same)
    let head = ["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-filter_threads", "1"];
    // (one decoding thread: ffmpeg otherwise starts one per CPU for a single frame, which on
    // 16 CPUs took twice the memory and longer; several thumbnails run at once instead)
    let input = ["-threads", "1", "-protocol_whitelist", "file", "-i", clip];
    // (and one encoding thread for the 320-wide JPEG, not one per CPU: the same bytes)
    let tail = ["-frames:v", "1", "-vf", "scale=320:-2", "-threads", "1", "-q:v", "5", to];
    let seek: Vec<&str> = seek.map_or_else(Vec::new, |at| vec!["-ss", at]);
    head.iter().chain(&seek).chain(&input).chain(&tail).copied().collect()
}

/// Stand-in tools for tests: they note when each run starts and ends.
#[cfg(test)]
pub(crate) mod fake {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// A program that answers `--fake-ready` without doing anything, returned only once it starts:
    /// another test starting a program while this one was being written can hold it open, and
    /// starting it then fails ("text file busy").
    fn script(path: &Path, body: &str) -> String {
        std::fs::write(path, format!("#!/bin/sh\n[ \"$1\" = --fake-ready ] && exit 0\n{body}")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        while let Err(e) = std::process::Command::new(path).arg("--fake-ready").status() {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "{}: {e}", path.display());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        path.to_string_lossy().into_owned()
    }

    /// An ffmpeg that writes a byte to its last argument (the output), a third of a second long.
    pub fn ffmpeg(dir: &Path, log: &Path) -> String {
        script(&dir.join("ffmpeg"), &format!("for a; do last=$a; done\necho start >> '{0}'\nsleep 0.3\necho x > \"$last\"\necho end >> '{0}'\n", log.display()))
    }

    /// An ffmpeg that ends well and writes nothing when asked for the frame at one second, or of
    /// the clip bad.mp4; else it writes a byte.
    pub fn ffmpeg_first_frame_only(dir: &Path) -> String {
        script(&dir.join("ffmpeg"), "for a; do last=$a; done\ncase \" $* \" in *' -ss '*|*/bad.mp4*) exit 0;; esac\necho x > \"$last\"\n")
    }

    /// An ffmpeg whose frames are black but for the one at `lit` seconds: it writes a JPEG's first
    /// bytes and its light ("K" or "W"), and reads that light back as grey pixels. Each frame made
    /// is a line of `log`, each look at a picture one of `log`.looks.
    pub fn ffmpeg_dark(dir: &Path, log: &Path, lit: &str) -> String {
        ffmpeg_frames(dir, log, lit, "K", "")
    }

    /// ffmpeg_dark, but each frame other than the one at `lit` seconds is `other` ("K" black, "E"
    /// an empty camera picture), and there is none at the moments in `missing` ("8 20").
    pub fn ffmpeg_frames(dir: &Path, log: &Path, lit: &str, other: &str, missing: &str) -> String {
        let body = r#"for a; do last=$a; done
case " $* " in
*' rawvideo '*)
  echo look >> 'LOG.looks'
  while [ "$1" != -i ]; do shift; done
  if grep -q E "$2"; then
    i=0
    while [ $i -lt 576 ]; do printf '\000\207\000'; i=$((i+1)); done > "$last"
    exit 0
  fi
  if grep -q W "$2"; then c='\310'; else c='\002'; fi
  head -c 1728 /dev/zero | tr '\000' "$c" > "$last"
  ;;
*)
  at=0
  while [ $# -gt 1 ]; do
    if [ "$1" = -ss ]; then at=$2; fi
    shift
  done
  echo "$at" >> 'LOG'
  case ' MISSING ' in *" $at "*) exit 0;; esac
  l=OTHER
  if [ "$at" = 'LIT' ]; then l=W; fi
  printf '\377\330%s' "$l" > "$last"
  ;;
esac
"#;
        script(&dir.join("ffmpeg"), &body.replace("MISSING", missing).replace("OTHER", other).replace("LIT", lit).replace("LOG", &log.to_string_lossy()))
    }

    /// An ffmpeg that makes black pictures and cannot look at one.
    pub fn ffmpeg_blind(dir: &Path) -> String {
        script(&dir.join("ffmpeg"), "for a; do last=$a; done\ncase \" $* \" in *' rawvideo '*) exit 1;; esac\nprintf '\\377\\330K' > \"$last\"\n")
    }

    /// An ffprobe that reports a ten-second clip.
    pub fn ffprobe(dir: &Path) -> String {
        script(&dir.join("ffprobe"), "echo 10.0\n")
    }

    /// The most runs at once in a log.
    pub fn most_at_once(log: &Path) -> usize {
        let (mut now, mut most) = (0i64, 0i64);
        for l in std::fs::read_to_string(log).unwrap_or_default().lines() {
            now += if l == "start" { 1 } else { -1 };
            most = most.max(now);
        }
        most as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_card_picture_runs_on_one_thread_to_decode_scale_and_encode() {
        let a = picture_args("/c/a.mp4", "/t/x.jpg", Some("1"));
        assert_eq!(
            a.join(" "),
            "-hide_banner -loglevel error -nostdin -y -filter_threads 1 -ss 1 -threads 1 -protocol_whitelist file -i /c/a.mp4 -frames:v 1 -vf scale=320:-2 -threads 1 -q:v 5 /t/x.jpg"
        );
        let first = picture_args("/c/a.mp4", "/t/x.jpg", None);
        assert!(!first.contains(&"-ss"));
        assert_eq!(first.len(), a.len() - 2);
    }

    #[test]
    fn an_empty_picture_is_made_again_and_a_very_short_clip_gets_its_first_frame() {
        let dir = std::env::temp_dir().join(format!("lean-thumb-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cache")).unwrap();
        let clip = dir.join("a.mp4");
        std::fs::write(&clip, b"clip").unwrap();
        let t = Thumbnails::new(dir.join("cache"), fake::ffmpeg_first_frame_only(&dir), 1);
        // (as a power cut leaves it)
        let out = t.dir.join(format!("{}.jpg", Thumbnails::key(&clip, &std::fs::metadata(&clip).unwrap())));
        std::fs::write(&out, b"").unwrap();
        assert_eq!(t.for_clip(&clip).unwrap(), Some(out.clone()));
        assert!(std::fs::metadata(&out).unwrap().len() > 0);
        // a clip that gives no picture at all: none, and nothing left behind
        let bad = dir.join("bad.mp4");
        std::fs::write(&bad, b"clip").unwrap();
        assert_eq!(t.for_clip(&bad).unwrap(), None);
        assert_eq!(std::fs::read_dir(&t.dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn dark_dir(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("lean-thumb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cache")).unwrap();
        let clip = dir.join("a.mp4");
        std::fs::write(&clip, b"clip").unwrap();
        let log = dir.join("runs.log");
        (dir, clip, log)
    }

    fn frames(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log).unwrap_or_default().lines().map(String::from).collect()
    }

    /// The pictures in a cache folder.
    fn pictures(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".jpg")).count()
    }

    #[test]
    fn a_picture_is_looked_at_once_and_not_again_after_every_restart() {
        let (dir, clip, log) = dark_dir("kept");
        let night = dir.join("b.mp4");
        std::fs::write(&night, b"a night").unwrap();
        let looks = || frames(&PathBuf::from(format!("{}.looks", log.display()))).len();
        let start = |ffmpeg: &str| Thumbnails::new(dir.join("cache"), ffmpeg.to_string(), 1);
        let lit = start(&fake::ffmpeg_dark(&dir, &log, "20")).picture(&clip).unwrap().unwrap();
        let ffmpeg = fake::ffmpeg_dark(&dir, &log, "never");
        let dark = start(&ffmpeg).picture(&night).unwrap().unwrap();
        assert!(lit.dark.is_none() && dark.dark.is_some());
        let made = (frames(&log).len(), looks());
        assert_eq!(made, (9, 9));
        let list = dir.join("cache").join(LOOKED_AT);
        let same = |t: &Thumbnails| assert_eq!((t.picture(&clip).unwrap().unwrap(), t.picture(&night).unwrap().unwrap()), (lit.clone(), dark.clone()));
        same(&start(&ffmpeg));
        assert_eq!((frames(&log).len(), looks()), made, "nothing runs");
        // a cache from before the list: one look each, and none after the next start
        std::fs::remove_file(&list).unwrap();
        same(&start(&ffmpeg));
        assert_eq!(looks(), made.1 + 2);
        same(&start(&ffmpeg));
        assert_eq!(looks(), made.1 + 2);
        // its last line cut short: that picture only
        let text = std::fs::read(&list).unwrap();
        std::fs::write(&list, &text[..text.len() - 1]).unwrap();
        same(&start(&ffmpeg));
        assert_eq!(looks(), made.1 + 3);
        same(&start(&ffmpeg));
        assert_eq!(looks(), made.1 + 3);
        assert_eq!(frames(&log).len(), made.0, "no picture is made again");
        // the last line of a picture counts, and those of pictures gone are dropped
        let name = lit.file.file_name().unwrap().to_string_lossy().into_owned();
        std::fs::write(&list, format!("{name} lit 5\ngone.jpg lit 5\n{name} dark 7\n")).unwrap();
        assert_eq!(start(&ffmpeg).picture(&clip).unwrap().unwrap().dark, Some(7));
        assert_eq!(std::fs::read_to_string(&list).unwrap(), format!("{name} dark 7\n"));
        // pruned: made again, and what it shows now is what is kept
        std::fs::remove_file(&lit.file).unwrap();
        let again = start(&ffmpeg).picture(&clip).unwrap().unwrap();
        assert!(again.dark.is_some() && again.file != lit.file);
        let made = (frames(&log).len(), looks());
        assert_eq!(start(&ffmpeg).picture(&clip).unwrap().unwrap(), again);
        assert_eq!((frames(&log).len(), looks()), made);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clip_converted_in_place_keeps_its_picture_and_what_is_known_of_its_light() {
        // lit at 3 seconds, or dark all through
        for lit in ["3", "never"] {
            let (dir, clip, log) = dark_dir(&format!("carried-{lit}"));
            let runs = || (frames(&log).len(), frames(&PathBuf::from(format!("{}.looks", log.display()))).len());
            let ffmpeg = fake::ffmpeg_dark(&dir, &log, lit);
            let start = || Thumbnails::new(dir.join("cache"), ffmpeg.clone(), 1);
            let t = start();
            let was = t.picture(&clip).unwrap().unwrap();
            assert_eq!(was.dark.is_some(), lit == "never");
            let made = runs();
            let md = std::fs::metadata(&clip).unwrap();
            let old = (md.len(), crate::scanner::ms_of(md.mtime(), md.mtime_nsec()));
            std::fs::write(&clip, b"converted, another size").unwrap();
            // (an original of another size or time is not this one's)
            t.carry_over(&clip, old.0 + 1, old.1);
            t.carry_over(&clip, old.0, old.1 - 5000.0);
            assert!(was.file.exists());
            t.carry_over(&clip, old.0, old.1);
            let now = t.picture(&clip).unwrap().unwrap();
            assert!(now.file != was.file && !was.file.exists());
            assert_eq!((now.dark, runs()), (was.dark, made), "nothing runs");
            assert_eq!(start().picture(&clip).unwrap().unwrap(), now, "also after a restart");
            assert_eq!((runs(), pictures(&dir.join("cache"))), (made, 1));
            // a picture the clip has of its own is not replaced
            let older = t.dir.join(format!("{}.jpg", Thumbnails::key_of(&clip, 1, 1.0)));
            std::fs::write(&older, b"\xff\xd8older").unwrap();
            let kept = std::fs::read(&now.file).unwrap();
            t.carry_over(&clip, 1, 1.0);
            assert!(older.exists());
            assert_eq!((t.picture(&clip).unwrap().unwrap(), std::fs::read(&now.file).unwrap()), (now, kept));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_picture_that_could_not_be_looked_at_is_shown_and_looked_at_after_the_next_start() {
        let (dir, clip, log) = dark_dir("blind");
        let t = Thumbnails::new(dir.join("cache"), fake::ffmpeg_blind(&dir), 1);
        let p = t.picture(&clip).unwrap().unwrap();
        assert_eq!((p.dark, std::fs::read(&p.file).unwrap()), (None, b"\xff\xd8K".to_vec()));
        assert!(!t.dir.join(LOOKED_AT).exists(), "taken for lit, not kept as such");
        let t = Thumbnails::new(dir.join("cache"), fake::ffmpeg_dark(&dir, &log, "20"), 1);
        let p = t.picture(&clip).unwrap().unwrap();
        assert_eq!((p.dark, std::fs::read(&p.file).unwrap()), (None, b"\xff\xd8W".to_vec()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_black_picture_gives_way_to_a_later_moment_also_one_cached_before() {
        let (dir, clip, log) = dark_dir("later");
        let ffmpeg = fake::ffmpeg_dark(&dir, &log, "20");
        let t = Thumbnails::new(dir.join("cache"), ffmpeg.clone(), 1);
        let out = t.dir.join(format!("{}.jpg", Thumbnails::key(&clip, &std::fs::metadata(&clip).unwrap())));
        assert_eq!(t.picture(&clip).unwrap(), Some(Picture { file: out.clone(), dark: None }));
        assert_eq!(frames(&log), ["1", "3", "8", "20"]);
        // as an older version cached it: black, and no list of what was looked at; replaced when it
        // is asked for
        std::fs::write(&out, b"\xff\xd8K").unwrap();
        std::fs::remove_file(t.dir.join(LOOKED_AT)).unwrap();
        let t = Thumbnails::new(dir.join("cache"), ffmpeg, 1);
        assert_eq!(t.picture(&clip).unwrap(), Some(Picture { file: out.clone(), dark: None }));
        assert_eq!(std::fs::read(&out).unwrap(), b"\xff\xd8W");
        assert_eq!(t.for_clip(&clip).unwrap(), Some(out));
        assert_eq!(frames(&log), ["1", "3", "8", "20", "3", "8", "20"], "one look, not one a request");
        assert_eq!(pictures(&t.dir), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dark_night_keeps_its_best_picture_and_is_not_made_again() {
        let (dir, clip, log) = dark_dir("night");
        let ffmpeg = fake::ffmpeg_dark(&dir, &log, "never");
        for start in 0..2 {
            let t = Thumbnails::new(dir.join("cache"), ffmpeg.clone(), 1);
            for _ in 0..3 {
                let p = t.picture(&clip).unwrap().unwrap();
                assert!(p.file.to_string_lossy().ends_with(".dark.jpg") && p.dark.is_some(), "{p:?}");
            }
            assert_eq!(frames(&log), ["1", "3", "8", "20", "40"], "start {start}");
            assert_eq!(pictures(&t.dir), 1);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn practically_black_is_not_a_street_at_night() {
        let mut p = vec![3u8; MEASURED * 3];
        assert!(light_in(&p).dark && !light_in(&p).empty());
        // (a lamp or two, a screen: still nothing to see)
        p[..12 * 3].fill(255);
        assert!(light_in(&p).dark);
        p[..60 * 3].fill(90);
        assert!(!light_in(&p).dark);
    }

    /// A picture of one colour, as it is measured.
    fn flat(colour: [u8; 3]) -> Vec<u8> {
        colour.repeat(MEASURED)
    }

    #[test]
    fn an_empty_camera_picture_is_the_worst_dark_one() {
        let black = light_in(&flat([2, 2, 2]));
        for colour in [[0, 84, 0], [0, 135, 0], [0, 77, 0], [0, 0, 0], [3, 133, 5]] {
            let l = light_in(&flat(colour));
            assert!(l.empty() && l.sum < black.sum, "{colour:?} {l:?}");
        }
        // (a little noise in it, as a JPEG leaves; a few pixels of something else)
        let mut p = flat([0, 84, 0]);
        for (i, v) in p.iter_mut().enumerate() {
            *v += (i % 5) as u8;
        }
        p[..20 * 3].fill(200);
        assert!(light_in(&p).empty());
        // half of it empty and the rest black: dark, but better than none
        let mut p = flat([0, 135, 0]);
        p[..MEASURED * 3 / 2].fill(4);
        let l = light_in(&p);
        assert!(l.dark && !l.empty());
    }

    #[test]
    fn a_green_scene_is_not_an_empty_picture() {
        // a meadow, a green wall in light, one all green but not even
        for colour in [[70, 120, 50], [30, 135, 30], [0, 220, 0]] {
            assert!(!light_in(&flat(colour)).dark, "{colour:?}");
        }
        let uneven: Vec<u8> = (0..MEASURED).flat_map(|i| [0, 60 + (i % 100) as u8, 0]).collect();
        assert!(!light_in(&uneven).dark);
    }

    #[test]
    fn an_empty_picture_gives_way_to_another_moment_also_in_a_short_clip() {
        // the clip's length in moments that are not there; where it shows something; what is tried
        let cases: [(&str, &str, &[&str]); 3] = [
            ("", "3", &["1", "3"]),
            ("3 8 20 40", "2", &["1", "3", "2"]),
            ("1 2 3 8 20 40", "0.5", &["1", "0", "3", "2", "0.5"]),
        ];
        for (i, (missing, lit, tried)) in cases.into_iter().enumerate() {
            let (dir, clip, log) = dark_dir(&format!("empty-{i}"));
            let t = Thumbnails::new(dir.join("cache"), fake::ffmpeg_frames(&dir, &log, lit, "E", missing), 1);
            let p = t.picture(&clip).unwrap().unwrap();
            assert_eq!((p.dark, std::fs::read(&p.file).unwrap()), (None, b"\xff\xd8W".to_vec()), "{missing}");
            assert_eq!(frames(&log), tried);
            assert_eq!(pictures(&t.dir), 1);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn empty_pictures_an_older_version_kept_are_tried_once_more_by_themselves() {
        // kept as lit, or as a dark one
        for ext in [".jpg", ".dark.jpg"] {
            for lit in ["8", "never"] {
                let (dir, clip, log) = dark_dir(&format!("empty-kept{ext}-{lit}"));
                let ffmpeg = fake::ffmpeg_frames(&dir, &log, lit, "E", "");
                let key = Thumbnails::key(&clip, &std::fs::metadata(&clip).unwrap());
                let cache = dir.join("cache");
                std::fs::write(cache.join(format!("{key}{ext}")), b"\xff\xd8E").unwrap();
                std::fs::write(cache.join(LOOKED_AT_BEFORE), format!("{key}{ext} lit 50000\n")).unwrap();
                let p = Thumbnails::new(cache.clone(), ffmpeg.clone(), 1).picture(&clip).unwrap().unwrap();
                assert_eq!(p.dark, if lit == "8" { None } else { Some(0) }, "{ext} {lit}");
                assert_eq!(pictures(&cache), 1);
                assert!(!cache.join(LOOKED_AT_BEFORE).exists());
                let made = frames(&log);
                assert_eq!(made, if lit == "8" { vec!["3", "8"] } else { vec!["3", "8", "20", "40", "2", "0.5", "0.2"] });
                // once, not at every start
                assert_eq!(Thumbnails::new(cache, ffmpeg, 1).picture(&clip).unwrap().unwrap(), p);
                assert_eq!(frames(&log), made);
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }

    #[test]
    fn teslas_own_picture_is_looked_at_once_when_it_is_small() {
        let (dir, _, log) = dark_dir("tesla");
        let t = Thumbnails::new(dir.join("cache"), fake::ffmpeg_dark(&dir, &log, "never"), 1);
        let looks = || frames(&PathBuf::from(format!("{}.looks", log.display()))).len();
        let png = |name: &str, bytes: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let (empty, street, night) = (png("empty.png", b"\x89PNG E"), png("street.png", b"\x89PNG W"), png("night.png", b"\x89PNG K"));
        for _ in 0..2 {
            assert!(t.is_empty(&empty));
            assert!(!t.is_empty(&street) && !t.is_empty(&night), "a dark one is still Tesla's picture");
        }
        assert_eq!(looks(), 3);
        // a large one shows something, and one that is no PNG cannot be told
        let mut large = b"\x89PNG E".to_vec();
        large.resize(PLAINLY_SHOWN as usize, 0);
        assert!(!t.is_empty(&png("large.png", &large)) && !t.is_empty(&png("other.png", b"E")) && !t.is_empty(&dir.join("none.png")));
        assert_eq!(looks(), 3);
        assert_eq!(pictures(&t.dir), 0, "no work file is left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_who_stops_waiting_gives_up_the_place_and_the_line_goes_on() {
        let slots = Slots::new(|| 1);
        let held = slots.take();
        let began = Instant::now();
        assert!(slots.take_until(Instant::now() + Duration::from_millis(200)).is_none());
        assert!(began.elapsed() < Duration::from_secs(3));
        let s = slots.clone();
        let next = std::thread::spawn(move || s.take_until(Instant::now() + Duration::from_secs(10)).is_some());
        std::thread::sleep(Duration::from_millis(50));
        drop(held);
        assert!(next.join().unwrap(), "the ticket given up is skipped");
        let _again = slots.take();
    }

    #[test]
    fn a_folder_of_pictures_keeps_the_newest_and_no_old_work_files() {
        let dir = std::env::temp_dir().join(format!("lean-thumb-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = std::time::SystemTime::now();
        let put = |name: &str, age: u64| {
            let p = dir.join(name);
            std::fs::write(&p, b"x").unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(now - Duration::from_secs(age)).unwrap();
        };
        for (i, n) in ["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"].iter().enumerate() {
            put(n, 1000 - i as u64 * 100);
        }
        put("old.jpg.1.tmp.jpg", 3600);
        put("new.jpg.2.tmp.jpg", 5);
        put("notes.txt", 9999);
        prune(&dir, 3);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["c.jpg", "d.jpg", "e.jpg", "new.jpg.2.tmp.jpg", "notes.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_place_goes_to_who_asked_first_even_when_another_frees_and_asks_again_at_once() {
        use std::sync::atomic::AtomicBool;
        let slots = Slots::new(|| 1);
        let mut held = Some(slots.take());
        let (round, got) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let waiting = {
            let (s, round, got) = (slots.clone(), round.clone(), got.clone());
            std::thread::spawn(move || {
                let _place = s.take();
                got.store(true, Ordering::SeqCst);
                round.load(Ordering::SeqCst)
            })
        };
        std::thread::sleep(Duration::from_millis(100));
        // (this thread frees its place and asks again at once, twenty times)
        for i in 1..=20 {
            round.store(i, Ordering::SeqCst);
            drop(held.take());
            held = Some(slots.take());
        }
        drop(held);
        assert!(got.load(Ordering::SeqCst));
        assert_eq!(waiting.join().unwrap(), 1, "the one waiting first got the first place freed");
    }

    #[test]
    fn thumbnails_follow_the_limit_asked_each_time_one_would_start() {
        let dir = std::env::temp_dir().join(format!("lean-thumbs-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("runs.log");
        let limit = Arc::new(AtomicUsize::new(1));
        let l = limit.clone();
        let thumbs = Arc::new(Thumbnails::with_slots(dir.join("cache"), fake::ffmpeg(&dir, &log), Slots::new(move || l.load(Ordering::SeqCst))));
        let make = |names: &[&str]| {
            let runs: Vec<_> = names
                .iter()
                .map(|n| {
                    let clip = dir.join(n);
                    std::fs::write(&clip, n.as_bytes()).unwrap();
                    let t = thumbs.clone();
                    std::thread::spawn(move || t.for_clip(&clip).unwrap().is_some())
                })
                .collect();
            runs.into_iter().all(|r| r.join().unwrap())
        };
        assert!(make(&["a.mp4", "b.mp4", "c.mp4"]));
        assert_eq!(fake::most_at_once(&log), 1);
        std::fs::remove_file(&log).unwrap();
        limit.store(3, Ordering::SeqCst);
        assert!(make(&["d.mp4", "e.mp4", "f.mp4"]));
        assert!(fake::most_at_once(&log) >= 2, "a raised limit runs more at once");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
