//! Scrub previews (a port of server/scrubFrames.js, scrubKeyframes.js and
//! scrubPrepare.js): one small frame for every second of a clip in a single
//! JPEG grid (10 x 7 frames, 240 pixels wide), made with ffmpeg run as a
//! child process (at low priority unless someone waits for it) and cached in
//! DATA_PATH/scrub under the Node server's names. A clip with a keyframe at least every 1.1 s (Tesla's
//! own) is made from its keyframes alone: the sample table says where each
//! keyframe is, only those samples are read and ffmpeg gets them as an H.264
//! stream of one picture a second. Other clips have every frame decoded.
//! Making one also prepares the next clip of the same camera, and after each
//! scan the newest days are prepared ahead (newest first, one at a time).
//! ffmpeg only reads the clip; what it writes goes to the cache.

use super::ctx::Ctx;
use super::js;
use super::telemetry_api::{Places, LINE_WAIT, WAITING_EACH, WAITING_MOST};
use crate::mp4;
use crate::scanner::FileList;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

pub const COLS: u32 = 10;
pub const ROWS: u32 = 7;
pub const FRAME_WIDTH: u32 = 240;
const MAX_CACHED: usize = 6_000;
const MAX_QUEUED: usize = 200;
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long the keyframe probe (ffprobe over every packet) may take
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// A keyframe sample larger than this is not read (a damaged sample table)
const MAX_PICK_BYTES: u32 = 16 << 20;
const SETTLE_MS: f64 = 2.0 * 60_000.0;
/// A clip whose grid could not be made is not tried again for this long when it is asked for
/// (a page asks each time the pointer passes it, and one try can take a minute)
const FAILED_FOR: Duration = Duration::from_secs(120);
/// The next clip is prepared with the one opened only while fewer than this many wait in line
const AHEAD_LINE: usize = 8;
/// How often a clip's preview is tried ahead before it is left to when the clip is opened.
const TRIES: u32 = 3;
/// What follows the filters in every grid's ffmpeg: one JPEG at -q:v 6, made with one encoder
/// thread and one filter-graph thread. Left out, both counts follow every core the machine has
/// (not the container's share), and each thread holds frames and tables of its own: about 3 MB
/// more per ffmpeg on 4 cores, 10 to 20 MB on 32. The decoder is what takes the time; the scale
/// to 240 pixels and the one JPEG are not measurably slower, and their output is the same at
/// any thread count.
const GRID_TAIL: [&str; 12] = ["-an", "-sn", "-dn", "-frames:v", "1", "-q:v", "6", "-threads", "1", "-filter_threads", "1", "-y"];

/// A keyframe: (sample index, pts, duration, offset, size)
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key {
    pub index: u32,
    pub pts: f64,
    pub duration: f64,
    pub offset: u64,
    pub size: u32,
}

/// round half away from zero (av_rescale_q_rnd AV_ROUND_NEAR_INF)
fn round_near(x: f64) -> f64 {
    if x < 0.0 { -(-x + 0.5).floor() } else { (x + 0.5).floor() }
}

/// The keyframe for each second shown, as FFmpeg's fps filter (round near, eof pass) picks it.
pub fn picks_for(keys: &[Key], scale: f64, edit_end: Option<f64>) -> Vec<Key> {
    let mut shown: Vec<Key> = keys.iter().filter(|k| edit_end.map_or(true, |e| k.pts < e)).copied().collect();
    shown.sort_by(|a, b| a.pts.partial_cmp(&b.pts).unwrap());
    let Some(last) = shown.last().copied() else { return Vec::new() };
    let second = |k: &Key| round_near(k.pts / scale);
    let end = ((last.pts + last.duration) / scale).ceil();
    let mut picks = Vec::new();
    let mut j = 0;
    let mut t = second(&shown[0]);
    while t < end && picks.len() < 7200 {
        while j + 1 < shown.len() && second(&shown[j + 1]) <= t {
            j += 1;
        }
        picks.push(shown[j]);
        t += 1.0;
    }
    picks
}

/// What the sample table says about a clip (keyframePlan): the longest gap between
/// keyframes (s), and for H.264 the picks and the SPS/PPS to write them with.
pub struct Plan {
    pub gap: f64,
    pub picks: Vec<Key>,
    pub config: Option<(usize, Vec<Vec<u8>>)>,
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn avc_config(desc: &[u8]) -> Result<Option<(usize, Vec<Vec<u8>>)>, ()> {
    let Some(at) = desc.windows(4).position(|w| w == b"avcC") else { return Ok(None) };
    if at < 4 {
        return Ok(None);
    }
    let c = at + 4;
    let length_size = (*desc.get(c + 4).ok_or(())? & 3) as usize + 1;
    let mut sets = Vec::new();
    let mut p = c + 5;
    let sps = *desc.get(p).ok_or(())? & 31;
    p += 1;
    for _ in 0..sps {
        let n = be16(desc, p).ok_or(())?;
        sets.push(desc.get(p + 2..(p + 2 + n).min(desc.len())).ok_or(())?.to_vec());
        p += 2 + n;
    }
    let pps = *desc.get(p).ok_or(())?;
    p += 1;
    for _ in 0..pps {
        let n = be16(desc, p).ok_or(())?;
        sets.push(desc.get(p + 2..(p + 2 + n).min(desc.len())).ok_or(())?.to_vec());
        p += 2 + n;
    }
    if sets.is_empty() || p > desc.len() || length_size == 3 {
        return Ok(None);
    }
    Ok(Some((length_size, sets)))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub fn keyframe_plan(path: &Path) -> Option<Plan> {
    let file = std::fs::File::open(path).ok()?;
    let tree = mp4::open_tree(&file).ok()?;
    let (track, _) = mp4::video_track(&tree).ok()?;
    let samples = mp4::sample_index(&tree, track).ok()?;
    if samples.is_empty() {
        return None;
    }
    let scale = mp4::timescale(&tree, track).ok()? as f64;
    let stss = track.find_all(b"stss");
    if stss.len() > 1 {
        return None;
    }
    let sync: Vec<usize> = match stss.first() {
        Some(b) => {
            let p = tree.payload(b).ok()?;
            let count = be32(p, 4)? as usize;
            if p.len() < 8 + count * 4 {
                return None;
            }
            (0..count).filter_map(|i| be32(p, 8 + i * 4)).filter(|&n| n >= 1 && n as usize <= samples.len()).map(|n| n as usize - 1).collect()
        }
        None => (0..samples.len()).collect(),
    };
    let keys: Vec<Key> = sync.iter().map(|&i| &samples[i]).map(|s| Key { index: s.index, pts: s.pts as f64, duration: s.duration as f64, offset: s.offset, size: s.size }).collect();
    if keys.is_empty() {
        return None;
    }
    let mut gap: f64 = 0.0;
    for w in keys.windows(2) {
        gap = gap.max((w[1].pts - w[0].pts) / scale);
    }
    let mut edit_end = None;
    if let Some(elst) = track.first(b"elst") {
        let e = tree.payload(elst).ok()?;
        let mvhd = tree.root.first(b"mvhd")?;
        let m = tree.payload(mvhd).ok()?;
        let movie_scale = if m.first() == Some(&1) { be32(m, 20)? } else { be32(m, 12)? } as f64;
        let segment = if e.first() == Some(&1) { u64::from_be_bytes(e.get(8..16)?.try_into().ok()?) as f64 } else { be32(e, 8)? as f64 };
        if movie_scale != 0.0 && segment != 0.0 {
            edit_end = Some(segment * scale / movie_scale);
        }
    }
    let desc = tree.payload(track.first(b"stsd")?).ok()?;
    let config = if desc.get(12..16) == Some(b"avc1") { avc_config(desc).ok()? } else { None };
    if config.is_none() {
        return Some(Plan { gap, picks: Vec::new(), config: None });
    }
    Some(Plan { gap, picks: picks_for(&keys, scale, edit_end), config })
}

/// The picked keyframes as an H.264 stream with start codes, written to `out`.
fn write_picks(path: &Path, plan: &Plan, out: &mut dyn Write) -> std::io::Result<()> {
    let file = std::fs::File::open(path)?;
    let (ls, sets) = plan.config.as_ref().unwrap();
    let mut last: Option<(u32, Vec<u8>)> = None;
    for k in &plan.picks {
        if k.size > MAX_PICK_BYTES {
            continue;
        }
        if last.as_ref().map_or(true, |l| l.0 != k.index) {
            let mut buf = vec![0u8; k.size as usize];
            let n = read_some(&file, &mut buf, k.offset)?;
            buf.truncate(n);
            last = Some((k.index, buf));
        }
        let data = &last.as_ref().unwrap().1;
        let mut chunk = Vec::with_capacity(data.len() + 64);
        for s in sets {
            chunk.extend([0, 0, 0, 1]);
            chunk.extend_from_slice(s);
        }
        let mut p = 0;
        while p + ls <= data.len() {
            let mut n = 0usize;
            for b in &data[p..p + ls] {
                n = n * 256 + *b as usize;
            }
            p += ls;
            if n == 0 || p + n > data.len() {
                break;
            }
            chunk.extend([0, 0, 0, 1]);
            chunk.extend_from_slice(&data[p..p + n]);
            p += n;
        }
        out.write_all(&chunk)?;
    }
    Ok(())
}

fn read_some(file: &std::fs::File, buf: &mut [u8], pos: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    let mut got = 0;
    while got < buf.len() {
        match file.read_at(&mut buf[got..], pos + got as u64)? {
            0 => break,
            n => got += n,
        }
    }
    Ok(got)
}

/// Wait for a child, killed after the timeout; its exit code, -1 when it did not end well.
fn wait(mut child: Child, limit: Duration) -> i32 {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return s.code().unwrap_or(-1),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return -1;
            }
        }
    }
}

/// A child fed on its stdin by `feed` on a thread of its own, so the deadline runs from the
/// start: one that stops reading is killed, and the writer then ends on the closed pipe. (The
/// writer is not waited for: it may be stuck in a read of the share.)
fn wait_fed(mut child: Child, limit: Duration, feed: impl FnOnce(&mut std::process::ChildStdin) + Send + 'static) -> i32 {
    if let Some(mut stdin) = child.stdin.take() {
        let spawned = std::thread::Builder::new().name("scrub-feed".into()).spawn(move || feed(&mut stdin));
        if spawned.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return -1;
        }
    }
    wait(child, limit)
}

/// A child's whole stdout when it exits well within the limit; None when it fails or is killed
/// at the limit. (stdout is read on a thread so a full pipe cannot hold the deadline up.)
fn output_within(mut child: Child, limit: Duration) -> Option<Vec<u8>> {
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let code = wait(child, limit);
    let out = reader.join().unwrap_or_default();
    (code == 0).then_some(out)
}

/// Only for a grid nobody waits for: one asked for keeps the priority of the pages, above a
/// conversion's tools.
fn lower_priority(child: &Child) {
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, child.id(), crate::jobs::BACKGROUND_NICE);
    }
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut b);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

type Waiter = Arc<(Mutex<Option<Option<PathBuf>>>, Condvar)>;

/// Set once whoever asked for a grid is gone (its request dropped: the browser closed it).
#[derive(Clone, Default)]
pub struct Gone(Arc<std::sync::atomic::AtomicBool>);

/// Says so when it is dropped.
pub struct Here(Gone);

impl Gone {
    /// Held by the request while its answer is waited for.
    pub fn held(&self) -> Here {
        Here(self.clone())
    }

    fn is(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for Here {
    fn drop(&mut self) {
        self.0 .0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

thread_local! {
    /// who the request this thread answers is from
    static ASKED_BY: std::cell::RefCell<Option<Gone>> = const { std::cell::RefCell::new(None) };
}

/// Answer a request of `gone`: a grid it asks for (`get`, urgent) leaves the line when it is gone.
pub fn asked_by<T>(gone: Gone, f: impl FnOnce() -> T) -> T {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            ASKED_BY.with(|a| *a.borrow_mut() = None);
        }
    }
    ASKED_BY.with(|a| *a.borrow_mut() = Some(gone));
    let _clear = Clear;
    f()
}

/// Too many wait for a grid, or this one waited in line too long: to be asked for again, and no
/// sign that the clip has none.
#[derive(Debug, PartialEq)]
pub struct Busy;

struct Job {
    video: PathBuf,
    target: PathBuf,
    /// made ahead after a scan: it takes the clip's time
    ahead: bool,
    /// someone waits for it
    asked: bool,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    running: usize,
    in_flight: HashMap<PathBuf, Waiter>,
    written: usize,
    prepared: bool,
}

pub struct ScrubFrames {
    pub dir: PathBuf,
    ffmpeg: String,
    ffprobe: Option<String>,
    /// ffmpeg's and the keyframe probe's time limits (TIMEOUT, PROBE_TIMEOUT)
    run_limit: Duration,
    probe_limit: Duration,
    most: Box<dyn Fn() -> usize + Send + Sync>,
    q: Mutex<Queue>,
    /// the requests waiting for a grid that is not made yet
    waiting: Places,
    /// how long one waits in line (LINE_WAIT)
    line_wait: Duration,
    /// clips whose grid could not be made (by its cache file), and when
    failed: Mutex<HashMap<PathBuf, Instant>>,
    /// folders' clip names as listed lately (next_clip_of), by folder
    listings: Mutex<HashMap<PathBuf, Listing>>,
    /// the scans, for the next clip of a camera without listing its folder (know_scans)
    scans: OnceLock<Arc<dyn Ctx>>,
    /// each vehicle's clips by folder and name, while its file list is that one
    orders: Mutex<HashMap<String, OrderOf>>,
}

/// The file list the clips were sorted from (held weakly: its place is not reused while this is
/// kept) and their places in it, by folder and then name.
type OrderOf = (Weak<FileList>, Arc<Vec<u32>>);

/// a rel's folder and file name
fn folder_and_name(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

/// The folders whose clip names are kept (a RecentClips folder can hold tens of thousands).
const LISTINGS_KEPT: usize = 4;

/// A folder's stamp: (device, inode, mtime, mtime ns, ctime, ctime ns). An entry made, removed or
/// renamed in it changes its mtime and ctime.
type DirStamp = (u64, u64, i64, i64, i64, i64);

/// A folder's clip names (is_clip_name), sorted, as listed while it had this stamp.
struct Listing {
    stamp: DirStamp,
    used: u64,
    names: Arc<Vec<String>>,
}

fn dir_stamp(md: &std::fs::Metadata) -> DirStamp {
    (md.dev(), md.ino(), md.mtime(), md.mtime_nsec(), md.ctime(), md.ctime_nsec())
}

/// A folder unchanged for the last few seconds (an entry made now cannot keep its stamp), on a
/// local disk (where the stamp is the kernel's own, not a network or FUSE mount's cached copy).
fn listing_keepable(dir: &Path, md: &std::fs::Metadata, now: SystemTime) -> bool {
    let settled = now.duration_since(std::time::UNIX_EPOCH).is_ok_and(|d| md.ctime() <= d.as_secs() as i64 - 3);
    settled && crate::api::local_disk_at(dir)
}

fn is_clip_name(name: &str) -> Option<String> {
    // ^(\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2})-([a-z_]+)\.mp4$ (any case)
    let lower = name.to_lowercase();
    let stem = lower.strip_suffix(".mp4")?;
    if stem.len() < 21 || !stem.is_char_boundary(19) || js::stamp_in(&stem[..19]).is_none() || stem.as_bytes()[19] != b'-' {
        return None;
    }
    let cam = &stem[20..];
    (!cam.is_empty() && cam.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')).then(|| cam.to_string())
}

impl ScrubFrames {
    pub fn new(dir: PathBuf, ffmpeg: String, ffprobe: Option<String>, most: impl Fn() -> usize + Send + Sync + 'static) -> Arc<ScrubFrames> {
        Arc::new(ScrubFrames { dir, ffmpeg, ffprobe, run_limit: TIMEOUT, probe_limit: PROBE_TIMEOUT, most: Box::new(most), q: Mutex::new(Queue::default()), waiting: Places::new(WAITING_MOST, WAITING_EACH), line_wait: LINE_WAIT, failed: Mutex::default(), listings: Mutex::default(), scans: OnceLock::new(), orders: Mutex::default() })
    }

    /// Take the next clip of a camera from the last scan: listing a folder on a network share for
    /// each clip opened takes long, and the video loads from the same share.
    pub fn know_scans(&self, ctx: Arc<dyn Ctx>) {
        let _ = self.scans.set(ctx);
    }

    fn prune(&self) {
        let Ok(list) = std::fs::read_dir(&self.dir) else { return };
        let mut names: Vec<(f64, PathBuf)> = list
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".jpg"))
            .filter_map(|e| e.metadata().ok().map(|m| (crate::scanner::ms_of(m.mtime(), m.mtime_nsec()), e.path())))
            .collect();
        if names.len() <= MAX_CACHED {
            return;
        }
        names.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let n = names.len() - MAX_CACHED;
        for (_, p) in names.into_iter().take(n) {
            let _ = std::fs::remove_file(p);
        }
    }

    /// The cache file of a clip as it is now (None for an empty one)
    pub fn cache_path_for(&self, video: &Path) -> Option<PathBuf> {
        let md = std::fs::metadata(video).ok()?;
        if !md.is_file() || md.size() == 0 {
            return None;
        }
        Some(self.cache_path_of(video, md.size(), crate::scanner::ms_of(md.mtime(), md.mtime_nsec())))
    }

    /// The cache file of a clip of this size and time
    fn cache_path_of(&self, video: &Path, size: u64, mtime_ms: f64) -> PathBuf {
        let key = js::sha1_hex(format!("scrub2\0{}\0{}\0{}", video.to_string_lossy(), size, js::num(js::js_round(mtime_ms))).as_bytes());
        self.dir.join(format!("{key}.jpg"))
    }

    /// The clip was converted in place: the grid made from the original (of this size and time)
    /// becomes the converted clip's. It shows the same pictures, and making it again would decode
    /// every frame, a converted clip having too few keyframes. Whether one was carried over; when
    /// not, the grid is made as for any clip.
    pub fn carry_over(&self, video: &Path, old_size: u64, old_mtime_ms: f64) -> bool {
        let Some(new) = self.cache_path_for(video) else { return false };
        let old = self.cache_path_of(video, old_size, old_mtime_ms);
        let made = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.len() > 0);
        old != new && made(&old) && !made(&new) && std::fs::rename(&old, &new).is_ok()
    }

    /// The grid of a clip when it is made already: nothing is made, prepared or touched.
    pub fn cached(&self, video: &Path) -> Option<PathBuf> {
        self.cache_path_for(video).filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() > 0))
    }

    /// The longest gap between keyframes from the packets' flags (ffprobe); infinity when unknown.
    fn keyframe_gap(&self, video: &Path, asked: bool) -> f64 {
        let Some(probe) = &self.ffprobe else { return f64::INFINITY };
        let Ok(child) = Command::new(probe)
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time,flags", "-of", "csv=p=0", "-protocol_whitelist", "file"])
            .arg(video)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return f64::INFINITY;
        };
        if !asked {
            lower_priority(&child);
        }
        // (one that hangs, on a stalled share or an odd file, is killed: the gap is unknown)
        let Some(out) = output_within(child, self.probe_limit) else { return f64::INFINITY };
        let (mut last, mut gap) = (None::<f64>, 0f64);
        for line in String::from_utf8_lossy(&out).lines() {
            let mut it = line.split(',');
            let (t, flags) = (it.next().unwrap_or(""), it.next());
            if !flags.is_some_and(|f| f.contains('K')) {
                continue;
            }
            let at = js::number_str(t);
            if !at.is_finite() {
                continue;
            }
            if let Some(l) = last {
                gap = gap.max(at - l);
            }
            last = Some(at);
        }
        if last.is_some() { gap } else { f64::INFINITY }
    }

    fn generate(&self, Job { video, target, ahead, asked }: &Job) -> Option<PathBuf> {
        let tmp = PathBuf::from(format!("{}.{}.{}.tmp.jpg", target.display(), std::process::id(), random_hex(4)));
        // (each time: the folder may be deleted while the server runs)
        let _ = std::fs::create_dir_all(&self.dir);
        let out = (|| {
            let plan = keyframe_plan(video);
            let gap = match &plan {
                Some(p) => p.gap,
                None => self.keyframe_gap(video, *asked),
            };
            let quick = gap <= 1.1;
            let vf_tile = format!("scale={FRAME_WIDTH}:-2,setsar=1,tile={COLS}x{ROWS}");
            let tail = GRID_TAIL;
            let status = match plan.as_ref().filter(|p| quick && p.config.is_some() && !p.picks.is_empty()) {
                Some(p) => {
                    let mut cmd = Command::new(&self.ffmpeg);
                    cmd.args(["-hide_banner", "-loglevel", "error", "-threads", "2", "-f", "h264", "-framerate", "1", "-i", "pipe:0", "-vf", &vf_tile]).args(tail).arg(&tmp);
                    let Ok(child) = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return None };
                    if !asked {
                        lower_priority(&child);
                    }
                    let (clip, picks) = (video.to_path_buf(), Plan { gap: p.gap, picks: p.picks.clone(), config: p.config.clone() });
                    // (ffmpeg may stop reading once it has its grid: a closed pipe is no error; the
                    // deadline counts from the start, the writing included)
                    wait_fed(child, self.run_limit, move |stdin| {
                        let _ = write_picks(&clip, &picks, stdin);
                    })
                }
                None => {
                    let mut cmd = Command::new(&self.ffmpeg);
                    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
                    if quick {
                        // (keyframes alone: each stands by itself, so frame threads only add a
                        // decoder copy and frames in flight; slice threads are as fast or faster)
                        cmd.args(["-skip_frame", "nokey", "-thread_type", "slice"]);
                    } else {
                        cmd.args(["-skip_loop_filter", "all"]);
                    }
                    cmd.args(["-threads", "2", "-protocol_whitelist", "file", "-i"]).arg(video).args(["-vf", &format!("fps=1:eof_action=pass,{vf_tile}")]).args(tail).arg(&tmp);
                    let Ok(child) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return None };
                    if !asked {
                        lower_priority(&child);
                    }
                    wait(child, self.run_limit)
                }
            };
            if status != 0 || std::fs::metadata(&tmp).map_or(true, |m| m.len() == 0) {
                return None;
            }
            if *ahead {
                if let Ok(m) = std::fs::metadata(video).and_then(|m| m.modified()) {
                    let _ = std::fs::File::options().write(true).open(&tmp).and_then(|f| f.set_modified(m));
                }
            }
            std::fs::rename(&tmp, target).ok()?;
            let mut q = self.q.lock().unwrap();
            q.written += 1;
            if q.written % 200 == 0 {
                drop(q);
                self.prune();
            }
            Some(target.to_path_buf())
        })();
        let _ = std::fs::remove_file(&tmp);
        out
    }

    fn pump(self: &Arc<Self>) {
        let mut q = self.q.lock().unwrap();
        while q.running < (self.most)().max(1) {
            let Some(job) = q.jobs.pop_front() else { break };
            q.running += 1;
            let me = self.clone();
            std::thread::spawn(move || {
                let out = me.generate(&job);
                {
                    let mut failed = me.failed.lock().unwrap();
                    failed.retain(|_, at| at.elapsed() < FAILED_FOR);
                    if out.is_none() {
                        failed.insert(job.target.clone(), Instant::now());
                    }
                }
                let w = {
                    let mut q = me.q.lock().unwrap();
                    q.running -= 1;
                    q.in_flight.remove(&job.target)
                };
                if let Some(w) = w {
                    *w.0.lock().unwrap() = Some(out);
                    w.1.notify_all();
                }
                me.pump();
            });
        }
    }

    /// The next clip of the same camera in the same folder, if any.
    fn next_clip_of(&self, video: &Path) -> Option<PathBuf> {
        let name = video.file_name()?.to_string_lossy().into_owned();
        let cam = is_clip_name(&name)?;
        let suffix = format!("-{cam}.mp4");
        let dir = video.parent()?;
        if let Some(next) = self.next_scanned(video, dir, &suffix) {
            return next;
        }
        let names = self.clip_names(dir)?;
        let from = names.partition_point(|n| *n <= name);
        names[from..].iter().find(|n| n.to_lowercase().ends_with(&suffix)).map(|n| dir.join(n))
    }

    /// next_clip_of from the last scan's files; None when they do not list the clip itself. (A
    /// clip added since is missed: this only says what to prepare ahead.)
    fn next_scanned(&self, video: &Path, dir: &Path, suffix: &str) -> Option<Option<PathBuf>> {
        let ctx = self.scans.get()?;
        for v in ctx.vehicles() {
            // (the clip asked for is a real path)
            let root = std::fs::canonicalize(&v.root).unwrap_or_else(|_| v.root.clone());
            let Ok(rel) = video.strip_prefix(&root).or_else(|_| video.strip_prefix(&v.root)) else { continue };
            let rel = rel.to_string_lossy().into_owned();
            let Some(files) = ctx.files(&v.id).filter(|f| f.contains_key(&rel)) else { continue };
            let order = self.order_of(&v.id, &files);
            let at = |i: u32| folder_and_name(files[i as usize].rel.as_str());
            let this = folder_and_name(&rel);
            let from = order.partition_point(|&i| at(i) <= this);
            let next = order[from..].iter().map(|&i| at(i)).take_while(|c| c.0 == this.0).find(|c| c.1.to_lowercase().ends_with(suffix));
            return Some(next.map(|c| dir.join(c.1)));
        }
        None
    }

    /// The clips of a file list (is_clip_name) by folder and name: sorted once per list.
    fn order_of(&self, vid: &str, files: &Arc<FileList>) -> Arc<Vec<u32>> {
        let mut kept = self.orders.lock().unwrap();
        if let Some((list, order)) = kept.get(vid) {
            if std::ptr::eq(list.as_ptr(), Arc::as_ptr(files)) {
                return order.clone();
            }
        }
        let at = |i: u32| folder_and_name(files[i as usize].rel.as_str());
        let mut order: Vec<u32> = (0..files.len() as u32).filter(|&i| is_clip_name(at(i).1).is_some()).collect();
        order.sort_unstable_by(|&a, &b| at(a).cmp(&at(b)));
        let order = Arc::new(order);
        kept.insert(vid.to_string(), (Arc::downgrade(files), order.clone()));
        order
    }

    /// A folder's clip names, sorted: as listed before while its stamp is the same, else listed now.
    fn clip_names(&self, dir: &Path) -> Option<Arc<Vec<String>>> {
        self.clip_names_at(dir, SystemTime::now())
    }

    fn clip_names_at(&self, dir: &Path, now: SystemTime) -> Option<Arc<Vec<String>>> {
        let before = std::fs::metadata(dir).ok();
        if let Some(md) = &before {
            let mut kept = self.listings.lock().unwrap();
            let tick = kept.values().map(|l| l.used).max().unwrap_or(0) + 1;
            if let Some(l) = kept.get_mut(dir).filter(|l| l.stamp == dir_stamp(md)) {
                l.used = tick;
                return Some(l.names.clone());
            }
        }
        let mut names: Vec<String> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| is_clip_name(n).is_some()).collect();
        names.sort();
        let names = Arc::new(names);
        // (kept only when the folder did not change while it was listed)
        let after = std::fs::metadata(dir).ok();
        if let (Some(b), Some(a)) = (&before, &after) {
            if dir_stamp(b) == dir_stamp(a) && listing_keepable(dir, b, now) {
                let mut kept = self.listings.lock().unwrap();
                let tick = kept.values().map(|l| l.used).max().unwrap_or(0) + 1;
                if kept.len() >= LISTINGS_KEPT && !kept.contains_key(dir) {
                    if let Some(oldest) = kept.iter().min_by_key(|(_, l)| l.used).map(|(p, _)| p.clone()) {
                        kept.remove(&oldest);
                    }
                }
                kept.insert(dir.to_path_buf(), Listing { stamp: dir_stamp(b), used: tick, names: names.clone() });
            }
        }
        Some(names)
    }

    /// The grid of a clip, made first when needed (None when it cannot be made).
    /// `urgent`: someone waits (goes first); `next`: prepare the camera's next clip too;
    /// `touch`: a grid used now is kept longest (one made ahead takes the clip's time).
    pub fn get(self: &Arc<Self>, video: &Path, urgent: bool, next: bool, touch: bool) -> Option<PathBuf> {
        self.grid(video, urgent.then_some(""), next, touch).unwrap_or(None)
    }

    /// The grid of a clip `who` opened (urgent, with the next clip's prepared). Err: too many wait
    /// for one, or the line did not move for line_wait.
    pub fn asked(self: &Arc<Self>, video: &Path, who: &str) -> Result<Option<PathBuf>, Busy> {
        self.grid(video, Some(who), true, true)
    }

    fn grid(self: &Arc<Self>, video: &Path, who: Option<&str>, next: bool, touch: bool) -> Result<Option<PathBuf>, Busy> {
        let urgent = who.is_some();
        let s = video.to_string_lossy();
        if !video.is_absolute() || !s.to_lowercase().ends_with(".mp4") {
            return Ok(None);
        }
        {
            let mut q = self.q.lock().unwrap();
            if !q.prepared {
                q.prepared = true;
                let _ = std::fs::create_dir_all(&self.dir);
                drop(q);
                self.prune();
            }
        }
        let Some(target) = self.cache_path_for(video) else { return Ok(None) };
        // (a long line is of clips passed on the timeline: what comes after each of them is not
        // where the pointer stops; looked for on its own thread, so this answer never waits for it)
        if next && self.q.lock().unwrap().jobs.len() < AHEAD_LINE {
            let (me, clip) = (self.clone(), video.to_path_buf());
            std::thread::spawn(move || {
                if let Some(n) = me.next_clip_of(&clip) {
                    me.get(&n, false, false, true);
                }
            });
        }
        if std::fs::metadata(&target).is_ok_and(|m| m.len() > 0) {
            if touch {
                let _ = std::fs::File::options().write(true).open(&target).and_then(|f| f.set_modified(SystemTime::now()));
            }
            return Ok(Some(target));
        }
        if touch && self.failed.lock().unwrap().get(&target).is_some_and(|at| at.elapsed() < FAILED_FOR) {
            return Ok(None);
        }
        // (each request waiting here holds a server thread: only so many do)
        let _place = match who {
            Some(who) => Some(self.waiting.take(who).ok_or(Busy)?),
            None => None,
        };
        let asked = Instant::now();
        let gone = if urgent { ASKED_BY.with(|a| a.borrow().clone()) } else { None };
        let waiter = {
            let mut q = self.q.lock().unwrap();
            match q.in_flight.get(&target).cloned() {
                Some(w) => {
                    if urgent {
                        if let Some(i) = q.jobs.iter().position(|j| j.target == target) {
                            let mut j = q.jobs.remove(i).unwrap();
                            j.asked = true;
                            q.jobs.push_front(j);
                        }
                    }
                    w
                }
                None => {
                    let job = Job { video: video.to_path_buf(), target: target.clone(), ahead: !touch, asked: urgent };
                    if urgent {
                        q.jobs.push_front(job);
                    } else if q.jobs.len() < MAX_QUEUED {
                        q.jobs.push_back(job);
                    } else {
                        return Ok(None);
                    }
                    let w: Waiter = Arc::new((Mutex::new(None), Condvar::new()));
                    q.in_flight.insert(target.clone(), w.clone());
                    w
                }
            }
        };
        self.pump();
        // (never waited for forever: a worker stuck past every limit of its own gives no grid;
        // the time counts from when the job left the queue, so a wait in line is no failure; but a
        // request waits in line for line_wait at most)
        let limit = self.run_limit * 2 + self.probe_limit;
        let look = Duration::from_millis(500).min(limit);
        let mut deadline = Instant::now() + limit;
        let mut r = waiter.0.lock().unwrap();
        while r.is_none() {
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let (got, timed_out) = waiter.1.wait_timeout(r, (deadline - now).min(look)).unwrap();
            r = got;
            if r.is_none() && timed_out.timed_out() {
                // (still in line: the time starts again; or, when whoever asked is gone or waited
                // too long and nobody else waits for it, out of the line: it would hold up the
                // grid asked for now)
                drop(r);
                let mut q = self.q.lock().unwrap();
                if let Some(i) = q.jobs.iter().position(|j| j.target == target) {
                    // (one is the line's own, one is this: others are taken under this lock)
                    let alone = Arc::strong_count(&waiter) <= 2;
                    let left = alone && gone.as_ref().is_some_and(Gone::is);
                    let late = urgent && asked.elapsed() >= self.line_wait;
                    if alone && (left || late) {
                        q.jobs.remove(i);
                        q.in_flight.remove(&target);
                    }
                    if left {
                        return Ok(None);
                    }
                    if late {
                        return Err(Busy);
                    }
                    deadline = Instant::now() + limit;
                }
                drop(q);
                r = waiter.0.lock().unwrap();
            }
        }
        let out = r.clone().unwrap();
        drop(r);
        // a grid asked for now is kept longest, also when it was being made ahead (with the clip's time)
        if touch {
            if let Some(p) = &out {
                let _ = std::fs::File::options().write(true).open(p).and_then(|f| f.set_modified(SystemTime::now()));
            }
        }
        Ok(out)
    }
}

/// Previews made ahead after each scan: the newest `days` days, newest clip first, a few at a
/// time (`at_once`).
pub struct ScrubPrepare {
    ctx: Arc<dyn Ctx>,
    frames: Arc<ScrubFrames>,
    pub days: usize,
    pub max: usize,
    pub pause_ms: u64,
    idle: Box<dyn Fn() -> bool + Send + Sync>,
    run: Mutex<(bool, bool)>,
    done: Mutex<HashMap<PathBuf, String>>,
    /// clips whose preview could not be made: as it was then, and how often
    failed: Mutex<HashMap<PathBuf, (String, u32)>>,
    pub stopped: std::sync::atomic::AtomicBool,
}

impl ScrubPrepare {
    pub fn new(ctx: Arc<dyn Ctx>, frames: Arc<ScrubFrames>, days: usize, idle: impl Fn() -> bool + Send + Sync + 'static) -> Arc<ScrubPrepare> {
        Arc::new(ScrubPrepare { ctx, frames, days, max: 5000, pause_ms: 50, idle: Box::new(idle), run: Mutex::new((false, false)), done: Mutex::new(HashMap::new()), failed: Mutex::new(HashMap::new()), stopped: Default::default() })
    }

    /// SCRUB_PREPARE_DAYS (2; 0 turns it off; at most 30)
    pub fn days_from_env() -> usize {
        match std::env::var("SCRUB_PREPARE_DAYS").ok().map(|s| s.trim().to_string()) {
            None => 2,
            Some(s) => {
                let digits: String = s.chars().enumerate().take_while(|(i, c)| c.is_ascii_digit() || (*i == 0 && (*c == '-' || *c == '+'))).map(|x| x.1).collect();
                match digits.parse::<i64>() {
                    Ok(n) => n.clamp(0, 30) as usize,
                    Err(_) => 2,
                }
            }
        }
    }

    /// The clips still to prepare: (real, key, day, rel), newest first.
    pub fn todo(&self) -> Vec<(PathBuf, String, String, String)> {
        let now = js::now_ms();
        let mut all = Vec::new();
        for v in self.ctx.vehicles() {
            let Some(files) = self.ctx.files(&v.id) else { continue };
            let clips: Vec<_> = files.values().filter(|f| f.kind == crate::footage::Kind::Clip && f.size > 0 && crate::footage::is_day_shape(&f.day) && f.rel.to_lowercase().ends_with(".mp4")).collect();
            let mut days: Vec<&str> = clips.iter().map(|f| f.day.as_str()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
            days.reverse();
            days.truncate(self.days);
            for f in clips {
                // (either side of now: a car whose clock was ahead leaves file times in the future)
                if !days.contains(&f.day.as_str()) || (now - f.mtime_ms).abs() < SETTLE_MS {
                    continue;
                }
                all.push((v.root.join(&f.rel), format!("{}/{}", f.size, js::num(js::js_round(f.mtime_ms))), f.day.to_string(), f.rel.to_string()));
            }
        }
        all.sort_by(|a, b| if a.2 == b.2 { js::locale_cmp(&b.3, &a.3) } else { js::locale_cmp(&b.2, &a.2) });
        all.truncate(self.max);
        let done = self.done.lock().unwrap();
        all.into_iter().filter(|c| done.get(&c.0) != Some(&c.1)).collect()
    }

    /// How many previews are made ahead at once: one fewer than the scrubPreviews limit, so one
    /// is always free for a clip someone opens, and at least one.
    fn at_once(&self) -> usize {
        (self.frames.most)().max(1).saturating_sub(1).max(1)
    }

    fn pass(&self) -> usize {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let todo = self.todo();
        let (next, made) = (AtomicUsize::new(0), AtomicUsize::new(0));
        // each maker takes the newest clip not taken yet
        let one = || loop {
            if self.stopped.load(Ordering::SeqCst) {
                return;
            }
            let Some((real, key, _, _)) = todo.get(next.fetch_add(1, Ordering::SeqCst)) else { return };
            while !(self.idle)() && !self.stopped.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_secs(5));
            }
            let started = Instant::now();
            let grid = self.frames.get(real, false, false, false);
            // (one that could not be made is tried again after a later scan, a few times)
            let settled = {
                let mut failed = self.failed.lock().unwrap();
                let mut tries = failed.remove(real).filter(|f| f.0 == *key).map_or(0, |f| f.1);
                if grid.is_none() {
                    tries += 1;
                    if tries < TRIES {
                        failed.insert(real.clone(), (key.clone(), tries));
                    }
                }
                grid.is_some() || tries >= TRIES
            };
            if settled {
                let mut done = self.done.lock().unwrap();
                done.insert(real.clone(), key.clone());
                if done.len() > 50_000 {
                    if let Some(k) = done.keys().next().cloned() {
                        done.remove(&k);
                    }
                }
            }
            if grid.is_some() && started.elapsed() > Duration::from_millis(20) {
                made.fetch_add(1, Ordering::SeqCst);
                if self.pause_ms > 0 {
                    std::thread::sleep(Duration::from_millis(self.pause_ms));
                }
            }
        };
        let n = self.at_once().min(todo.len().max(1));
        if n <= 1 {
            one();
        } else {
            std::thread::scope(|s| {
                for _ in 0..n {
                    s.spawn(one);
                }
            });
        }
        made.into_inner()
    }

    /// Prepare what is new; again after this pass if more came meanwhile.
    pub fn kick(self: &Arc<Self>) {
        if self.days == 0 || self.stopped.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        {
            let mut r = self.run.lock().unwrap();
            if r.0 {
                r.1 = true;
                return;
            }
            if self.todo().is_empty() {
                return;
            }
            *r = (true, false);
        }
        let me = self.clone();
        std::thread::spawn(move || loop {
            me.run.lock().unwrap().1 = false;
            let n = me.pass();
            if n > 0 {
                eprintln!("Timeline previews: {n} clip(s) prepared ahead");
            }
            let mut r = me.run.lock().unwrap();
            if !(r.1 && !me.stopped.load(std::sync::atomic::Ordering::SeqCst)) {
                r.0 = false;
                return;
            }
        });
    }

    pub fn running(&self) -> bool {
        self.run.lock().unwrap().0
    }
}

#[cfg(test)]
mod tests {
    // test/scrubKeyframes.test.js, test/scrubFrames.test.js
    use super::*;
    use crate::viewer::testkit;

    fn k(index: u32, pts: f64, duration: f64) -> Key {
        Key { index, pts, duration, offset: 0, size: 1 }
    }

    #[test]
    fn which_keyframe_shows_each_second() {
        // a keyframe every second, at 0, 1, 2 (scale 1000, 0.25 s frames)
        let keys = [k(0, 0.0, 250.0), k(4, 1000.0, 250.0), k(8, 2000.0, 250.0)];
        assert_eq!(picks_for(&keys, 1000.0, None).iter().map(|x| x.index).collect::<Vec<_>>(), vec![0, 4, 8]);
        // every two seconds: each shown twice, the last one's time rounded up
        let keys = [k(0, 0.0, 1000.0), k(2, 2000.0, 1000.0), k(4, 4000.0, 1000.0)];
        assert_eq!(picks_for(&keys, 1000.0, None).iter().map(|x| x.index).collect::<Vec<_>>(), vec![0, 0, 2, 2, 4]);
        // a keyframe at 1.5 s belongs to second 2 (round half away from zero)
        let keys = [k(0, 0.0, 500.0), k(3, 1500.0, 500.0)];
        assert_eq!(picks_for(&keys, 1000.0, None).iter().map(|x| x.index).collect::<Vec<_>>(), vec![0, 0]);
        // after the edit list's end: left out
        let keys = [k(0, 0.0, 1000.0), k(1, 1000.0, 1000.0), k(2, 2000.0, 1000.0)];
        assert_eq!(picks_for(&keys, 1000.0, Some(1500.0)).len(), 2);
        assert!(picks_for(&[], 1000.0, None).is_empty());
        assert_eq!(round_near(-1.5), -2.0);
        assert_eq!(round_near(2.5), 3.0);
    }

    #[test]
    fn a_plan_from_the_sample_table() {
        let dir = testkit::tmp("scrub-plan");
        let p = dir.join("2026-10-01_10-00-00-front.mp4");
        testkit::clip(&p, 4, &vec![None; 16], 4);
        let plan = keyframe_plan(&p).unwrap();
        assert_eq!(plan.gap, 1.0);
        assert_eq!(plan.picks.iter().map(|x| x.index).collect::<Vec<_>>(), vec![0, 4, 8, 12]);
        let (ls, sets) = plan.config.as_ref().unwrap();
        assert_eq!((*ls, sets.len()), (4, 2));
        let mut out = Vec::new();
        write_picks(&p, &plan, &mut out).unwrap();
        assert!(out.starts_with(&[0, 0, 0, 1, 0x67]));
        assert_eq!(out.windows(5).filter(|w| *w == [0, 0, 0, 1, 0x65]).count(), 4);
        let sparse = dir.join("2026-10-01_10-01-00-front.mp4");
        testkit::clip(&sparse, 4, &vec![None; 16], 8);
        assert_eq!(keyframe_plan(&sparse).unwrap().gap, 2.0);
        std::fs::write(dir.join("bad.mp4"), b"not a clip").unwrap();
        assert!(keyframe_plan(&dir.join("bad.mp4")).is_none());
    }

    fn script(path: &Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn a_child_that_stops_reading_or_hangs_is_killed_at_the_limit() {
        let began = Instant::now();
        let child = Command::new("sleep").arg("30").stdin(Stdio::piped()).spawn().unwrap();
        let code = wait_fed(child, Duration::from_millis(300), |stdin| {
            let _ = stdin.write_all(&vec![0u8; 4 << 20]);
        });
        assert_eq!(code, -1);
        assert!(began.elapsed() < Duration::from_secs(5), "the writing is inside the deadline");
        let began = Instant::now();
        let child = Command::new("sh").args(["-c", "echo hi; exec sleep 30"]).stdout(Stdio::piped()).spawn().unwrap();
        assert_eq!(output_within(child, Duration::from_millis(300)), None);
        assert!(began.elapsed() < Duration::from_secs(5));
        let child = Command::new("sh").args(["-c", "echo hi"]).stdout(Stdio::piped()).spawn().unwrap();
        assert_eq!(output_within(child, Duration::from_secs(5)), Some(b"hi\n".to_vec()));
    }

    #[test]
    fn a_hung_keyframe_probe_does_not_hold_the_grid_and_a_grid_asked_for_now_is_kept_longest() {
        let dir = testkit::tmp("scrub-hung-probe");
        let ffmpeg = crate::thumbnails::fake::ffmpeg(&dir, &dir.join("runs.log"));
        let ffprobe = script(&dir.join("ffprobe"), "exec sleep 30\n");
        let mut frames = ScrubFrames::new(dir.join("scrub"), ffmpeg, Some(ffprobe), || 1);
        Arc::get_mut(&mut frames).unwrap().probe_limit = Duration::from_millis(300);
        let clip = dir.join("2026-10-01_10-00-00-front.mp4");
        std::fs::write(&clip, b"not parsed: the probe decides").unwrap();
        let old = SystemTime::now() - Duration::from_secs(30 * 86400);
        std::fs::File::options().write(true).open(&clip).unwrap().set_modified(old).unwrap();
        let began = Instant::now();
        let (f, c) = (frames.clone(), clip.clone());
        let ahead = std::thread::spawn(move || f.get(&c, false, false, false));
        std::thread::sleep(Duration::from_millis(50));
        let grid = frames.get(&clip, true, false, true).expect("a grid");
        assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
        assert_eq!(ahead.join().unwrap(), Some(grid.clone()));
        let at = std::fs::metadata(&grid).unwrap().modified().unwrap();
        assert!(at > SystemTime::now() - Duration::from_secs(600), "made ahead with the clip's time, then used now");
    }

    #[test]
    fn the_previews_folder_deleted_while_the_server_runs_is_made_again() {
        let dir = testkit::tmp("scrub-deleted");
        let ffmpeg = crate::thumbnails::fake::ffmpeg(&dir, &dir.join("runs.log"));
        let frames = ScrubFrames::new(dir.join("scrub"), ffmpeg, None, || 1);
        for i in 0..2 {
            let clip = dir.join(format!("2026-10-01_10-0{i}-00-front.mp4"));
            std::fs::write(&clip, b"not parsed").unwrap();
            assert!(frames.get(&clip, true, false, true).is_some(), "clip {i}");
            std::fs::remove_dir_all(dir.join("scrub")).unwrap();
        }
    }

    #[test]
    fn clips_prepared_ahead_whatever_side_of_now_their_time_is_and_tried_again_when_it_failed() {
        let car = testkit::Car::new("scrub-ahead");
        let clip = |min: u32, at: SystemTime| {
            let p = car.root.join(format!("RecentClips/2026-10-01_10-0{min}-00-front.mp4"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"not parsed").unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(at).unwrap();
            p
        };
        let future = clip(0, SystemTime::now() + Duration::from_secs(3 * 3600));
        clip(1, SystemTime::now());
        car.scan();
        let frames = ScrubFrames::new(car.data.join("scrub"), script(&car.data.join("ffmpeg"), "exit 1\n"), None, || 1);
        let mut ahead = ScrubPrepare::new(car.ctx.clone(), frames, 2, || true);
        Arc::get_mut(&mut ahead).unwrap().pause_ms = 0;
        let todo = || ahead.todo().into_iter().map(|c| c.0).collect::<Vec<_>>();
        for _ in 0..TRIES {
            assert_eq!(todo(), vec![future.clone()], "the one still being written waits");
            ahead.pass();
        }
        assert!(todo().is_empty(), "a damaged clip is not tried for ever");
    }

    #[test]
    fn a_wait_in_line_behind_other_grids_is_not_given_up() {
        let dir = testkit::tmp("scrub-wait-in-line");
        let ffmpeg = crate::thumbnails::fake::ffmpeg(&dir, &dir.join("runs.log"));
        let ffprobe = script(&dir.join("ffprobe"), "exec sleep 30\n");
        let mut frames = ScrubFrames::new(dir.join("scrub"), ffmpeg, Some(ffprobe), || 1);
        {
            let f = Arc::get_mut(&mut frames).unwrap();
            f.probe_limit = Duration::from_millis(1000);
            f.run_limit = Duration::from_millis(1000);
        }
        // each grid takes about 1.3 s, the limit is 3 s: the last of four waits longer in line
        let mut asks = Vec::new();
        for i in 0..4 {
            let clip = dir.join(format!("2026-10-01_10-0{i}-00-front.mp4"));
            std::fs::write(&clip, b"not parsed: the probe decides").unwrap();
            let f = frames.clone();
            asks.push(std::thread::spawn(move || f.get(&clip, false, false, false)));
            std::thread::sleep(Duration::from_millis(30));
        }
        let began = Instant::now();
        for (i, a) in asks.into_iter().enumerate() {
            assert!(a.join().unwrap().is_some(), "ask {i} after {:?}", began.elapsed());
        }
    }

    #[test]
    fn a_grid_nobody_waits_for_any_more_leaves_the_line() {
        let dir = testkit::tmp("scrub-gone");
        let log = dir.join("runs.log");
        let ffmpeg = script(&dir.join("ffmpeg"), &format!("for a; do last=$a; done\necho run >> '{}'\nsleep 2\necho x > \"$last\"\n", log.display()));
        let frames = ScrubFrames::new(dir.join("scrub"), ffmpeg, None, || 1);
        let clip = |i: u32| {
            let p = dir.join(format!("2026-10-01_10-0{i}-00-front.mp4"));
            std::fs::write(&p, b"not parsed").unwrap();
            p
        };
        let (first, passed, kept) = (clip(0), clip(1), clip(2));
        let ask = |c: &Path, gone: &Gone| {
            let (f, c, gone) = (frames.clone(), c.to_path_buf(), gone.clone());
            std::thread::spawn(move || asked_by(gone, || f.get(&c, true, false, true)))
        };
        let (stays, leaves) = (Gone::default(), Gone::default());
        let here = leaves.held();
        let a = ask(&first, &stays);
        std::thread::sleep(Duration::from_millis(300));
        let b = ask(&passed, &leaves);
        // (one clip asked for by two: the one who stays gets it)
        let (c, d) = (ask(&kept, &leaves), ask(&kept, &stays));
        drop(here);
        assert!(b.join().unwrap().is_none(), "the pointer went on");
        assert!(a.join().unwrap().is_some());
        assert!(d.join().unwrap().is_some());
        let _ = c.join().unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 2, "the clip passed was never read");
    }

    #[test]
    fn grids_asked_for_past_the_most_that_wait_or_too_long_in_line_are_busy_not_missing() {
        let dir = testkit::tmp("scrub-busy");
        let go = dir.join("go");
        // (an ffmpeg that hangs until the file `go` is there)
        let ffmpeg = script(&dir.join("ffmpeg"), &format!("for a; do last=$a; done\nwhile [ ! -e '{}' ]; do sleep 0.05; done\necho x > \"$last\"\n", go.display()));
        let mut frames = ScrubFrames::new(dir.join("scrub"), ffmpeg, None, || 1);
        {
            let f = Arc::get_mut(&mut frames).unwrap();
            f.line_wait = Duration::from_millis(900);
            f.waiting = Places::new(5, 4);
        }
        let clips: Vec<PathBuf> = (0..7)
            .map(|i| {
                let p = dir.join(format!("2026-10-01_10-0{i}-00-front.mp4"));
                std::fs::write(&p, b"not parsed").unwrap();
                p
            })
            .collect();
        let ask = |i: usize, who: &'static str| {
            let (f, c) = (frames.clone(), clips[i].clone());
            std::thread::spawn(move || f.grid(&c, Some(who), false, true))
        };
        // (the first takes the one place there is to make them)
        let first = ask(0, "a");
        std::thread::sleep(Duration::from_millis(200));
        let line: Vec<_> = (1..4).map(|i| ask(i, "a")).collect();
        std::thread::sleep(Duration::from_millis(200));
        let began = Instant::now();
        assert_eq!(frames.grid(&clips[4], Some("a"), false, true), Err(Busy), "this caller has its share");
        let other = ask(5, "b");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(frames.grid(&clips[6], Some("c"), false, true), Err(Busy), "all places taken");
        assert!(began.elapsed() < Duration::from_millis(400), "told at once: {:?}", began.elapsed());
        for a in line.into_iter().chain([other]) {
            assert_eq!(a.join().unwrap(), Err(Busy), "the line did not move");
        }
        assert!(frames.q.lock().unwrap().jobs.is_empty(), "nobody waits for them");
        std::fs::write(&go, b"").unwrap();
        assert!(first.join().unwrap().unwrap().is_some(), "the one being made is waited for");
        assert!(frames.grid(&clips[1], Some("a"), false, true).unwrap().is_some(), "made when it is asked for again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_grid_someone_waits_for_keeps_its_priority_and_one_made_ahead_gives_way() {
        let dir = testkit::tmp("scrub-nice");
        let log = dir.join("nice.log");
        // (each looks at its nice value a moment after its start, when it was lowered if it is to be:
        // field 19 of /proc/self/stat, of the shell itself)
        let nice = |log: &Path| format!("sleep 0.5\nread -r line < /proc/$$/stat\nset -- ${{line##*) }}\nshift 16\necho $1 >> '{}'\n", log.display());
        let ffmpeg = script(&dir.join("ffmpeg"), &format!("for a; do last=$a; done\n{}echo x > \"$last\"\n", nice(&log)));
        let probes = dir.join("probes.log");
        let ffprobe = script(&dir.join("ffprobe"), &nice(&probes));
        let frames = ScrubFrames::new(dir.join("scrub"), ffmpeg, Some(ffprobe), || 1);
        let clip = |i: u32| {
            let p = dir.join(format!("2026-10-01_10-0{i}-00-front.mp4"));
            std::fs::write(&p, b"not parsed: the probe decides").unwrap();
            p
        };
        let (ahead, asked, both) = (clip(0), clip(1), clip(2));
        // SAFETY: a plain system call about this thread
        let own = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        assert!(frames.get(&ahead, false, false, false).is_some());
        let get = |c: &Path, urgent: bool| {
            let (f, c) = (frames.clone(), c.to_path_buf());
            std::thread::spawn(move || f.get(&c, urgent, false, urgent).is_some())
        };
        let first = get(&asked, true);
        while frames.q.lock().unwrap().running == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        // (put in line ahead of time, then asked for before its turn)
        let waits = get(&both, false);
        while frames.q.lock().unwrap().jobs.is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(frames.get(&both, true, false, true).is_some());
        assert!(first.join().unwrap() && waits.join().unwrap());
        for log in [&log, &probes] {
            let seen: Vec<i32> = std::fs::read_to_string(log).unwrap().lines().map(|l| l.parse().unwrap()).collect();
            assert_eq!(seen, [own.max(crate::jobs::BACKGROUND_NICE), own, own], "{log:?}");
        }
    }

    #[test]
    fn a_clip_that_gives_no_grid_is_not_read_again_each_time_it_is_asked_for() {
        let dir = testkit::tmp("scrub-failed");
        let log = dir.join("runs.log");
        let frames = ScrubFrames::new(dir.join("scrub"), script(&dir.join("ffmpeg"), &format!("echo run >> '{}'\nexit 1\n", log.display())), None, || 1);
        let clip = dir.join("2026-10-01_10-00-00-front.mp4");
        std::fs::write(&clip, b"not parsed").unwrap();
        for _ in 0..4 {
            assert!(frames.get(&clip, true, false, true).is_none());
        }
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
    }

    /// An ffmpeg that writes its arguments, one a line, to `log` and a byte to its output.
    fn arg_logger(dir: &Path, log: &Path) -> String {
        script(&dir.join("ffmpeg"), &format!("cat > /dev/null\nfor a; do echo \"$a\" >> '{0}'; last=$a; done\necho -- >> '{0}'\necho x > \"$last\"\n", log.display()))
    }

    #[test]
    fn every_grid_is_encoded_and_filtered_on_one_thread() {
        let dir = testkit::tmp("scrub-args");
        let log = dir.join("args.log");
        let ffmpeg = arg_logger(&dir, &log);
        // keyframes every second for a clip the sample table cannot read (the decoder's own way)
        let ffprobe = script(&dir.join("ffprobe"), "printf '0.0,K__\\n0.5,___\\n1.0,K__\\n'\n");
        let frames = ScrubFrames::new(dir.join("scrub"), ffmpeg.clone(), Some(ffprobe), || 1);
        let keyed = dir.join("2026-10-01_10-00-00-front.mp4");
        testkit::clip(&keyed, 4, &vec![None; 16], 4);
        let other = dir.join("2026-10-01_10-01-00-front.mp4");
        std::fs::write(&other, b"not parsed: the probe decides").unwrap();
        let sparse = dir.join("2026-10-01_10-02-00-front.mp4");
        testkit::clip(&sparse, 4, &vec![None; 16], 8);
        for clip in [&keyed, &other, &sparse] {
            assert!(frames.get(clip, true, false, true).is_some());
        }
        let text = std::fs::read_to_string(&log).unwrap();
        let runs: Vec<Vec<&str>> = text.split("--\n").filter(|r| !r.is_empty()).map(|r| r.lines().collect()).collect();
        assert_eq!(runs.len(), 3);
        assert!(runs[0].contains(&"pipe:0"), "the keyframes piped in: {:?}", runs[0]);
        assert!(runs[1].windows(4).any(|w| w == ["-skip_frame", "nokey", "-thread_type", "slice"]), "{:?}", runs[1]);
        assert!(runs[2].contains(&"-skip_loop_filter"), "{:?}", runs[2]);
        assert!(!runs[0].contains(&"-thread_type") && !runs[2].contains(&"-thread_type"), "every frame decoded: frame threads as before");
        for run in &runs {
            let out = run.iter().position(|a| *a == "-vf").unwrap();
            let after = &run[out + 2..run.len() - 1];
            assert_eq!(after, &GRID_TAIL[..], "{run:?}");
            // (the decoder's own count stays before the input)
            let input = run.iter().position(|a| *a == "-i").unwrap();
            assert_eq!(run[..input].iter().filter(|a| **a == "-threads").count(), 1, "{run:?}");
        }
    }

    #[test]
    fn names_and_the_next_clip() {
        assert_eq!(is_clip_name("2026-10-01_10-00-00-FRONT.mp4").as_deref(), Some("front"));
        assert_eq!(is_clip_name("2026-10-01_10-00-00-left_repeater.mp4").as_deref(), Some("left_repeater"));
        assert!(is_clip_name("2026-10-01_10-00-00.mp4").is_none());
        assert!(is_clip_name("x2026-10-01_10-00-00-front.mp4").is_none());
        let dir = testkit::tmp("scrub-next");
        for n in ["2026-10-01_10-00-00-front.mp4", "2026-10-01_10-01-00-back.mp4", "2026-10-01_10-02-00-front.mp4", "2026-10-01_10-03-00-front.mp4"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let frames = ScrubFrames::new(dir.join("scrub"), "ffmpeg".into(), None, || 1);
        assert_eq!(frames.next_clip_of(&dir.join("2026-10-01_10-00-00-front.mp4")), Some(dir.join("2026-10-01_10-02-00-front.mp4")));
        assert_eq!(frames.next_clip_of(&dir.join("2026-10-01_10-03-00-front.mp4")), None);
        assert_eq!(frames.next_clip_of(&dir.join("2026-10-01_10-00-30-FRONT.mp4")), Some(dir.join("2026-10-01_10-02-00-front.mp4")), "any case");
        assert_eq!(frames.next_clip_of(&dir.join("2026-10-01_09-00-00-back.mp4")), Some(dir.join("2026-10-01_10-01-00-back.mp4")));
        assert!(frames.listings.lock().unwrap().is_empty(), "a folder changed in the last seconds is listed every time");
    }

    #[test]
    fn the_next_clip_of_a_scanned_clip_comes_from_the_scan() {
        let car = testkit::Car::new("scrub-next-scan");
        let recent = car.root.join("RecentClips");
        let event = car.root.join("SavedClips/2026-10-01_10-05-00");
        for d in [&recent, &event] {
            std::fs::create_dir_all(d).unwrap();
            for n in ["2026-10-01_10-00-00-front.mp4", "2026-10-01_10-00-00-back.mp4", "2026-10-01_10-01-00-back.mp4", "2026-10-01_10-01-00-FRONT.mp4", "2026-10-01_10-02-00-front.mp4"] {
                std::fs::write(d.join(n), b"x").unwrap();
            }
        }
        let by_folder = ScrubFrames::new(car.data.join("scrub"), "ffmpeg".into(), None, || 1);
        let by_scan = ScrubFrames::new(car.data.join("scrub"), "ffmpeg".into(), None, || 1);
        by_scan.know_scans(car.ctx.clone());
        let real = |p: &Path| std::fs::canonicalize(p).unwrap();
        // (not scanned yet: the folder is listed)
        let first = real(&recent).join("2026-10-01_10-00-00-front.mp4");
        assert!(by_scan.next_scanned(&first, first.parent().unwrap(), "-front.mp4").is_none());
        assert!(by_scan.next_clip_of(&first).is_some());
        car.scan();
        let mut nexts = 0;
        for d in [&recent, &event] {
            for e in std::fs::read_dir(real(d)).unwrap().flatten() {
                let next = by_scan.next_clip_of(&e.path());
                assert_eq!(next, by_folder.next_clip_of(&e.path()), "{:?}", e.path());
                nexts += next.is_some() as usize;
            }
        }
        assert_eq!(nexts, 6, "none after a camera's last clip in a folder");
        // the folder is not looked at: the scan's next clip is told though it is gone
        std::fs::remove_file(recent.join("2026-10-01_10-01-00-FRONT.mp4")).unwrap();
        assert_eq!(by_scan.next_clip_of(&first), Some(real(&recent).join("2026-10-01_10-01-00-FRONT.mp4")));
        car.scan();
        assert_eq!(by_scan.next_clip_of(&first), Some(real(&recent).join("2026-10-01_10-02-00-front.mp4")), "another scan, another order");
        // a clip the scan does not list
        let added = real(&recent).join("2026-10-01_10-00-30-front.mp4");
        std::fs::write(&added, b"x").unwrap();
        assert_eq!(by_scan.next_clip_of(&added), Some(real(&recent).join("2026-10-01_10-02-00-front.mp4")));
    }

    #[test]
    fn a_grid_is_carried_over_to_the_converted_clip() {
        let dir = testkit::tmp("scrub-carry");
        let log = dir.join("runs.log");
        let frames = ScrubFrames::new(dir.join("scrub"), script(&dir.join("ffmpeg"), &format!("echo run >> '{}'\nexit 1\n", log.display())), None, || 1);
        std::fs::create_dir_all(&frames.dir).unwrap();
        let clip = dir.join("2026-10-01_10-00-00-front.mp4");
        std::fs::write(&clip, b"the original").unwrap();
        let old = frames.cache_path_for(&clip).unwrap();
        let md = std::fs::metadata(&clip).unwrap();
        let (size, mtime) = (md.size(), crate::scanner::ms_of(md.mtime(), md.mtime_nsec()));
        assert!(!frames.carry_over(&clip, size, mtime), "still the original, and no grid");
        std::fs::write(&old, b"grid").unwrap();
        assert!(!frames.carry_over(&clip, size, mtime), "still the original");
        std::fs::write(&clip, b"converted").unwrap();
        assert!(frames.cached(&clip).is_none());
        assert!(!frames.carry_over(&clip, size + 1, mtime), "the grid is not of such a clip");
        assert!(frames.carry_over(&clip, size, mtime));
        let new = frames.cached(&clip).expect("the converted clip's grid");
        assert_eq!(std::fs::read(&new).unwrap(), b"grid");
        assert!(!old.exists());
        assert_eq!(frames.get(&clip, true, false, true), Some(new.clone()));
        assert!(!log.exists(), "nothing was made");
        // one the converted clip has already stays
        std::fs::write(&old, b"older").unwrap();
        assert!(!frames.carry_over(&clip, size, mtime));
        assert_eq!(std::fs::read(&new).unwrap(), b"grid");
    }

    #[test]
    fn a_folder_listed_lately_is_listed_again_once_it_changes() {
        let dir = testkit::tmp("scrub-listing");
        for n in ["2026-10-01_10-00-00-front.mp4", "2026-10-01_10-02-00-front.mp4", "notes.txt", "2026-10-01_10-01-00-front.MP4"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let frames = ScrubFrames::new(dir.join("scrub"), "ffmpeg".into(), None, || 1);
        let later = SystemTime::now() + Duration::from_secs(10);
        let names = frames.clip_names_at(&dir, later).unwrap();
        assert_eq!(*names, ["2026-10-01_10-00-00-front.mp4", "2026-10-01_10-01-00-front.MP4", "2026-10-01_10-02-00-front.mp4"]);
        // (kept only on a local disk)
        let local = crate::api::local_disk_at(&dir);
        assert_eq!(Arc::ptr_eq(&names, &frames.clip_names_at(&dir, later).unwrap()), local, "kept while the folder is the same");
        std::fs::write(dir.join("2026-10-01_10-00-30-front.mp4"), b"x").unwrap();
        assert_eq!(frames.next_clip_of(&dir.join("2026-10-01_10-00-00-front.mp4")), Some(dir.join("2026-10-01_10-00-30-front.mp4")), "a clip added since");
        std::fs::remove_file(dir.join("2026-10-01_10-00-30-front.mp4")).unwrap();
        assert_eq!(frames.next_clip_of(&dir.join("2026-10-01_10-00-00-front.mp4")), Some(dir.join("2026-10-01_10-01-00-front.MP4")), "and removed");
        for i in 0..LISTINGS_KEPT + 2 {
            let d = dir.join(format!("d{i}"));
            std::fs::create_dir_all(&d).unwrap();
            frames.clip_names_at(&d, later + Duration::from_secs(10)).unwrap();
        }
        assert_eq!(frames.listings.lock().unwrap().len(), if local { LISTINGS_KEPT } else { 0 }, "only a few folders kept");
    }

    #[test]
    fn a_grid_per_clip_cached_and_remade_when_it_changes() {
        if Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().map_or(true, |s| !s.success()) {
            eprintln!("needs ffmpeg");
            return;
        }
        let dir = testkit::tmp("scrub-grid");
        let clip = dir.join("RecentClips/2026-10-01_10-00-00-front.mp4");
        std::fs::create_dir_all(clip.parent().unwrap()).unwrap();
        let ok = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=12:duration=3", "-c:v", "libx264", "-g", "12", "-pix_fmt", "yuv420p", "-y"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("needs libx264");
            return;
        }
        let frames = ScrubFrames::new(dir.join("scrub"), "ffmpeg".into(), Some("ffprobe".into()), || 2);
        let grid = frames.get(&clip, true, false, true).expect("a grid");
        assert!(grid.starts_with(dir.join("scrub")));
        let jpeg = std::fs::read(&grid).unwrap();
        assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
        assert_eq!(frames.get(&clip, true, false, true), Some(grid.clone()), "cached");
        // the clip changes: another grid
        let old = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&clip).unwrap().set_modified(old).unwrap();
        let again = frames.get(&clip, true, false, true).unwrap();
        assert_ne!(again, grid);
        assert!(frames.get(Path::new("relative.mp4"), true, false, true).is_none());
        assert!(frames.get(&dir.join("nothing.mp4"), true, false, true).is_none());
    }
}
