//! The converter on core: `ConverterCtx` on core's state (the data and temp
//! folders, the tools, the footage guard every folder goes through, log
//! lines), the runtime started with its recovery, the bridge behind
//! `POST /api/converter/invoke/:name` and `/api/converter/events`, and what
//! index.js does with every job snapshot: Activity's line for the job
//! (mirrorConverterJob), the space saved and the stats' job mark (ops).

use super::Server;
use crate::converter::ctx::{ConverterCtx, ReplacedClip};
use crate::converter::ipc::Bridge;
use crate::converter::runtime::{Converter, RuntimeOptions};
use crate::converter::service::ClipCounts;
use crate::core::db::{JobUpdate, NewJob, NewNotification};
use crate::core::events::{has_room, Owner};
use crate::core::http::{error_json, send_json, ApiRaw, Res};
use crate::core::{Ctx as CoreCtx, HttpError, Reply};
use axum::body::Body;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// index.js CONVERTER_ACTIVE and encoderStats.js RUNNING
pub const ACTIVE: [&str; 10] = ["discovering", "waiting", "staging", "encoding", "writing-telemetry", "verifying", "copying", "replacing", "paused", "paused_network"];
pub const RUNNING: [&str; 8] = ["discovering", "waiting", "staging", "encoding", "writing-telemetry", "verifying", "copying", "replacing"];
/// index.js MAX_EVENT_CLIENTS
const MAX_STREAMS: usize = 200;

pub struct Conv {
    host: crate::converter::host::Host,
    pub runtime: Arc<Converter>,
    pub bridge: Arc<Bridge>,
    /// convertStats.js: the heartbeat's conversion speed per device
    pub convert_stats: crate::converter::stats::ConvertStats,
    /// whose live-update streams are open
    streams: Mutex<Vec<Owner>>,
    /// the Activity lines of the running jobs (mirrorConverterJob's mirroredLines)
    lines: Arc<RowLines>,
    /// the jobs the converter knows: id -> state
    pub jobs: Mutex<HashMap<String, String>>,
    /// index.js converterJobs: each job's latest snapshot, slim (slimJob: its counts without its clips)
    snaps: Mutex<HashMap<String, Value>>,
    /// index.js converterListed: the jobs from before the start were listed
    listed: std::sync::atomic::AtomicBool,
    /// the jobs whose folder is in no vehicle, said once each
    unmatched: Mutex<std::collections::HashSet<String>>,
    /// jobId -> the revision of the newest live snapshot taken in, each job under its own lock.
    /// A job's lock is held while its snapshot is mirrored, so an older snapshot delivered late
    /// (the delayed one, after the urgent one of the job's end) is dropped instead of reopening
    /// the finished row; the map itself is locked only to find a job's lock, so one job's
    /// Activity write never waits on another's.
    revs: Mutex<HashMap<String, JobRev>>,
}

/// a job's live-snapshot lock: the revision of its newest snapshot taken in
type JobRev = Arc<Mutex<Option<i64>>>;

/// The lock of job `id`'s live snapshots (made on its first)
fn job_rev(revs: &Mutex<HashMap<String, JobRev>>, id: &str) -> JobRev {
    revs.lock().unwrap_or_else(|p| p.into_inner()).entry(id.to_string()).or_default().clone()
}

/// How often the pages are told of converted clips: nothing they list changes with one (a scan
/// tells of that itself), only the space saved, and each time they load their lists again.
const CLIPS_TOLD_EVERY: Duration = Duration::from_secs(60);

/// Something told at most once in `every`: the first at once, those that come within it together
/// at its end, so the last one is always told.
struct Paced {
    every: Duration,
    /// when it was last told, and whether a later telling is on its way
    st: Mutex<(Option<Instant>, bool)>,
}

impl Paced {
    fn new(every: Duration) -> Arc<Paced> {
        Arc::new(Paced { every, st: Mutex::new((None, false)) })
    }

    fn tell(self: &Arc<Self>, say: impl FnOnce() + Send + 'static) {
        let wait = {
            let mut st = self.st.lock().unwrap_or_else(|p| p.into_inner());
            if st.1 {
                return;
            }
            let wait = st.0.map_or(Duration::ZERO, |at| self.every.saturating_sub(at.elapsed()));
            if wait.is_zero() {
                st.0 = Some(Instant::now());
            } else {
                st.1 = true;
            }
            wait
        };
        if wait.is_zero() {
            return say();
        }
        let me = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            *me.st.lock().unwrap_or_else(|p| p.into_inner()) = (Some(Instant::now()), false);
            say();
        });
    }
}

/// How often a running conversion's Activity line is written: it changes at every step of every
/// clip, and each write makes every open page ask for the jobs again.
const LINE_EVERY: Duration = Duration::from_secs(10);

/// The text and its counts are always written together, even for a delayed update.
#[derive(Clone, PartialEq)]
struct ActivityLine {
    detail: String,
    result: Value,
}

/// A running conversion's Activity line.
struct RowLine {
    /// as last written, and when
    last: ActivityLine,
    at: Instant,
    /// the pause it is in ("paused" or "paused_network"; "": none), and its failed clips
    rest: String,
    failed: u64,
    /// a newer line that waits for its turn
    newest: Option<ActivityLine>,
    /// a later write is on its way
    armed: bool,
}

/// The Activity lines of the running conversions, by job row.
struct RowLines {
    every: Duration,
    rows: Mutex<HashMap<i64, RowLine>>,
}

impl RowLines {
    fn new(every: Duration) -> Arc<RowLines> {
        Arc::new(RowLines { every, rows: Mutex::new(HashMap::new()) })
    }

    fn rows(&self) -> std::sync::MutexGuard<'_, HashMap<i64, RowLine>> {
        self.rows.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `line` was written to row `job`
    fn wrote(&self, job: i64, line: &ActivityLine, rest: &str, failed: u64) {
        let mut rows = self.rows();
        let armed = rows.get(&job).is_some_and(|l| l.armed);
        rows.insert(job, RowLine { last: line.clone(), at: Instant::now(), rest: rest.to_string(), failed, newest: None, armed });
    }

    /// the row ended, or its line was not kept: the next one is written at once
    fn forget(&self, job: i64) {
        self.rows().remove(&job);
    }

    /// Row `job` is to show `line`: at once when the job goes into or out of a pause or another
    /// clip failed, else at most once in `every`, the newest line last. The caller holds `turn`
    /// (the job's snapshot lock), which the later write takes too: a job that ended meanwhile has
    /// no line here any more, so its finished row is left alone. `write` answers whether it was kept.
    fn show(self: &Arc<Self>, job: i64, line: ActivityLine, rest: &str, failed: u64, turn: JobRev, write: impl Fn(&ActivityLine) -> bool + Send + 'static) {
        {
            let mut rows = self.rows();
            if let Some(l) = rows.get_mut(&job) {
                if l.last == line {
                    l.newest = None;
                    return;
                }
                let since = l.at.elapsed();
                if l.rest == rest && failed <= l.failed && since < self.every {
                    l.newest = Some(line);
                    if !std::mem::replace(&mut l.armed, true) {
                        let (me, wait) = (self.clone(), self.every - since);
                        std::thread::spawn(move || {
                            std::thread::sleep(wait);
                            me.write_newest(job, &turn, &write);
                        });
                    }
                    return;
                }
            }
        }
        self.wrote(job, &line, rest, failed);
        if !write(&line) {
            self.forget(job);
        }
    }

    fn write_newest(&self, job: i64, turn: &JobRev, write: &dyn Fn(&ActivityLine) -> bool) {
        let _turn = turn.lock().unwrap_or_else(|p| p.into_inner());
        let line = {
            let mut rows = self.rows();
            let Some(l) = rows.get_mut(&job) else { return };
            l.armed = false;
            let Some(line) = l.newest.take() else { return };
            l.last = line.clone();
            l.at = Instant::now();
            line
        };
        if !write(&line) {
            self.forget(job);
        }
    }
}

/// The clips of a job in hand (`processing`), as absolute paths. Only theirs are read: a big
/// job's clips are on disk, and this is asked for every recording deleted.
fn in_hand(snap: &crate::converter::service::Snap) -> Vec<String> {
    let root = snap.head().get("config").and_then(|c| c["sourceRoot"].as_str()).unwrap_or("");
    let clips = (0..snap.len()).map(|n| snap.clip(n)).filter(|c| c.state_str() == "processing");
    clips.filter_map(|c| c.str("relativePath")).map(|rel| std::path::Path::new(root).join(rel).to_string_lossy().into_owned()).collect()
}

pub struct CoreConverter {
    srv: Weak<Server>,
    state: Arc<crate::core::AppState>,
    /// the pages told of converted clips
    clips_told: Arc<Paced>,
}

impl Conv {
    /// converterHost stop(): the lifecycle's beforeQuit
    pub fn stop(&self) {
        if let Some(p) = self.bridge.previews() { p.shutdown(); }
        self.host.stop();
    }
    /// a conversion runs now (encoderStats.js RUNNING)
    pub fn running(&self) -> bool {
        self.jobs.lock().unwrap().values().any(|st| RUNNING.contains(&st.as_str()))
    }
    /// index.js keepExternal for Clear jobs: the conversions still under way (CONVERTER_ACTIVE)
    pub fn active_external(&self) -> Vec<String> {
        self.jobs.lock().unwrap().iter().filter(|(_, st)| ACTIVE.contains(&st.as_str())).map(|(id, _)| format!("converter:{id}")).collect()
    }
    /// the conversions under way by their Activity external id, with the job's state
    pub fn external_states(&self) -> HashMap<String, String> {
        self.jobs.lock().unwrap().iter().filter(|(_, st)| ACTIVE.contains(&st.as_str())).map(|(id, st)| (format!("converter:{id}"), st.clone())).collect()
    }
    /// index.js busyPaths: the clips of active jobs in hand (`processing`), as absolute paths
    pub fn busy_paths(&self) -> Vec<String> { self.checked_busy_paths().unwrap_or_default() }

    pub fn checked_busy_paths(&self) -> Result<Vec<String>,String> {
        let ids: Vec<String> = self.jobs.lock().unwrap().iter().filter(|(_, st)| ACTIVE.contains(&st.as_str())).map(|(id, _)| id.clone()).collect();
        let mut out = Vec::new();
        for id in ids {
            let job = self.runtime.service.get_snap(&id).map_err(|_| "Encoder ownership could not be read.".to_string())?;
            out.extend(in_hand(&job));
        }
        Ok(out)
    }
}

impl ConverterCtx for CoreConverter {
    fn data_path(&self) -> PathBuf {
        // (index.js dataDir: the job store, the converted index, automatic conversion)
        self.state.config.data.join("converter")
    }
    fn temp_path(&self) -> PathBuf {
        // index.js: path.join(DATA, 'converter-temp'), the container's own
        self.state.config.data.join("converter-temp")
    }
    fn ffmpeg_path(&self) -> String {
        self.state.config.ffmpeg.clone()
    }
    fn ffprobe_path(&self) -> String {
        self.state.config.ffprobe.clone()
    }
    fn resolve_path(&self, path: &str, must_exist: bool) -> Option<String> {
        // index.js allowed: createRealGuard(allowedRoots: the vehicles' folders (an SMB one only
        // inside FOOTAGE_ROOT) and the output folders, deny DATA, APP_ROOT, RUN_DIR and the system's)
        let s = self.srv.upgrade()?;
        let cfg = &self.state.config;
        let mut roots: Vec<PathBuf> = s
            .app()
            .vehicles
            .roots()
            .into_iter()
            .filter(|(root, within)| {
                let Ok(real) = std::fs::canonicalize(root) else { return false };
                within.iter().filter_map(|w| std::fs::canonicalize(w).ok()).any(|h| real.starts_with(&h))
            })
            .map(|(root, _)| root)
            .collect();
        roots.push(cfg.converted_dir());
        roots.extend(cfg.extra_roots.iter().map(PathBuf::from));
        let mut deny = vec![cfg.data.clone(), cfg.app_root.clone(), cfg.run_dir.clone()];
        deny.extend(["/proc", "/sys", "/dev", "/etc", "/root", "/run", "/boot"].map(PathBuf::from));
        let guard = crate::viewer::studio::Guard { roots, deny };
        guard.resolve_with(path, must_exist).map(|p| p.to_string_lossy().into_owned())
    }
    fn source_read_only(&self, source_root: &str) -> bool {
        self.srv.upgrade().is_some_and(|s| source_read_only(&s, source_root))
    }
    fn clip_converted(&self, output_path: &str) {
        // our in-place output is never hashed as an arrival (arrivalChecksums.converted); the
        // viewer's previews and filmstrips of that clip are made again when asked
        if let Some(a) = self.srv.upgrade().and_then(|s| s.arrival().cloned()) {
            a.clip_converted(output_path);
        }
        let state = Arc::downgrade(&self.state);
        self.clips_told.tell(move || {
            if let Some(state) = state.upgrade() {
                state.announce("inventory");
            }
        });
    }
    fn clip_replaced(&self, clip: &ReplacedClip) {
        let (viewer, srv, clip) = (crate::viewer::get().cloned(), self.srv.clone(), clip.clone());
        // (it reads the share a little: never on the job's thread. Without a thread the clip is
        // read again, as a new one)
        let _ = std::thread::Builder::new().name("clip-replaced".into()).spawn(move || {
            // (the picture first: a page may ask for it any moment)
            if let Some(srv) = srv.upgrade() {
                keep_picture(&srv.app().thumbnails, &clip);
                if let Some(can) = srv.can() {
                    can.sync.clip_replaced(std::path::Path::new(&clip.path), clip.old_size, clip.old_mtime_ms, clip.output, clip.same_frame_times);
                }
            }
            let Some(viewer) = viewer else { return };
            viewer.clip_replaced(&crate::viewer::ReplacedClip {
                path: std::path::Path::new(&clip.path),
                old_size: clip.old_size,
                old_mtime_ms: clip.old_mtime_ms,
                output: clip.output,
                same_seconds: clip.same_seconds,
            });
        });
    }
    fn log_error(&self, line: &str) {
        self.state.logger.scope("converter").error(line);
    }
    fn log_info(&self, line: &str) {
        self.state.logger.scope("converter").info(line);
    }
}

/// The card picture of a clip converted in place stays its picture (its first frames are the same
/// ones), when the clip is the file the converter saved.
fn keep_picture(thumbnails: &crate::thumbnails::Thumbnails, clip: &ReplacedClip) {
    let Ok(real) = std::fs::canonicalize(&clip.path) else { return };
    if clip.same_seconds && clip.output.at(std::path::Path::new(&clip.path)).is_some() {
        thumbnails.carry_over(&real, clip.old_size, clip.old_mtime_ms);
    }
}

/// Which clips of a vehicle the footage list read as H.264, each only as long as the file has the
/// size and time it had then: an in-place conversion does not read their headers again. None when
/// the list cannot be read.
fn known_originals(catalog: &crate::catalog::Catalog, vehicle: &str, root: &std::path::Path) -> Option<crate::converter::service::KnownOriginal> {
    use std::hash::BuildHasher;
    // (the real path, as the converter finds its clips; kept as a number each, not as text: a car
    // has up to 100,000 clips and more. Two paths with one number would need the same size and
    // time as well)
    let root = std::fs::canonicalize(root).ok()?;
    let hasher = std::collections::hash_map::RandomState::new();
    let mut known: HashMap<u64, (u64, f64)> = HashMap::new();
    catalog
        .each_codec(vehicle, |rel, size, mtime_ms, codec| {
            if codec == Some("h264") {
                known.insert(hasher.hash_one(&*root.join(rel).to_string_lossy()), (size, mtime_ms));
            }
        })
        .ok()?;
    Some(Arc::new(move |clip: &Value| {
        let (Some(path), Some(size), Some(mtime_ms)) = (clip["sourcePath"].as_str(), clip["sourceBytes"].as_u64(), clip["mtimeMs"].as_f64()) else { return false };
        known.get(&hasher.hash_one(path)) == Some(&(size, mtime_ms))
    }))
}

/// The Recycle Bin, for an original a replace left beside its converted copy
/// (converter/leftovers.rs case c, footage/bin.rs adopt_original).
struct OriginalsBin {
    srv: std::sync::Weak<Server>,
}

impl crate::converter::leftovers::OriginalsBin for OriginalsBin {
    fn adopt_original(&self, backup: &std::path::Path, original: &std::path::Path, dev: u64, ino: u64, verified_pair: &dyn Fn() -> bool) -> Result<String, String> {
        let s = self.srv.upgrade().ok_or("the server is stopping")?;
        crate::footage::bin::adopt_original(s.app(), backup, original, dev, ino, verified_pair)
    }
    fn holds(&self, original: &std::path::Path) -> Result<bool, String> {
        let s = self.srv.upgrade().ok_or("the server is stopping")?;
        crate::footage::bin::holds_original(s.app(), original)
    }
}

fn counts(s: &Value) -> (u64, u64, u64) {
    if let (Some(c), true) = (s.get("itemCounts").filter(|c| c.is_object()), s["items"].as_array().is_none_or(|a| a.is_empty())) {
        let n = |k: &str| c[k].as_u64().unwrap_or(0);
        return (n("converted"), n("skipped"), n("failed"));
    }
    clip_counts(s["items"].as_array().into_iter().flatten())
}

/// (converted, skipped, failed) of a job's clips
fn clip_counts<'a>(items: impl Iterator<Item = &'a Value>) -> (u64, u64, u64) {
    let (mut ok, mut skipped, mut failed) = (0, 0, 0);
    for it in items {
        if it["kind"] != "video" {
            continue;
        }
        match it["state"].as_str() {
            Some("completed") if it["eligibleVideo"] != json!(false) => ok += 1,
            Some("skipped") => skipped += 1,
            Some("failed") => failed += 1,
            _ => {}
        }
    }
    (ok, skipped, failed)
}

/// encoderStats.js jobProgress
pub fn job_progress(s: &Value) -> (f64, f64) {
    let saved = s["counters"]["savedBytes"].as_f64().unwrap_or(0.0);
    if let (Some(p), true) = (s["progressClips"].as_u64(), s["items"].as_array().is_none_or(|a| a.is_empty())) {
        return (p as f64, saved);
    }
    (counts(s).0 as f64, saved)
}

/// What a job freed on its vehicle's share so far, as (clips, bytes): a copy to another folder
/// (outputMode "separate") leaves the originals there, so it frees nothing.
fn freed(s: &Value) -> (f64, f64) {
    if s["config"]["outputMode"] == "separate" {
        return (0.0, 0.0);
    }
    job_progress(s)
}

/// The vehicle a job's sourceRoot is in (the converter keeps the real path, so a vehicle whose
/// folder is a symlink is found by its real folder too). It runs in each job snapshot, under the
/// job's own lock: it never waits long on a share, and asks no share that is not healthy
/// (vehicle_in_quick). Err: the vehicles could not be read, or a share that may hold it has not
/// answered yet (the job's savings are kept and its vehicle looked up again).
pub fn try_vehicle_of(srv: &Server, src: &str) -> Result<Option<crate::footage::vehicles::Vehicle>, String> {
    if src.is_empty() {
        return Ok(None);
    }
    let vehicles = &srv.app().vehicles;
    let list = vehicles.try_list().map_err(|e| e.to_string())?;
    crate::footage::vehicles::vehicle_in_quick(list, std::path::Path::new(src), |v| vehicles.share(&v.id).is_none_or(|s| s.is_healthy()))
}

fn vehicle_of(srv: &Server, src: &str) -> Option<crate::footage::vehicles::Vehicle> {
    try_vehicle_of(srv, src).ok().flatten()
}

/// Whether the originals in a vehicle's folder cannot be replaced: its share answers, its write
/// check was refused (a full disk is not that), and so are its clip folders now.
fn source_read_only(srv: &Server, src: &str) -> bool {
    let Some(share) = vehicle_of(srv, src).and_then(|v| srv.app().vehicles.share(&v.id)) else { return false };
    let st = share.state();
    st.healthy && st.writable == Some(false) && !st.full && clip_folders_refuse(std::path::Path::new(src))
}

/// Every clip folder of a source folder (or the folder itself, without any) refuses a write.
/// Only they count: a share's top folder is often read-only while the clips below it are not.
fn clip_folders_refuse(src: &std::path::Path) -> bool {
    let base = crate::footage::vehicles::find_clip_root(src).unwrap_or_else(|| src.to_path_buf());
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&base)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && crate::converter::scanner::canonical_group(&e.file_name().to_string_lossy()).is_some())
        .map(|e| e.path())
        .collect();
    if dirs.is_empty() {
        dirs.push(src.to_path_buf());
    }
    dirs.iter().all(|d| crate::converter::staging::refuses_a_write_test(d))
}

/// The clip folder each vehicle had when last looked at: { <id>: { key, folder } }
const FOLDERS_KEY: &str = "converterFolders";

/// Hand on the folder of each vehicle that moved since it was last looked at, so its encoding
/// settings (kept by folder) go with it. A vehicle whose new folder cannot be read yet, or has
/// no clips yet, is looked at again later.
fn follow_moved_folders(srv: &Server, go: &dyn Fn(&str, &str) -> bool) {
    let vehicles = &srv.app().vehicles;
    let (Ok(list), Ok(had)) = (vehicles.try_list(), srv.state.db.get(FOLDERS_KEY)) else { return };
    let had = had.filter(Value::is_object).unwrap_or_else(|| json!({}));
    let now: Vec<FolderNow> = list
        .iter()
        .map(|v| {
            let key = v.source_key();
            let folder = if had[&v.id]["key"] == key.as_str() || !vehicles.share(&v.id).is_some_and(|s| s.is_healthy()) {
                None
            } else {
                crate::footage::vehicles::find_clip_root(&v.root).and_then(|p| std::fs::canonicalize(p).ok()).map(|p| p.to_string_lossy().into_owned())
            };
            FolderNow { id: v.id.clone(), key, root: v.root.clone(), folder }
        })
        .collect();
    let next = moved_folders(&had, &now, go);
    if next != had {
        // (not kept: looked at again, and a move made already finds nothing left to move)
        let _ = srv.state.db.set(FOLDERS_KEY, &next);
    }
}

struct FolderNow {
    id: String,
    key: String,
    root: PathBuf,
    /// its clip folder; None: the same source as before, or not known yet
    folder: Option<String>,
}

/// The folders to remember, each moved one handed on to `go` (false: kept as it was, for later).
fn moved_folders(had: &Value, now: &[FolderNow], go: &dyn Fn(&str, &str) -> bool) -> Value {
    let mut next = Map::new();
    for v in now {
        let was = &had[&v.id];
        let Some(folder) = &v.folder else {
            if was.is_object() {
                next.insert(v.id.clone(), was.clone());
            }
            continue;
        };
        // (a folder another vehicle uses now keeps its settings for that one)
        let old = was["folder"].as_str().filter(|o| o != folder && !now.iter().any(|x| x.id != v.id && std::path::Path::new(o).starts_with(&x.root)));
        let done = old.is_none_or(|o| go(o, folder));
        next.insert(v.id.clone(), if done { json!({ "key": v.key, "folder": folder }) } else { was.clone() });
    }
    Value::Object(next)
}

/// index.js slimJob: a job as kept, its counts without its clip list
fn slim(s: &Value) -> Value {
    let Some(m) = s.as_object() else { return s.clone() };
    let items = s["items"].as_array().filter(|a| !a.is_empty());
    // (the fields but the clip list, in their order)
    let mut out: Map<String, Value> = m.iter().map(|(k, v)| (k.clone(), if k == "items" && items.is_some() { json!([]) } else { v.clone() })).collect();
    if let Some(items) = items {
        let (kept, waiting, in_use) = crate::converter::service::kept_and_waiting(items);
        slim_counts(&mut out, ClipCounts { videos: clip_counts(items.iter()), kept, waiting, in_use });
    }
    Value::Object(out)
}

/// slim(snap.to_value()), the clips not copied
pub fn slim_snap(snap: &crate::converter::service::Snap) -> Value {
    let mut out = snap.head().clone();
    out.insert("items".into(), json!([]));
    if !snap.is_empty() {
        // (each clip's tally was found when the clip was made: no field of every clip read again)
        slim_counts(&mut out, snap.clip_counts());
    }
    Value::Object(out)
}

/// the counts slim keeps of a job's clips (counts and job_progress of the full job)
fn slim_counts(out: &mut Map<String, Value>, counts: ClipCounts) {
    let ClipCounts { videos: (converted, skipped, failed), kept, waiting, in_use } = counts;
    out.insert("itemCounts".into(), json!({ "converted": converted, "skipped": skipped, "failed": failed }));
    out.insert("progressClips".into(), json!(converted as f64));
    if !kept.is_empty() { out.insert("itemKeptCounts".into(), json!(kept)); }
    if in_use > 0 { out.insert("itemInUseCount".into(), json!(in_use)); }
    if waiting > 0 { out.insert("itemFolderWaitCount".into(), json!(waiting)); }
}

/// What index.js does with each job snapshot: the savings and the stats' job mark (ops), and,
/// for a live snapshot (not a job listed at the start), its Activity line (mirrorConverterJob).
/// A live snapshot is handed slimmed: what each of these reads of it is the same (slim keeps
/// the counts of the clips).
/// `clips`: the job's clips as kept (a live snapshot's).
fn on_snapshot(srv: &Server, conv: &Conv, s: &Value, live: bool, clips: Option<&crate::converter::service::Snap>) {
    let Some(id) = s["id"].as_str() else { return };
    let src = s["config"]["sourceRoot"].as_str().unwrap_or("");
    // (looked up before the job's lock is taken: it may wait on a share for a moment)
    let found = try_vehicle_of(srv, src);
    // (a job's live snapshots one at a time, the newest wins: the service can deliver an older
    // one after a newer one; each job by itself)
    let rev = job_rev(&conv.revs, id);
    let mut last = rev.lock().unwrap_or_else(|p| p.into_inner());
    // A summary listed at startup can arrive after a live snapshot of the same revision.
    // Keep the live reasons and never reopen an older accounting mark.
    if !take_newer(&mut last, s, live) {
        return;
    }
    let st = s["state"].as_str().unwrap_or("");
    conv.jobs.lock().unwrap().insert(id.to_string(), st.to_string());
    if live && !src.is_empty() && matches!(found, Ok(None)) && conv.unmatched.lock().unwrap().insert(id.to_string()) {
        srv.state.logger.scope("converter").warn(format!("Conversion {id}: its folder {src} is in no vehicle, so its space saved is not counted"));
    }
    let vehicle_unread = found.is_err();
    let v = found.ok().flatten();
    if let Some(ops) = srv.ops() {
        let (clips, saved) = freed(s);
        let running = RUNNING.contains(&st);
        ops.job_snapshot(&crate::ops::JobSnapshot {
            id: id.to_string(),
            running,
            vehicle_id: v.as_ref().map(|v| v.id.clone()),
            saved_bytes: saved,
            clips,
            source_root: src.to_string(),
            vehicle_unread,
            // a job that does not run now saved what it did by its last change (a job listed at the start)
            at_ms: if running { None } else { s["updatedAt"].as_i64().filter(|t| *t > 0) },
        });
    }
    if live {
        mirror(srv, conv, s, id, st, src, v.as_ref(), clips);
        conv.snaps.lock().unwrap().insert(id.to_string(), slim(s));
    } else {
        conv.snaps.lock().unwrap().entry(id.to_string()).or_insert_with(|| slim(s));
    }
    conv.snaps.lock().unwrap().insert(id.to_string(), slim(s));
}

/// Whether live snapshot `s` of a job is not older than its newest taken in, `last` (kept as the newest)
fn take_newer(last: &mut Option<i64>, s: &Value, live: bool) -> bool {
    let Some(r) = s["revision"].as_i64() else { return live || last.is_none() };
    if last.is_some_and(|last| last > r || (!live && last == r)) {
        return false;
    }
    *last = Some(r);
    true
}

/// index.js settleConversionRows: once the converter has listed its jobs, a conversion's
/// Activity row still "running" for a job it no longer runs gets the job's real end, or
/// "interrupted" when the converter no longer has the job; rows of jobs under way stay.
pub fn settle(srv: &Server, conv: &Conv) -> usize {
    if !conv.listed.load(std::sync::atomic::Ordering::SeqCst) {
        return 0;
    }
    let state = &srv.state;
    let mut n = 0;
    let rows = match state.db.jobs(500, None) {
        Ok(r) => r,
        Err(e) => {
            // (settled on a later call)
            state.logger.scope("converter").warn(format!("Conversion rows were not settled: {e}"));
            return 0;
        }
    };
    for row in rows {
        let Some(ext) = row.external_id.as_deref().filter(|e| e.starts_with("converter:")) else { continue };
        if row.kind != "conversion" || row.status != "running" {
            continue;
        }
        let id = &ext["converter:".len()..];
        let source = |s: &Value| s["config"]["sourceRoot"].as_str().unwrap_or("").to_string();
        // (the vehicle looked up before the job's lock is taken: it may wait on a share for a moment)
        let looked = conv.snaps.lock().unwrap().get(id).filter(|s| !ACTIVE.contains(&s["state"].as_str().unwrap_or(""))).map(source);
        let v = looked.as_deref().and_then(|src| vehicle_of(srv, src));
        // (not between a live snapshot of this job's checks and its mirror)
        let rev = job_rev(&conv.revs, id);
        let _live = rev.lock().unwrap_or_else(|p| p.into_inner());
        let snap = conv.snaps.lock().unwrap().get(id).cloned();
        match snap {
            Some(s) if ACTIVE.contains(&s["state"].as_str().unwrap_or("")) => continue,
            Some(s) => {
                // Only a still-running Activity row needs its final detail after a restart.
                // The cached summary has no clip reasons. Use the manifest if it is available.
                let s = conv.runtime.service.get_snap(id).map(|snap| slim_snap(&snap)).unwrap_or(s);
                let st = s["state"].as_str().unwrap_or("").to_string();
                if ACTIVE.contains(&st.as_str()) { continue; }
                let src = source(&s);
                if looked.as_deref() != Some(src.as_str()) {
                    // (its snapshot came since the vehicle was looked up: settled on a later call)
                    continue;
                }
                mirror(srv, conv, &s, id, &st, &src, v.as_ref(), None);
            }
            None => {
                let detail = format!("{}the converter no longer has this job", row.detail.as_deref().filter(|d| !d.is_empty()).map(|d| format!("{d} · ")).unwrap_or_default());
                if let Err(e) = state.jobs.finish(row.id, Some("interrupted"), Some(detail), None) {
                    state.logger.scope("converter").warn(format!("The Activity row of conversion {id} was not settled: {e}"));
                    continue;
                }
            }
        }
        n += 1;
    }
    if n > 0 {
        state.log.info(format!("Jobs: {n} conversion row(s) the converter no longer runs were settled"));
    }
    n
}

/// Keep reason counts alongside the original Activity detail so each UI can format it.
fn activity_result(s: &Value, previous: &Value, energy: Option<Value>) -> Value {
    let mut result = previous.as_object().cloned().unwrap_or_default();
    result.remove("itemKeptCounts");
    result.remove("itemFolderWaitCount");
    result.remove("itemInUseCount");
    if let Some(items) = s["items"].as_array().filter(|a| !a.is_empty()) {
        let (kept, waiting, in_use) = crate::converter::service::kept_and_waiting(items);
        if in_use > 0 { result.insert("itemInUseCount".into(), json!(in_use)); }
        if !kept.is_empty() { result.insert("itemKeptCounts".into(), json!(kept)); }
        if waiting > 0 { result.insert("itemFolderWaitCount".into(), json!(waiting)); }
    } else {
        for k in ["itemKeptCounts", "itemFolderWaitCount", "itemInUseCount"] {
            if let Some(v) = s.get(k) { result.insert(k.into(), v.clone()); }
        }
    }
    if let Some(e) = energy { result.insert("energy".into(), e); }
    if result.is_empty() { Value::Null } else { Value::Object(result) }
}

#[cfg(test)]
#[test]
fn run_summary_activity_keeps_folder_waits_and_originals_distinct() {
    let snapshot = json!({"items":[
        {"kind":"asset","state":"skipped","resultCode":"asset-retained"},
        {"kind":"video","state":"skipped","resultCode":"already-converted"},
        {"kind":"video","state":"skipped","resultCode":"auto-deferred"},
        {"kind":"video","state":"completed","resultCode":"converted"},
        {"kind":"video","state":"completed","resultCode":"no-savings","eligibleVideo":false},
        {"kind":"video","state":"skipped","resultCode":"too-short"},
        {"kind":"video","state":"skipped","resultCode":"folder-not-writable"},
        {"kind":"video","state":"failed","resultCode":"encode-failed"}
    ],"counters":{"savedBytes":123}});
    assert_eq!(counts(&snapshot), (1, 4, 1));
    let energy = json!({"wh": 14});
    let result = activity_result(&snapshot, &Value::Null, Some(energy.clone()));
    assert_eq!(result, json!({"itemKeptCounts":{"too-short":1,"no-savings":1}, "itemFolderWaitCount":1, "energy":energy}));
    let mut resumed = snapshot;
    resumed["items"][6]["resultCode"] = json!("already-converted");
    assert_eq!(counts(&resumed), (1, 4, 1));
    assert_eq!(activity_result(&resumed, &result, None), json!({"itemKeptCounts":{"too-short":1,"no-savings":1}, "energy":energy}));
    let older = json!({"items":[], "itemCounts":{"converted":1,"skipped":8,"failed":0}});
    assert_eq!(activity_result(&older, &Value::Null, None), Value::Null);
    assert_eq!(activity_result(&older, &result, None), json!({"energy":energy}));
}

/// The clips an automatic conversion could not convert yet, per vehicle: { vehicle id: [clip] }.
const FAILED_CLIPS: &str = "conversion-failed-clips";

/// A vehicle's one warning of the clips its automatic conversion could not convert.
fn auto_failed_key(vehicle: &str) -> String {
    format!("conversion-failed:auto:{vehicle}")
}

/// Each clip a job ended with, and whether it failed (None: neither converted, skipped nor failed).
fn ended_clip(rel: Option<String>, tally: crate::converter::jobstore::Tally) -> Option<(String, bool)> {
    use crate::converter::jobstore::Tally;
    match tally {
        Tally::Failed => Some((rel?, true)),
        Tally::Converted | Tally::Skipped => Some((rel?, false)),
        Tally::Other => None,
    }
}

/// The clips still not converted after a job: those of the jobs before (`had`) it did not convert
/// or skip, and its own failed ones.
fn still_failed(had: Vec<String>, ended: Vec<(String, bool)>) -> Vec<String> {
    let seen: std::collections::HashSet<&str> = ended.iter().map(|(rel, _)| rel.as_str()).collect();
    let mut left: Vec<String> = had.into_iter().filter(|rel| !seen.contains(rel.as_str())).collect();
    left.extend(ended.iter().filter(|(_, failed)| *failed).map(|(rel, _)| rel.clone()));
    left.truncate(2000);
    left
}

/// Keeps which clips of a vehicle its automatic jobs left unconverted, with those of one that
/// ended. Answers how many are left, and whether the open warning is over: a warning whose clips
/// are not known stays.
fn keep_failures(db: &crate::core::db::Db, vehicle: &str, ended: Vec<(String, bool)>) -> Result<(usize, bool), String> {
    // (two jobs of one vehicle may end at once: an automatic one and a Retry failed)
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let open = crate::ops::store::open_level(&db.conn(), &auto_failed_key(vehicle)).map_err(|e| e.to_string())?.is_some();
    let mut all = db.get(FAILED_CLIPS).map_err(|e| e.to_string())?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    // (one the owner dismissed is done with: the next warning is about the clips from then on)
    let had: Vec<String> = all.get(vehicle).filter(|_| open).and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect();
    let known = !had.is_empty();
    let left = still_failed(had, ended);
    let next = (!left.is_empty()).then(|| json!(left));
    if all.get(vehicle) != next.as_ref() {
        match next {
            Some(l) => all.insert(vehicle.to_string(), l),
            None => all.shift_remove(vehicle),
        };
        db.set(FAILED_CLIPS, &Value::Object(all)).map_err(|e| e.to_string())?;
    }
    Ok((left.len(), known && left.is_empty()))
}

fn failed_note(vehicle: Option<String>, clips: u64, key: String) -> NewNotification {
    NewNotification {
        kind: "conversion".into(),
        level: Some("warning".into()),
        vehicle_id: vehicle,
        title: format!("{clips} clip(s) could not be converted"),
        message: Some("The originals were kept. Open the Encoder tab for details and Retry failed.".into()),
        dedupe_key: Some(key),
    }
}

/// The pauses told already: { <job id>: since when it was paused }.
const PAUSED_TOLD: &str = "conversion-paused-told";

fn paused_key(job: &str) -> String {
    format!("conversion-paused:{job}")
}

/// Why an automatic conversion stands still, and what to do (Auto::pause_reason's reasons).
fn paused_words(why: &str, code: Option<&str>) -> String {
    match why {
        "devices" => "None of the devices chosen for it is available. Turn one on, or choose others in the Encoder tab.".into(),
        "vehicle" => "Another vehicle comes first on its devices. Choose other devices for this one in the Encoder tab, or wait.".into(),
        "benchmark" => "A speed test is running. It goes on once that has ended.".into(),
        "resume-failed" => format!("It could not be resumed ({}). It is tried again by itself; check the server's free space and the vehicle's share.", code.unwrap_or("OPERATION_FAILED")),
        "interrupted" => "It was stopped while a clip was being saved. Press Resume in the Encoder tab.".into(),
        "recovering" => "It was interrupted and has not been put right yet. Press Resume in the Encoder tab.".into(),
        "share" => "The vehicle's share does not answer. Check that it is on and connected; the conversion then goes on by itself.".into(),
        "folders" => "The app has no write access to some footage folders. Health names them and what to check; the conversion then goes on by itself.".into(),
        "auto-off" => "Automatic conversion is off for this vehicle. Press Resume in the Encoder tab to finish this one, or Cancel to end it.".into(),
        _ => "Why is not known: the saved record of its pause was damaged. Press Resume in the Encoder tab, or Cancel to end it.".into(),
    }
}

/// The automatic conversions paused for a day, neither by the owner nor for the hours, each told
/// once per pause, also over a restart. The alert is over once the job runs or ends.
fn tell_paused(db: &crate::core::db::Db, notes: &crate::core::activity::Notifications, paused: &[Value], vehicle: &dyn Fn(&str) -> Option<(String, String)>) -> Result<(), String> {
    let had = db.get(PAUSED_TOLD).map_err(|e| e.to_string())?.and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let mut told = had.clone();
    for (id, since) in &had {
        if !paused.iter().any(|p| p["jobId"] == id.as_str() && p["since"] == *since) {
            notes.resolve(&paused_key(id)).map_err(|e| e.to_string())?;
            told.shift_remove(id);
        }
    }
    for p in paused.iter().filter(|p| p["due"] == true) {
        let Some(id) = p["jobId"].as_str().filter(|id| !told.contains_key(*id)) else { continue };
        let root = p["sourceRoot"].as_str().unwrap_or("");
        let v = vehicle(root);
        let raised = notes
            .raise(NewNotification {
                kind: "conversion".into(),
                level: Some("warning".into()),
                vehicle_id: v.as_ref().map(|v| v.0.clone()),
                title: format!("{}: automatic conversion has been paused for a day", v.as_ref().map_or(root, |v| v.1.as_str())),
                message: Some(paused_words(p["why"].as_str().unwrap_or(""), p["code"].as_str())),
                dedupe_key: Some(paused_key(id)),
            })
            .map_err(|e| e.to_string())?;
        // (this kind is turned off: told if it is turned on while the pause lasts)
        if raised.is_some() {
            told.insert(id.to_string(), p["since"].clone());
        }
    }
    if told != had {
        db.set(PAUSED_TOLD, &Value::Object(told)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The warnings of an earlier version, one per automatic job, become one per vehicle, without the
/// clips a later job converted. Once: they are closed by it.
fn fold_job_warnings(srv: &Server, conv: &Conv, jobs: &[Value]) -> Result<(), String> {
    let state = &srv.state;
    let open = crate::ops::store::open_keys(&state.db.conn(), "conversion-failed:").map_err(|e| e.to_string())?;
    let key = |j: &Value| format!("conversion-failed:{}", j["id"].as_str().unwrap_or(""));
    let mut jobs: Vec<&Value> = jobs.iter().filter(|j| j["config"]["autoConvert"] == true && !ACTIVE.contains(&j["state"].as_str().unwrap_or(""))).collect();
    jobs.sort_by_key(|j| j["createdAt"].as_i64().unwrap_or(0));
    let mut roots: Vec<&str> = jobs.iter().filter(|j| open.contains(&key(j))).filter_map(|j| j["config"]["sourceRoot"].as_str()).collect();
    roots.sort();
    roots.dedup();
    for root in roots {
        let Some(v) = vehicle_of(srv, root) else { continue };
        let mine: Vec<&Value> = jobs.iter().copied().filter(|j| j["config"]["sourceRoot"] == root).skip_while(|j| !open.contains(&key(j))).collect();
        let mut left = vec![];
        for j in &mine {
            let full = conv.runtime.service.get(j["id"].as_str().unwrap_or("")).map_err(|e| e.code.unwrap_or_default())?;
            let ended = full["items"].as_array().into_iter().flatten().filter_map(|it| ended_clip(it["relativePath"].as_str().map(String::from), crate::converter::jobstore::Tally::of(it)));
            left = still_failed(left, ended.collect());
        }
        if !left.is_empty() {
            state.notes.raise(failed_note(Some(v.id.clone()), left.len() as u64, auto_failed_key(&v.id))).map_err(|e| e.to_string())?;
            keep_failures(&state.db, &v.id, left.into_iter().map(|rel| (rel, true)).collect())?;
        }
        for j in mine.iter().filter(|j| open.contains(&key(j))) {
            state.notes.resolve(&key(j)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// index.js mirrorConverterJob: the job's line in Activity (jobs), its end, a notification for failed clips.
#[allow(clippy::too_many_arguments)]
fn mirror(srv: &Server, conv: &Conv, s: &Value, id: &str, st: &str, src: &str, v: Option<&crate::footage::vehicles::Vehicle>, clips: Option<&crate::converter::service::Snap>) {
    let state = &srv.state;
    let external = format!("converter:{id}");
    let (ok, skipped, failed) = counts(s);
    let detail = format!("{ok} converted, {skipped} skipped, {failed} failed{}", saved_words(s));
    let terminal = !ACTIVE.contains(&st);
    // (the Activity row is kept on the next snapshot when the database fails now; never a second row)
    let failed_row = |what: &str, e: crate::core::db::DbError| state.logger.scope("converter").warn(format!("The Activity row of conversion {id} was not {what}: {e}"));
    let mut job = match state.db.job_by_external(&external) {
        Ok(j) => j,
        Err(e) => return failed_row("read", e),
    };
    if job.is_none() && terminal {
        match state.db.job_cleared(&external) {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => return failed_row("read", e),
        }
    }
    if job.is_none() {
        let codec = s["config"]["codec"].as_str().unwrap_or("");
        let label = match codec {
            "h265" => "H.265".to_string(),
            "av1" => "AV1".to_string(),
            c => c.to_uppercase(),
        };
        let part = s["config"]["part"].as_f64().filter(|p| *p > 1.0).map(|p| format!(" (part {p})")).unwrap_or_default();
        let title = format!("Convert {} to {label}{part}", v.map_or(src.to_string(), |v| v.name.clone()));
        if let Err(e) = state.jobs.start(NewJob { kind: "conversion".into(), vehicle_id: v.map(|v| v.id.clone()), title, detail: None, external_id: Some(external.clone()) }) {
            return failed_row("made", e);
        }
        job = match state.db.job_by_external(&external) {
            Ok(j) => j,
            Err(e) => return failed_row("read", e),
        };
    }
    let Some(job) = job else { return };
    if terminal && job.status == "running" {
        let status = if failed > 0 || st == "failed" { "failed" } else if st == "cancelled" { "cancelled" } else { "done" };
        let energy = srv.ops().map(|o| o.job_energy(id)).filter(|e| !e.is_null());
        // (kept first: the row is told to the pages once, with its end)
        if let Err(e) = state.db.set_job_idle(job.id, idle_ms(s, job.started_at, crate::core::db::now_ms())) {
            return failed_row("finished", e);
        }
        let result = activity_result(s, &job.result, energy);
        if let Err(e) = state.jobs.finish(job.id, Some(status), Some(detail), (result != job.result).then_some(result)) {
            return failed_row("finished", e);
        }
        // (a vehicle's automatic jobs try the same clip again: one warning for them all, over once
        // its clips converted)
        let vehicle = v.filter(|_| s["config"]["autoConvert"] == true);
        let mut told = failed;
        if let (Some(v), Some(snap)) = (vehicle, clips) {
            let ended = (0..snap.len()).filter_map(|n| ended_clip(snap.clip(n).str("relativePath"), snap.clip(n).tally())).collect();
            match keep_failures(&state.db, &v.id, ended) {
                Ok((left, over)) => {
                    told = told.max(left as u64);
                    if over {
                        if let Err(e) = state.notes.resolve(&auto_failed_key(&v.id)) {
                            state.logger.scope("converter").warn(format!("The notification of {}'s failed clips was not resolved: {e}", v.name));
                        }
                    }
                }
                Err(e) => state.logger.scope("converter").warn(format!("The failed clips of conversion {id} were not kept: {e}")),
            }
        }
        if failed > 0 {
            let key = vehicle.map_or_else(|| format!("conversion-failed:{id}"), |v| auto_failed_key(&v.id));
            let raised = state.notes.raise(failed_note(v.map(|v| v.id.clone()), told, key));
            if let Err(e) = raised {
                state.logger.scope("converter").warn(format!("The notification of conversion {id}'s failed clips was not kept: {e}"));
            }
        } else if status == "done" {
            // (a Retry failed that converted every clip: the warning of the run before is over.
            // A retry that failed as a whole or was cancelled left its clips unconverted, so the
            // warning stays.)
            if let Err(e) = state.notes.resolve(&format!("conversion-failed:{id}")) {
                state.logger.scope("converter").warn(format!("The notification of conversion {id}'s failed clips was not resolved: {e}"));
            }
        }
    } else if !terminal && job.status != "running" {
        // (the same job running again, after Retry failed: its row is under way once more, and
        // its next end is told again)
        let line = ActivityLine { detail: format!("{st}: {detail}"), result: activity_result(s, &job.result, None) };
        if let Err(e) = state.jobs.update(job.id, JobUpdate { status: Some("running".into()), detail: Some(line.detail.clone()), result: Some(line.result.clone()), reopen: true, ..Default::default() }) {
            failed_row("reopened", e);
        } else {
            conv.lines.wrote(job.id, &line, pause_word(st), failed);
        }
    } else if !terminal {
        let (state, row, id) = (Arc::downgrade(state), job.id, id.to_string());
        let turn = job_rev(&conv.revs, &id);
        // (one that is not kept is written again with the next snapshot)
        let line = ActivityLine { detail: format!("{st}: {detail}"), result: activity_result(s, &job.result, None) };
        conv.lines.show(row, line, pause_word(st), failed, turn, move |line| {
            let Some(state) = state.upgrade() else { return true };
            let kept = state.jobs.update(row, JobUpdate { detail: Some(line.detail.clone()), result: Some(line.result.clone()), ..Default::default() });
            if let Err(e) = &kept {
                state.logger.scope("converter").warn(format!("The Activity row of conversion {id} was not updated: {e}"));
            }
            kept.is_ok()
        });
    }
    if terminal {
        conv.lines.forget(job.id);
    }
}

/// The pause a job's state is, "" for none ("waiting" is no pause: every clip goes through it)
fn pause_word(st: &str) -> &str {
    if st == "paused" || st == "paused_network" { st } else { "" }
}

/// " · 1.2 GB saved" of a job's Activity line. Copies in another folder free nothing, so a
/// separate job says how much smaller they are.
fn saved_words(s: &Value) -> String {
    let saved = s["counters"]["savedBytes"].as_f64().unwrap_or(0.0);
    if saved <= 0.0 {
        return String::new();
    }
    let size = crate::footage::bin::format_bytes(saved);
    if s["config"]["outputMode"] == "separate" {
        format!(" · copies {size} smaller")
    } else {
        format!(" · {size} saved")
    }
}

/// How long a job was paused, or over before a Retry failed (the Encoder's elapsed time leaves
/// out the same), for a row of this start and end: 0 when that is longer than the row, made
/// after the idle time (the row before it was cleared).
fn idle_ms(s: &Value, started: i64, ended: i64) -> i64 {
    s["pausedMs"].as_i64().filter(|i| (0..ended - started).contains(i)).unwrap_or(0)
}

/// What a finished conversion's Activity row from an earlier version says wrong, from its job:
/// (the detail in the words of now, its idle time), each None when it is right.
fn row_corrections(row: &crate::core::db::Job, s: &Value) -> (Option<String>, Option<i64>) {
    let saved = format!(" · {} saved", crate::footage::bin::format_bytes(s["counters"]["savedBytes"].as_f64().unwrap_or(0.0)));
    let detail = row.detail.as_deref().filter(|d| s["config"]["outputMode"] == "separate" && d.contains(&saved)).map(|d| d.replacen(&saved, &saved_words(s), 1));
    let idle = row.finished_at.map(|end| idle_ms(s, row.started_at, end)).filter(|i| *i != row.idle_ms);
    (detail, idle)
}

/// At the start: the finished conversion rows an earlier version wrote, put right.
fn correct_rows(srv: &Server, conv: &Conv) {
    let Ok(rows) = srv.state.db.jobs(2000, None) else { return };
    let mut n = 0;
    for row in rows.iter().filter(|r| r.kind == "conversion" && r.status != "running") {
        let Some(id) = row.external_id.as_deref().and_then(|e| e.strip_prefix("converter:")) else { continue };
        let Some(s) = conv.snaps.lock().unwrap().get(id).filter(|s| !ACTIVE.contains(&s["state"].as_str().unwrap_or(""))).cloned() else { continue };
        let (detail, idle) = row_corrections(row, &s);
        if detail.is_none() && idle.is_none() {
            continue;
        }
        let kept = idle.map_or(Ok(()), |i| srv.state.db.set_job_idle(row.id, i)).and_then(|()| match detail {
            Some(d) => srv.state.db.update_job(row.id, &JobUpdate { detail: Some(d), ..Default::default() }),
            None => Ok(()),
        });
        n += usize::from(kept.is_ok());
    }
    if n > 0 {
        srv.state.announce("jobs");
    }
}

/// The benchmark's power meter (index.js powerMeter: ops' account of the energy).
struct OpsMeter {
    srv: Weak<Server>,
    tokens: Mutex<(u64, HashMap<u64, crate::ops::MeterToken>)>,
}

impl crate::converter::benchmark::PowerMeter for OpsMeter {
    fn start(&self) -> Result<Value, String> {
        let ops = self.srv.upgrade().and_then(|s| s.ops().cloned()).ok_or("no stats")?;
        let t = ops.meter_start();
        let mut g = self.tokens.lock().unwrap();
        g.0 += 1;
        let id = g.0;
        g.1.insert(id, t);
        Ok(json!(id))
    }
    fn stop(&self, token: &Value) -> Result<Option<Value>, String> {
        let ops = self.srv.upgrade().and_then(|s| s.ops().cloned()).ok_or("no stats")?;
        let Some(t) = token.as_u64().and_then(|id| self.tokens.lock().unwrap().1.remove(&id)) else { return Ok(None) };
        Ok(ops.meter_stop(t).map(|(wh, avg_w)| json!({ "wh": wh, "avgW": avg_w })))
    }
}

/// The converter's own messages (converter/say.rs) to the app's log.
fn to_logger(log: crate::core::log::Scope) -> impl Fn(crate::converter::say::Level, &str) + Send + Sync + 'static {
    use crate::converter::say::Level;
    move |level, line| match level {
        Level::Info => log.info(line),
        Level::Warn => log.warn(line),
    }
}

/// Only the first line of the startup error belongs in the UI. Scrub before
/// shortening so credentials cannot be split in the middle and escape redaction.
fn startup_reason(message: &str) -> String {
    let clean = crate::ops::reports::scrub::strip_secret_text(message);
    let line = clean.trim().lines().next().unwrap_or_default();
    let text: String = line.chars().take(300).map(|c| if c.is_control() || c.is_whitespace() { ' ' } else { c }).collect();
    if text.trim().is_empty() { "Check the server log for details".into() } else { text.trim().to_owned() }
}

fn failed(srv: &Server, message: &str) {
    let reason = startup_reason(message);
    if srv.converter.set(Err(reason.clone())).is_ok() {
        if let Some(ops) = srv.ops() {
            ops.health.converter_failed(&reason);
        }
        srv.state.logger.scope("converter").error(format!("Converter did not start: {reason}"));
    }
}

/// Open the converter and recover unfinished jobs on its own thread.
pub fn spawn(srv: &Arc<Server>) {
    if let Err(e) = spawn_with_delay(srv, std::time::Duration::from_secs(2)) {
        failed(srv, &format!("Could not start the Encoder thread: {e}"));
    }
}

fn spawn_with_delay(srv: &Arc<Server>, delay: std::time::Duration) -> std::io::Result<std::thread::JoinHandle<()>> {
    crate::converter::say::connect(to_logger(srv.state.logger.scope("converter")));
    let s = srv.clone();
    std::thread::Builder::new()
        .name("converter-start".into())
        .spawn(move || {
            let st = s.state.clone();
            let ctx = Arc::new(CoreConverter { srv: Arc::downgrade(&s), state: st.clone(), clips_told: Paced::new(CLIPS_TOLD_EVERY) });
            let temp = ctx.temp_path();
            let _ = std::fs::create_dir_all(&temp);
            let temp = std::fs::canonicalize(&temp).unwrap_or(temp);
            // index.js: dataDir path.join(DATA, 'converter') (the job store, the converted
            // index, automatic conversion's state), tempDir path.join(DATA, 'converter-temp')
            let data = st.config.data.join("converter");
            let _ = std::fs::create_dir_all(&data);
            let data = std::fs::canonicalize(&data).unwrap_or(data);
            let meter: Arc<dyn crate::converter::benchmark::PowerMeter> = Arc::new(OpsMeter { srv: Arc::downgrade(&s), tokens: Mutex::new((0, HashMap::new())) });
            let open = || {
                let mut o = RuntimeOptions::new(data.clone(), temp.clone(), &st.config.ffmpeg, &st.config.ffprobe);
                // the Sentry USB checksum record of the original, before it is replaced in place
                o.before_replace_original = s.arrival().map(|a| a.before_replace_fn());
                // clips Sentry USB is still copying are held back (sentryUsb.holds)
                let w = Arc::downgrade(&s);
                // and clips of a recording protected in Footage are never converted
                o.hold_discovered = Some(Arc::new(move |_config: &Value, discovered: &Value| {
                    let path = discovered["sourcePath"].as_str().unwrap_or("");
                    w.upgrade().is_none_or(|srv| super::arrival::holds(&srv, path) || protected_clip(srv.app(), path))
                }));
                let w = Arc::downgrade(&s);
                o.swap_gate = Some(Arc::new(move |item: &Value, f: &mut dyn FnMut()| {
                    let path = item["sourcePath"].as_str().unwrap_or("");
                    if let Some(srv) = w.upgrade() {
                        with_clip_gate(srv.app(), path, f);
                    }
                }));
                // clips whose codec the footage list has already
                let w = Arc::downgrade(&s);
                o.known_originals = Some(Arc::new(move |config: &Value| {
                    let srv = w.upgrade()?;
                    let v = vehicle_of(&srv, config["sourceRoot"].as_str()?)?;
                    known_originals(&srv.app().catalog, &v.id, &v.root)
                }));
                // a helper server being benchmarked: no automatic conversion starts or resumes meanwhile
                let w = Arc::downgrade(&s);
                o.node_benchmark = Some(Arc::new(move || w.upgrade().is_some_and(|srv| srv.nodes().is_some_and(|n| n.bench.busy()))));
                o.power_meter = Some(meter.clone());
                o.originals_bin = Some(Arc::new(OriginalsBin { srv: Arc::downgrade(&s) }));
                o.is_cheap_now = Some(cheap_now(st.db.clone(), st.logger.scope("converter")));
                o.too_hot = Some(Arc::new(CpuHeat::from_env()).hook());
                let w = Arc::downgrade(&s);
                o.read_only = Some(Arc::new(move |root: &str| w.upgrade().is_some_and(|srv| source_read_only(&srv, root))));
                let (w, unkept) = (Arc::downgrade(&s), crate::core::db::LogOnce::default());
                o.on_paused = Some(Arc::new(move |paused: &[Value]| {
                    let Some(srv) = w.upgrade() else { return };
                    let r = tell_paused(&srv.state.db, &srv.state.notes, paused, &|root: &str| vehicle_of(&srv, root).map(|v| (v.id, v.name)));
                    if let (true, Err(e)) = (unkept.first("paused", r.is_err()), &r) {
                        srv.state.logger.scope("converter").warn(format!("The notification of a paused automatic conversion was not kept: {e}"));
                    }
                }));
                // (looked at every 5 minutes, not at every tick)
                let (w, last) = (Arc::downgrade(&s), Mutex::new(None::<std::time::Instant>));
                o.moved_folders = Some(Arc::new(move |go: &dyn Fn(&str, &str) -> bool| {
                    {
                        let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
                        if last.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(300)) {
                            return;
                        }
                        *last = Some(std::time::Instant::now());
                    }
                    if let Some(srv) = w.upgrade() {
                        follow_moved_folders(&srv, go);
                    }
                }));
                o.nodes = s.nodes().map(|n| {
                    let remote: Arc<dyn crate::nodes::lanes::RemoteNodes> = Arc::new(n.nodes.clone());
                    Arc::new(crate::converter::service::lanes::FromNodes(remote)) as Arc<dyn crate::converter::service::lanes::NodeLanes>
                });
                Converter::open(o)
            };
            let host = crate::converter::host::Host::default();
            let runtime = match host.start(&open, &*ctx, 5, delay) {
                Ok(r) => r,
                Err(e) => {
                    failed(&s, if e.message.trim().is_empty() { &e.code } else { &e.message });
                    return;
                }
            };
            let caps = crate::converter::ipc::capabilities(&runtime.staging.capabilities());
            let bridge = Bridge::new(Arc::new(runtime.service.clone()), ctx.clone(), caps);
            bridge.mount_runtime(&runtime);
            match super::converter_preview::mount(&s, &runtime, ctx, &bridge) {
                Ok(p) => bridge.mount_previews(p),
                Err(e) => st.logger.scope("converter").error(format!("Previews did not start: {e}")),
            }
            // (the conversion speed notes: best effort, each failure logged; a failed read is not written over)
            let (get_db, set_db) = (st.db.clone(), st.db.clone());
            let (get_log, set_log) = (st.logger.scope("converter"), st.logger.scope("converter"));
            let mut stats = crate::converter::stats::ConvertStats::new(
                Some(Arc::new(move |k: &str| {
                    get_db.get(k).map_err(|e| {
                        get_log.warn(format!("Conversion speed notes ({k}) could not be read: {e}"));
                        e.to_string()
                    })
                })),
                Some(Arc::new(move |k: &str, v: &Value| {
                    if let Err(e) = set_db.set(k, v) {
                        set_log.warn(format!("Conversion speed notes ({k}) were not kept: {e}"));
                    }
                })),
            );
            stats.cpu_name = Arc::new(crate::ops::diag::cpu_model);
            let conv = Arc::new(Conv {
                host,
                runtime,
                bridge,
                convert_stats: stats,
                streams: Mutex::new(Vec::new()),
                lines: RowLines::new(LINE_EVERY),
                jobs: Mutex::new(HashMap::new()),
                snaps: Mutex::new(HashMap::new()),
                listed: std::sync::atomic::AtomicBool::new(false),
                unmatched: Mutex::new(Default::default()),
                revs: Mutex::new(HashMap::new()),
            });
            let (w, c) = (Arc::downgrade(&s), Arc::downgrade(&conv));
            conv.runtime.service.subscribe(Arc::new(move |event: &crate::converter::service::Event| {
                let (Some(srv), Some(conv)) = (w.upgrade(), c.upgrade()) else { return };
                // the heartbeat's conversion speed and device (convertStats.js; at most a sample every 30 s)
                if event["type"] == "progress" {
                    let rt = conv.runtime.clone();
                    conv.convert_stats.sample(&|| rt.active_encodes());
                    return;
                }
                if event["type"] == "snapshot" && event["snapshot"].is_object() {
                    match event.snap() {
                        Some(snap) => on_snapshot(&srv, &conv, &slim_snap(snap), true, Some(snap)),
                        None => on_snapshot(&srv, &conv, &event["snapshot"], true, None),
                    }
                }
            }));
            let _ = s.converter.set(Ok(conv.clone()));
            // jobs from before a restart (a paused one still owns its clips); only a list that
            // loaded settles rows (a failed one would end them all)
            if let Ok(list) = conv.runtime.service.list_summaries() {
                for job in &list {
                    on_snapshot(&s, &conv, job, false, None);
                }
                conv.listed.store(true, std::sync::atomic::Ordering::SeqCst);
                settle(&s, &conv);
                correct_rows(&s, &conv);
                if let Err(e) = fold_job_warnings(&s, &conv, &list) {
                    st.logger.scope("converter").warn(format!("The warnings of earlier automatic conversions stay as they are: {e}"));
                }
                // (after they were listed: what they saved is counted, their rows are right)
                conv.runtime.service.tidy_old_jobs();
            }
        })
}

/// The CPU's heat as conversion sees it: a clip does not start at `limit` °C or more, and
/// once held back none starts again until the CPU is below `limit - COOL_MARGIN`.
/// CONVERT_MAX_CPU_TEMP sets the limit (0 turns it off); 95 °C by default, just under where
/// desktop CPUs throttle themselves, so a PC that runs warm keeps converting at full speed.
struct CpuHeat {
    limit: f64,
    /// while held back: the last reading, and how many checks in a row could not read one
    hot: Mutex<Option<(f64, u32)>>,
}

const COOL_MARGIN: f64 = 7.0;

impl CpuHeat {
    fn from_env() -> CpuHeat {
        let limit = std::env::var("CONVERT_MAX_CPU_TEMP").ok().and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(95.0);
        CpuHeat { limit, hot: Mutex::new(None) }
    }

    fn hook(self: Arc<Self>) -> Arc<dyn Fn() -> Option<f64> + Send + Sync> {
        Arc::new(move || self.held_back_reading(|| cpu_temp_c(std::path::Path::new("/sys"))))
    }

    /// Some(°C) while clips are held back. A temperature that can't be read holds nothing
    /// back, except for a minute while already held (a missed reading is not a cool CPU).
    #[cfg(test)]
    fn held_back(&self, temp: Option<f64>) -> Option<f64> {
        self.held_back_reading(|| temp)
    }

    /// (the sensor is read inside the lock: a reading taken earlier never overrides a newer one)
    fn held_back_reading(&self, read: impl FnOnce() -> Option<f64>) -> Option<f64> {
        if self.limit <= 0.0 {
            return None;
        }
        // (one decision at a time: two workers never both read "cool" from a stale flag)
        let mut hot = self.hot.lock().unwrap_or_else(|p| p.into_inner());
        let temp = read();
        let resume_below = (self.limit - COOL_MARGIN).max(self.limit / 2.0);
        *hot = match (temp, *hot) {
            (Some(t), Some(_)) => (t >= resume_below).then_some((t, 0)),
            (Some(t), None) => (t >= self.limit).then_some((t, 0)),
            (None, Some((last, misses))) => (misses < 3).then_some((last, misses + 1)),
            (None, None) => None,
        };
        hot.map(|(t, _)| t)
    }
}

/// The hottest CPU sensor (coretemp, k10temp and the like), else the CPU thermal zone, in °C.
fn cpu_temp_c(sys: &std::path::Path) -> Option<f64> {
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).ok().and_then(|s| s.trim().parse::<f64>().ok()).map(|m| m / 1000.0);
    let mut best: Option<f64> = None;
    for e in std::fs::read_dir(sys.join("class/hwmon")).into_iter().flatten().flatten() {
        let name = std::fs::read_to_string(e.path().join("name")).unwrap_or_default();
        if !matches!(name.trim(), "coretemp" | "k10temp" | "zenpower" | "cpu_thermal") {
            continue;
        }
        for f in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
            let n = f.file_name().to_string_lossy().to_string();
            if n.starts_with("temp") && n.ends_with("_input") {
                if let Some(t) = read(f.path()) {
                    best = Some(best.map_or(t, |b: f64| b.max(t)));
                }
            }
        }
    }
    best.or_else(|| {
        std::fs::read_dir(sys.join("class/thermal")).into_iter().flatten().flatten()
            .find(|z| std::fs::read_to_string(z.path().join("type")).is_ok_and(|t| t.contains("x86_pkg_temp") || t.contains("cpu")))
            .and_then(|z| read(z.path().join("temp")))
    })
}

#[cfg(test)]
mod cpu_heat_tests {
    use super::*;

    #[test]
    fn clips_wait_at_the_limit_and_start_again_once_cooler_by_the_margin() {
        let h = CpuHeat { limit: 85.0, hot: Mutex::new(None) };
        assert_eq!(h.held_back(Some(84.0)), None);
        assert_eq!(h.held_back(Some(85.0)), Some(85.0));
        assert_eq!(h.held_back(Some(80.0)), Some(80.0), "still too warm to start again");
        assert_eq!(h.held_back(Some(77.9)), None);
        assert_eq!(h.held_back(Some(84.9)), None);
        assert_eq!(h.held_back(None), None, "an unreadable sensor holds nothing back");
        assert_eq!(h.held_back(Some(90.0)), Some(90.0));
        assert_eq!(h.held_back(None), Some(90.0), "a missed reading while hot is not a cool CPU");
        assert_eq!(h.held_back(None), Some(90.0));
        assert_eq!(h.held_back(None), Some(90.0));
        assert_eq!(h.held_back(None), None, "a sensor gone for a minute holds nothing back");
        let low = CpuHeat { limit: 6.0, hot: Mutex::new(None) };
        assert_eq!(low.held_back(Some(6.0)), Some(6.0));
        assert_eq!(low.held_back(Some(2.9)), None, "a limit under the margin still resumes");
        let off = CpuHeat { limit: 0.0, hot: Mutex::new(None) };
        assert_eq!(off.held_back(Some(99.0)), None);
    }

    #[test]
    fn a_saved_or_sentry_clip_belongs_to_its_event_folder() {
        assert_eq!(event_folder("SentryClips/2026-11-25_15-31-19/2026-11-25_15-27-11-front.mp4"), Some("SentryClips/2026-11-25_15-31-19"));
        assert_eq!(event_folder("SavedClips/2026-01-07_14-44-52/event.json"), Some("SavedClips/2026-01-07_14-44-52"));
        assert_eq!(event_folder("RecentClips/2026-12-01/2026-12-01_13-55-11-front.mp4"), None, "a Recent day is not one recording");
        assert_eq!(event_folder("SentryClips/loose.mp4"), None);
        assert_eq!(event_folder("Imported/2026-01-14_15-52-41/a.mp4"), None);
        assert_eq!(event_folder("TeslaCam/SavedClips/2026-11-10_06-00-00/2026-11-10_05-59-00-back.mp4"), Some("TeslaCam/SavedClips/2026-11-10_06-00-00"));
        assert_eq!(event_folder("TeslaCam/sentryclips/2026-11-10_06-00-00/a.mp4"), Some("TeslaCam/sentryclips/2026-11-10_06-00-00"));
        assert_eq!(event_folder("TeslaCam/SavedClips/loose.mp4"), None);
    }

    #[test]
    fn the_hottest_cpu_sensor_is_read() {
        let d = crate::converter::testutil::tempdir().unwrap();
        let chip = d.path().join("class/hwmon/hwmon3");
        std::fs::create_dir_all(&chip).unwrap();
        std::fs::write(chip.join("name"), "coretemp\n").unwrap();
        std::fs::write(chip.join("temp1_input"), "71000\n").unwrap();
        std::fs::write(chip.join("temp2_input"), "88000\n").unwrap();
        let nvme = d.path().join("class/hwmon/hwmon1");
        std::fs::create_dir_all(&nvme).unwrap();
        std::fs::write(nvme.join("name"), "nvme\n").unwrap();
        std::fs::write(nvme.join("temp1_input"), "95000\n").unwrap();
        assert_eq!(cpu_temp_c(d.path()), Some(88.0));
    }
}

fn clip_owner(app: &crate::app::App, path: &str) -> Result<Option<(crate::app::Vehicle, PathBuf)>, ()> {
    if path.is_empty() { return Err(()); }
    let vehicles = &app.vehicles;
    let list = vehicles.try_list().map_err(|_| ())?;
    crate::footage::vehicles::vehicle_root_or_unknown(list, std::path::Path::new(path), |v| {
        vehicles.share(&v.id).is_none_or(|share| share.is_healthy())
    }).map_err(|_| ())
}

fn with_clip_gate(app: &crate::app::App, path: &str, f: &mut dyn FnMut()) {
    match clip_owner(app, path) {
        Ok(Some((vehicle, _))) => {
            // A writer on either spelling of the same share must wait for this swap.
            let mut ids = vec![vehicle.id.clone()];
            if vehicle.is_smb() {
                let Ok(shares) = app.vehicles.sharing_paths(&vehicle.id) else { return };
                ids.extend(shares.into_iter().map(|(id, ..)| id));
                ids.sort_unstable();
                ids.dedup();
            }
            let gates: Vec<_> = ids.iter().map(|id| app.footage.protect_gate(id)).collect();
            let _shared: Vec<_> = gates.iter().map(|g| g.read().unwrap_or_else(|e| e.into_inner())).collect();
            f();
        }
        Ok(None) => f(),
        Err(()) => {} // the service keeps the original when the swap callback does not run
    }
}

#[cfg(test)]
#[test]
fn recording_protection_follows_later_cameras_and_minutes_across_shared_roots() {
    let c = crate::footage::testing::on_core("encoder-recordings");
    let smb = |id: &str, share: &str| json!({"id":id,"name":id,"timezone":"UTC","source":{"type":"smb","share":share},"createdAt":0});
    c.app.core.db().set("vehicles", &json!([smb("top", "//nas/cam"), smb("cam", "//NAS/Cam/Van")])).unwrap();
    let root = c.dir.join("footage/cam");
    std::fs::create_dir_all(root.join("RecentClips")).unwrap();
    let front = "RecentClips/2026-11-20_10-00-00-front.mp4";
    let back = "RecentClips/2026-11-20_10-00-00-back.mp4";
    let next = "RecentClips/2026-11-20_10-01-00-front.mp4";
    let last = "RecentClips/2026-11-20_10-02-30-front.mp4";
    let other = "RecentClips/2026-11-20_10-04-01-front.mp4";
    let held = |rel: &str| protected_clip(&c.app, root.join(rel).to_str().unwrap());
    std::fs::write(root.join(front), b"first").unwrap();
    c.app.scan_now("cam", false).unwrap();
    assert!(!held(front));
    crate::footage::bin::set_protected(&c.app, "cam", &[front.into()], true).unwrap();
    let from_parent = c.dir.join("footage/top/van").join(back);
    assert!(protected_clip(&c.app, from_parent.to_str().unwrap()), "the unscanned parent shares the protection");
    for rel in [back, next, last, other] {
        std::fs::write(root.join(rel), b"later").unwrap();
    }
    assert!(held(next), "wait for Footage if a new minute might join a protected drive");
    let scan = c.app.scan_now("cam", false).unwrap();
    assert_eq!(scan.recordings.len(), 2);
    assert!(scan.recordings[1].protected);
    assert!([front, back, next, last].into_iter().all(held));
    assert!(!held(other));
    crate::footage::bin::set_protected(&c.app, "cam", &[front.into()], false).unwrap();
    c.app.rebuild("cam", None);
    assert!(!held(last));
    // Protect through the parent share after discovery, before Footage rebuilds.
    let beside = format!("vAN/{}", front.to_lowercase());
    crate::footage::bin::set_protected(&c.app, "top", &[beside.clone()], true).unwrap();
    let mut checked = false;
    with_clip_gate(&c.app, root.join(last).to_str().unwrap(), &mut || {
        assert!(c.app.footage.protect_gate("top").try_write().is_err());
        assert!(held(last));
        checked = true;
    });
    assert!(checked);
    c.app.rebuild("top", None);
    assert!(c.app.state_of("cam").unwrap().recordings[1].protected);
    assert!(held(front) && held(last) && !held(other));
    crate::footage::bin::set_protected(&c.app, "top", &[beside], false).unwrap();
    c.app.rebuild("top", None);
    assert!(!held(front) && !held(last));
}

#[cfg(test)]
#[test]
fn unreadable_vehicle_ownership_holds_the_clip_and_the_swap_until_retry() {
    let c = crate::footage::testing::on_core("converter-protection");
    let path = c.dir.join("footage/car/RecentClips/2024-01-01_12-00-00-front.mp4");
    let abs = path.to_str().unwrap();
    let admitted = || {
        let mut ran = false;
        with_clip_gate(&c.app, abs, &mut || ran = true);
        (protected_clip(&c.app, abs), ran)
    };
    assert_eq!(admitted(), (false, true));
    c.db.fail_setting_reads("vehicles");
    assert!(c.app.vehicles.try_list().is_err());
    assert_eq!(admitted(), (true, false), "an unknown owner cannot authorize the swap");
    c.db.mend_reads();
    assert_eq!(admitted(), (false, true));
}

/// A clip of a recording protected in Footage. A protection that can't be read holds the clip
/// back too: the converter replaces originals, and protected footage stays as it is.
fn protected_clip(app: &crate::app::App, abs: &str) -> bool {
    let (v, root) = match clip_owner(app, abs) {
        Ok(Some(found)) => found,
        // not a vehicle's clip: nothing in Footage can protect it
        Ok(None) => return false,
        Err(_) => return true,
    };
    let real = crate::footage::safe_fs::resolve(std::path::Path::new(abs));
    let Ok(rel) = real.strip_prefix(&root) else { return true };
    let rel = rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    crate::inventory::recording_protected(app, &v, &rel).unwrap_or(true)
}

#[cfg(test)]
use crate::inventory::event_folder;

/// POST /api/converter/invoke/:name
pub fn invoke(srv: &Arc<Server>, c: &mut CoreCtx) -> Result<Reply, HttpError> {
    if c.method == "GET" || c.method == "HEAD" { return super::converter_preview::image(srv, c); }
    let Some(conv) = srv.converter() else {
        let error = match srv.converter_failure() {
            Some(message) => json!({ "code": "CONVERTER_FAILED", "message": message }),
            None => json!({ "code": "CONVERTER_STARTING" }),
        };
        return Ok(Reply::json(json!({ "ok": false, "error": error })));
    };
    let name = c.params.get("name").cloned().unwrap_or_default();
    let client = c.headers.get("x-client-id").and_then(|v| v.to_str().ok()).map(String::from);
    let out = conv.bridge.invoke(&name, c.body.take(), client.as_deref());
    // every action a person takes (not the pages' status reads) and how it ended, for Health > Logs
    if !is_status_read(&name) {
        let result = if out["ok"] == true { "done" } else { out["error"]["code"].as_str().unwrap_or("failed") };
        srv.state.logger.scope("converter").info(format!("Encoder action {name}: {result}"));
    }
    Ok(Reply::json(out))
}

/// The calls the Encoder and Activity pages repeat on their own to show the current state.
fn is_status_read(name: &str) -> bool {
    name.starts_with("get") || name.starts_with("preview") || name.ends_with("Progress") || name == "checkFolders" || name == "devices"
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use axum::http::Method;
    use crate::core::{AppState, Config, Router};

    #[test]
    fn startup_reason_is_one_short_line_without_credentials() {
        let text = startup_reason("  Cannot read smb://user:private@nas/share token=hidden \r\nother details");
        assert!(text.starts_with("Cannot read smb://") && text.ends_with("[removed]"), "{text}");
        assert!(!text.contains("private") && !text.contains("hidden"));
        let text = startup_reason(&format!("{}password=hidden", "x ".repeat(145)));
        assert!(!text.contains("hidden") && !text.ends_with("=h"));
        assert_eq!(startup_reason(&"é".repeat(400)), "é".repeat(300));
        assert!(!startup_reason(" \n ").is_empty());
    }

    #[tokio::test]
    async fn routes_distinguish_starting_from_exhausted_retries() {
        let dir = crate::converter::testutil::tempdir().unwrap();
        let config = Config::from_map(HashMap::from([
            ("DATA_PATH".into(), dir.path().display().to_string()), ("TLS_MODE".into(), "off".into()),
            ("FFMPEG_PATH".into(), "/nonexistent/ffmpeg".into()), ("FFPROBE_PATH".into(), "/nonexistent/ffprobe".into()),
        ]));
        let state = AppState::open_with(config, crate::core::log::Logger::with("error", 100, true, None, 1)).unwrap();
        let srv = crate::wire::build(state.clone(), &mut Router::new());
        let ctx = |method, path: &str| CoreCtx {
            state: state.clone(), method, raw_path: path.into(), path: path.into(), params: HashMap::new(),
            query: HashMap::new(), raw_query: None, headers: Default::default(), body: None, user: Some("admin".into()),
            conn: crate::core::http::ConnInfo { peer: None, encrypted: false, device: false }, client: "127.0.0.1".into(), secure: false,
        };
        let reason = "Could not read the saved conversion pauses";
        let ops = srv.ops().unwrap();
        let initial = ops.health.run(&*ops.ctx, None, false);
        let encoder = |health: &Value| health["checks"].as_array().unwrap().iter().find(|c| c["id"] == "encoder").unwrap().clone();
        assert_eq!(encoder(&initial)["status"], "warn");
        for failed in [false, true] {
            if failed {
                // A real startup error with all five attempts, without the backoff waits.
                let auto = dir.path().join("converter/converter-auto");
                std::fs::create_dir_all(&auto).unwrap();
                std::fs::write(auto.join("state.json"), "invalid").unwrap();
                spawn_with_delay(&srv, std::time::Duration::ZERO).unwrap().join().unwrap();
            }
            let code = if failed { "CONVERTER_FAILED" } else { "CONVERTER_STARTING" };
            let message = failed.then_some(reason);
            let info = ops.ctx.converter();
            assert!(!info.ready);
            assert_eq!(info.error.as_deref(), Some(code));
            assert_eq!(info.message.as_deref(), message);

            let mut request = ctx(Method::POST, "/api/converter/invoke/getCurrent");
            request.params.insert("name".into(), "getCurrent".into());
            let Reply::Json(body, _) = invoke(&srv, &mut request).unwrap() else { panic!() };
            let error = if failed { json!({ "code": code, "message": reason }) } else { json!({ "code": code }) };
            assert_eq!(body, json!({ "ok": false, "error": error }));

            let Reply::Raw(system) = crate::wire::ops::answer(&srv, &mut ctx(Method::GET, "/api/system")).unwrap() else { panic!() };
            let system: Value = serde_json::from_slice(&axum::body::to_bytes(system.into_body(), 1 << 20).await.unwrap()).unwrap();
            let status = &system["converter"];
            assert_eq!(status["error"], code);
            assert_eq!(status.get("message"), message.map(Value::from).as_ref());

            let stream = events(srv.clone(), ApiRaw { ctx: ctx(Method::GET, "/api/converter/events"), body: Body::empty(), check: None }).await;
            assert_eq!(stream.status(), 503);
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(stream.into_body(), 4096).await.unwrap()).unwrap();
            if failed {
                assert_eq!(body, json!({ "code": code, "message": reason, "error": reason }));
                let cached = encoder(&ops.health.last().unwrap());
                assert_eq!(cached["status"], "bad");
                assert_eq!(cached["code"], code);
                assert_eq!(cached["message"], reason);
                assert!(cached["detail"].as_str().unwrap().contains(reason));
                assert_eq!(cached, encoder(&ops.health.run(&*ops.ctx, None, false)));
            } else {
                assert_eq!(body, json!({ "error": "Converter is starting" }));
            }
        }
    }
}

struct Stream {
    conv: Arc<Conv>,
    client: String,
    alive: Arc<std::sync::atomic::AtomicBool>,
    owner: Owner,
}

// A slow browser reconnects and fetches current state instead of retaining the job's
// history. Include the SSE/envelope overhead above the bridge's snapshot size limit.
const EVENT_QUEUE_FRAMES: usize = 4;
const MAX_EVENT_FRAME_BYTES: usize = crate::converter::ipc::MAX_SNAPSHOT_BYTES + 1024;

#[cfg(test)]
mod event_queue_bounds_tests {
    use super::*;

    #[test]
    fn slow_progress_client_is_disconnected_instead_of_queuing_forever() {
        let (q, mut rx) = EventQueue::new(MAX_QUEUED_BYTES);
        for _ in 0..EVENT_QUEUE_FRAMES {
            assert!(q.push("progress"));
        }
        assert!(!q.push("one more"));
        while rx.try_recv().is_ok() {}
        assert_eq!(rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Disconnected));
        assert!(!q.push("later"), "an overflowed connection stays closed");
        let (q, _rx) = EventQueue::new(MAX_QUEUED_BYTES);
        assert!(!q.push(&"x".repeat(MAX_EVENT_FRAME_BYTES + 1)));
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.conv.bridge.detach(&self.client, &self.alive);
        let mut open = self.conv.streams.lock().unwrap();
        if let Some(i) = open.iter().position(|o| *o == self.owner) {
            open.swap_remove(i);
        }
    }
}

/// How much one live-update stream may hold unsent before it is closed: a page that stops reading
/// (a phone gone off Wi-Fi with the connection still half open) must not grow memory without limit.
const MAX_QUEUED_BYTES: usize = 8 * 1024 * 1024;

/// One stream's unsent updates, bounded by bytes. Once full it closes for good: what is queued is
/// still sent, then the stream ends and the page's EventSource reconnects for a fresh snapshot.
#[derive(Clone)]
struct EventQueue {
    tx: Arc<Mutex<Option<tokio::sync::mpsc::Sender<String>>>>,
    queued: Arc<std::sync::atomic::AtomicUsize>,
    limit: usize,
}

impl EventQueue {
    fn new(limit: usize) -> (EventQueue, tokio::sync::mpsc::Receiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::channel::<String>(EVENT_QUEUE_FRAMES);
        (EventQueue { tx: Arc::new(Mutex::new(Some(tx))), queued: Arc::new(std::sync::atomic::AtomicUsize::new(0)), limit }, rx)
    }

    /// queue one update; false once the stream is closed (gone or overflowed)
    fn push(&self, text: &str) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        let mut tx = self.tx.lock().unwrap();
        let Some(t) = tx.as_ref() else { return false };
        if text.len() > MAX_EVENT_FRAME_BYTES || self.queued.load(SeqCst).saturating_add(text.len()) > self.limit {
            *tx = None;
            return false;
        }
        self.queued.fetch_add(text.len(), SeqCst);
        if t.try_send(text.to_string()).is_err() {
            *tx = None;
            return false;
        }
        true
    }

    /// Ends the stream: what is queued is still sent, nothing more is taken.
    fn close(&self) {
        *self.tx.lock().unwrap() = None;
    }

    /// one update left the queue
    fn taken(&self, n: usize) {
        let _ = self.queued.fetch_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |q| Some(q.saturating_sub(n)));
    }
}

#[cfg(test)]
mod replaced_tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn at(p: &std::path::Path) -> (u64, f64) {
        let m = std::fs::metadata(p).unwrap();
        (m.len(), crate::scanner::ms_of(m.mtime(), m.mtime_nsec()))
    }

    #[test]
    fn a_clips_picture_is_kept_only_for_the_file_the_converter_saved() {
        let d = crate::converter::testutil::tempdir().unwrap();
        let (clip, log) = (d.path().join("a.mp4"), d.path().join("runs.log"));
        std::fs::write(&clip, b"original").unwrap();
        let real = std::fs::canonicalize(&clip).unwrap();
        let t = crate::thumbnails::Thumbnails::new(d.path().join("cache"), crate::thumbnails::fake::ffmpeg(d.path(), &log), 1);
        let was = t.for_clip(&real).unwrap().unwrap();
        let old = at(&clip);
        std::fs::write(&clip, b"conv").unwrap();
        let told = |new_size: u64, same_seconds: bool| {
            let mut output = crate::scanner::ClipIdentity::of(&std::fs::metadata(&clip).unwrap());
            output.size = new_size;
            ReplacedClip { path: clip.to_string_lossy().into_owned(), old_size: old.0, old_mtime_ms: old.1, output, same_seconds, same_frame_times: false }
        };
        keep_picture(&t, &told(5, true));
        keep_picture(&t, &told(4, false));
        assert!(was.exists(), "another file, or frames moved: made again when asked");
        let stale = told(4, true);
        std::fs::write(d.path().join("other"), b"xxxx").unwrap();
        std::fs::rename(d.path().join("other"), &clip).unwrap();
        keep_picture(&t, &stale);
        assert!(was.exists(), "a different four-byte file cannot inherit the picture");
        keep_picture(&t, &told(4, true));
        assert!(!was.exists());
        assert!(t.for_clip(&real).unwrap().is_some());
    }

    #[test]
    fn a_clip_is_a_known_original_only_as_the_footage_list_read_it() {
        let d = crate::converter::testutil::tempdir().unwrap();
        let root = std::fs::canonicalize(d.path()).unwrap();
        let cat = crate::catalog::Catalog::open(&root.join("catalog.sqlite")).unwrap();
        let row = |rel: &str, codec: Option<&str>| (rel.to_string(), 10u64, 1.5f64, codec.map(String::from));
        cat.update_codecs("v1", &[row("TeslaCam/a.mp4", Some("h264")), row("TeslaCam/b.mp4", Some("h265")), row("TeslaCam/c.mp4", None)], &[]).unwrap();
        let known = known_originals(&cat, "v1", &root).unwrap();
        // (the job's folder may be one below the vehicle's: the clip's whole path counts)
        let clip = |rel: &str, size: u64, mtime: f64| known(&json!({ "sourcePath": root.join(rel), "sourceBytes": size, "mtimeMs": mtime }));
        assert!(clip("TeslaCam/a.mp4", 10, 1.5));
        assert!(!clip("TeslaCam/a.mp4", 11, 1.5) && !clip("TeslaCam/a.mp4", 10, 2.0), "changed since");
        assert!(!clip("TeslaCam/b.mp4", 10, 1.5) && !clip("TeslaCam/c.mp4", 10, 1.5) && !clip("TeslaCam/d.mp4", 10, 1.5));
        assert!(known_originals(&cat, "v1", &root.join("gone")).is_none(), "every header is read then");
        rusqlite::Connection::open(root.join("catalog.sqlite")).unwrap().execute("DROP TABLE clip_codecs", []).unwrap();
        assert!(known_originals(&cat, "v1", &root).is_none());
    }
}

#[cfg(test)]
mod event_queue_tests {
    use super::*;

    #[test]
    fn a_page_that_stops_reading_is_closed_not_buffered_forever() {
        let (q, mut rx) = EventQueue::new(10);
        assert!(q.push("12345"));
        assert!(q.push("12345"));
        assert!(!q.push("x"), "over the limit: closed");
        assert!(!q.push(""), "stays closed");
        assert_eq!(rx.try_recv().unwrap(), "12345");
        assert_eq!(rx.try_recv().unwrap(), "12345");
        assert!(matches!(rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)), "the stream ends after what was queued");
    }

    #[test]
    fn a_closed_queue_ends_the_stream() {
        let (q, mut rx) = EventQueue::new(10);
        assert!(q.push("1"));
        q.close();
        assert!(!q.push("2"));
        assert_eq!(rx.try_recv().unwrap(), "1");
        assert!(matches!(rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)));
    }

    #[test]
    fn a_page_that_keeps_reading_keeps_its_stream() {
        let (q, mut rx) = EventQueue::new(10);
        for _ in 0..100 {
            assert!(q.push("12345678"));
            let t = rx.try_recv().unwrap();
            q.taken(t.len());
        }
        drop(rx);
        assert!(!q.push("1"), "the page went: closed");
    }
}

/// One live-update stream gzipped, each update flushed so it arrives at once. A big job's update
/// is a list of 256 clips much alike (about 100 KB), which this makes small.
struct Zipped(Option<flate2::write::GzEncoder<Vec<u8>>>);

impl Zipped {
    fn new(on: bool) -> Zipped {
        Zipped(on.then(|| flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(4))))
    }

    /// one update as sent
    fn update(&mut self, text: String) -> std::io::Result<Vec<u8>> {
        use std::io::Write;
        let Some(z) = &mut self.0 else { return Ok(text.into_bytes()) };
        z.write_all(text.as_bytes())?;
        z.flush()?;
        Ok(std::mem::take(z.get_mut()))
    }

    /// what is left to send once there are no more updates
    fn end(&mut self) -> Option<Vec<u8>> {
        self.0.take().and_then(|z| z.finish().ok())
    }
}

/// GET /api/converter/events?client=<id>: the live updates (Server-Sent Events). They end at a
/// ping once the session is over, or its account is an admin no longer (or is one now: the page
/// reconnects as what it is).
pub async fn events(srv: Arc<Server>, a: ApiRaw) -> Res {
    let accept = a.ctx.accept_encoding().to_string();
    let Some(conv) = srv.converter().cloned() else {
        return match srv.converter_failure() {
            Some(message) => send_json(503, &json!({ "error": message, "code": "CONVERTER_FAILED", "message": message }), &accept),
            None => error_json(503, "Converter is starting", None, &accept),
        };
    };
    let Some(check) = a.check else { return error_json(401, "Sign in first.", None, &accept) };
    let admin = {
        let c = check.clone();
        tokio::task::spawn_blocking(move || c.admin_here()).await.unwrap_or(None)
    };
    let owner = check.owner();
    {
        let mut open = conv.streams.lock().unwrap();
        if open.len() >= MAX_STREAMS || !has_room(open.iter(), &owner) {
            return error_json(503, "Too many open connections.", None, &accept);
        }
        open.push(owner.clone());
    }
    let client: String = a.ctx.query.get("client").map(|c| c.encode_utf16().take(64).collect::<Vec<u16>>()).map(|u| String::from_utf16_lossy(&u)).unwrap_or_default();
    let (queue, rx) = EventQueue::new(MAX_QUEUED_BYTES);
    queue.push("event: hello\ndata: {}\n\n");
    let q = queue.clone();
    let end = queue.clone();
    let still = move || {
        // (a database that cannot be read ends no stream)
        let same = admin.is_none() || check.admin_here().is_none_or(|now| admin == Some(now));
        let on = same && check.still_on();
        if !on {
            end.close();
        }
        on
    };
    let alive = conv.bridge.attach_events(&client, Box::new(move |text: &str| q.push(text)), Box::new(still));
    let guard = Stream { conv, client, alive, owner };
    // (the stream ends when the page goes: the receiver is dropped, the bridge forgets the client;
    // or when the page stops reading: the queue overflows, closes, and the page reconnects)
    let gzip = accept.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "gzip");
    let body = futures_util::stream::unfold((rx, queue, guard, Zipped::new(gzip)), |(mut rx, queue, guard, mut zipped)| async move {
        let sent = match rx.recv().await {
            Some(text) => {
                queue.taken(text.len());
                zipped.update(text)
            }
            None => Ok(zipped.end()?),
        };
        Some((sent.map(bytes::Bytes::from), (rx, queue, guard, zipped)))
    });
    let mut r = axum::http::Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-store")
        .header("x-accel-buffering", "no");
    if gzip {
        r = r.header("content-encoding", "gzip").header("vary", "Accept-Encoding");
    }
    r.body(Body::from_stream(body)).unwrap()
}

#[cfg(test)]
mod zipped_tests {
    use super::*;

    #[test]
    fn every_update_is_whole_as_it_is_sent_and_the_same_again_is_small() {
        use std::io::Read;
        let clips: String = (0..256).map(|n| format!("{{\"id\":\"item-{n:06}\",\"mtimeMs\":{}}}", n * 7919)).collect();
        let text = |n: usize| format!("event: converter:progress\ndata: {n} {clips}\n\n");
        let mut z = Zipped::new(true);
        let mut sent = Vec::new();
        let mut want = String::new();
        for n in 0..3 {
            let part = z.update(text(n)).unwrap();
            assert!(n == 0 || part.len() < text(n).len() / 10, "{} bytes", part.len());
            sent.extend(part);
            want.push_str(&text(n));
            // (all of it can be read now, the stream not ended)
            let mut got = vec![0; want.len()];
            flate2::read::GzDecoder::new(&sent[..]).read_exact(&mut got).unwrap();
            assert_eq!(String::from_utf8(got).unwrap(), want);
        }
        sent.extend(z.end().unwrap());
        assert!(z.end().is_none());
        let mut got = String::new();
        flate2::read::GzDecoder::new(&sent[..]).read_to_string(&mut got).unwrap();
        assert_eq!(got, want);
        let mut plain = Zipped::new(false);
        assert_eq!(plain.update(text(1)).unwrap(), text(1).into_bytes());
        assert!(plain.end().is_none());
    }
}

#[cfg(test)]
mod pace_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    fn until(done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("not within 10 s");
    }

    #[test]
    fn many_converted_clips_are_told_at_once_and_once_more_at_the_end() {
        let told = Arc::new(AtomicUsize::new(0));
        let every = Duration::from_millis(1500);
        let p = Paced::new(every);
        let clip = || {
            let told = told.clone();
            p.tell(move || {
                told.fetch_add(1, SeqCst);
            });
        };
        (0..100).for_each(|_| clip());
        assert_eq!(told.load(SeqCst), 1, "the first at once");
        until(|| told.load(SeqCst) == 2);
        std::thread::sleep(every + Duration::from_millis(100));
        assert_eq!(told.load(SeqCst), 2, "the others together");
        clip();
        assert_eq!(told.load(SeqCst), 3, "after a quiet time at once");
    }

    #[test]
    fn a_running_jobs_line_is_written_seldom_its_pause_at_once_and_never_after_its_end() {
        let every = Duration::from_millis(1500);
        let lines = RowLines::new(every);
        let turn: JobRev = Default::default();
        let written = Arc::new(Mutex::new(Vec::<String>::new()));
        let keeps = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let show = |line: &str, rest: &str, failed: u64| {
            let (w, k) = (written.clone(), keeps.clone());
            let _held = turn.lock().unwrap();
            let line = ActivityLine { detail: line.to_string(), result: json!({"detail":line}) };
            lines.show(1, line, rest, failed, turn.clone(), move |l| {
                assert_eq!(l.result["detail"], l.detail);
                w.lock().unwrap().push(l.detail.clone());
                k.load(SeqCst)
            });
        };
        let all = || written.lock().unwrap().clone();
        for n in 0..100 {
            show(&format!("step {n}"), "", 0);
        }
        assert_eq!(all(), ["step 0"]);
        until(|| all().len() == 2);
        assert_eq!(all()[1], "step 99", "the newest line");
        // into a pause, out of it, and another failed clip: at once
        show("paused", "paused", 0);
        show("on", "", 0);
        show("one failed", "", 1);
        assert_eq!(all()[2..], ["paused", "on", "one failed"]);
        // a line that waits when the job ends is not written
        show("late", "", 1);
        lines.forget(1);
        std::thread::sleep(every + Duration::from_millis(200));
        assert_eq!(all().len(), 5);
        // one that was not kept is written again
        keeps.store(false, SeqCst);
        show("a", "", 0);
        keeps.store(true, SeqCst);
        show("a", "", 0);
        assert_eq!(all()[5..], ["a", "a"]);
    }
}

/// Off-peak only: whether power is cheapest now. Rates that cannot be read are not "cheap now", so
/// automatic conversion waits; said once until they can be read (the scheduler asks every 30 s).
fn cheap_now(db: Arc<crate::core::db::Db>, log: crate::core::log::Scope) -> Arc<dyn Fn(i64) -> Option<bool> + Send + Sync> {
    let unread = crate::core::db::LogOnce::default();
    Arc::new(move |ms: i64| {
        let p = db.get("power");
        if let (true, Err(e)) = (unread.first("power", p.is_err()), &p) {
            log.warn(format!("Automatic conversion waits: the power rates could not be read: {e}"));
        }
        match p {
            Ok(p) => crate::ops::power::is_cheapest(&p.unwrap_or(Value::Null), ms),
            Err(_) => Some(false),
        }
    })
}

#[cfg(test)]
mod cheap_now_tests {
    use super::*;

    #[test]
    fn only_a_job_that_replaces_the_originals_frees_space() {
        let job = |mode: &str| json!({ "config": { "outputMode": mode }, "progressClips": 3, "counters": { "savedBytes": 900 } });
        assert_eq!(freed(&job("replace")), (3.0, 900.0));
        assert_eq!(freed(&job("separate")), (0.0, 0.0), "the originals stay on the share");
        assert!(saved_words(&job("replace")).ends_with(" saved"));
        assert!(saved_words(&job("separate")).starts_with(" · copies ") && !saved_words(&job("separate")).contains("saved"));
        assert_eq!(saved_words(&json!({ "counters": { "savedBytes": 0 } })), "");
    }

    #[test]
    fn a_vehicles_automatic_jobs_share_one_warning_until_their_clips_converted() {
        let db = crate::core::db::Db::memory().unwrap();
        let clip = |rel: &str, failed: bool| (rel.to_string(), failed);
        let open = |key: &str| crate::ops::store::open_level(&db.conn(), key).unwrap().is_some();
        // the same clip fails in two jobs: one open row
        for _ in 0..2 {
            assert_eq!(keep_failures(&db, "car", vec![clip("a", true), clip("b", false)]).unwrap(), (1, false));
            db.notify(&failed_note(Some("car".into()), 1, auto_failed_key("car"))).unwrap();
        }
        assert_eq!(crate::ops::store::open_keys(&db.conn(), "conversion-failed:").unwrap(), vec!["conversion-failed:auto:car"]);
        // a job without it does not end the warning, one that converts it does
        assert_eq!(keep_failures(&db, "car", vec![clip("c", false)]).unwrap(), (1, false));
        assert_eq!(keep_failures(&db, "two", vec![clip("a", false)]).unwrap(), (0, false), "another vehicle's clip");
        assert_eq!(keep_failures(&db, "car", vec![clip("a", false)]).unwrap(), (0, true));
        // dismissed by the owner: the next one starts over
        assert_eq!(keep_failures(&db, "car", vec![clip("d", true)]).unwrap(), (1, false));
        db.resolve(&auto_failed_key("car")).unwrap();
        assert!(!open("conversion-failed:auto:car"));
        assert_eq!(keep_failures(&db, "car", vec![clip("e", true)]).unwrap(), (1, false));
        assert_eq!(still_failed(vec!["a".into(), "b".into()], vec![clip("b", false), clip("c", true)]), vec!["a", "c"]);
    }

    #[test]
    fn a_long_pause_is_told_once_also_over_a_restart_and_is_over_when_the_job_runs() {
        let db = Arc::new(crate::core::db::Db::memory().unwrap());
        let make = || crate::core::activity::Notifications::new(db.clone(), crate::core::events::Hub::new(), None);
        let notes = make();
        let car = |root: &str| (root == "/cars/a").then(|| ("car".to_string(), "Model 3".to_string()));
        let at = |since: i64, due: bool| vec![json!({ "jobId": "j", "sourceRoot": "/cars/a", "since": since, "due": due, "why": "devices", "code": null })];
        let rows = |open: bool| notes.list(open, 200, None).unwrap();
        tell_paused(&db, &notes, &at(5, false), &car).unwrap();
        assert!(rows(false).is_empty(), "not a day yet");
        // the kind turned off: nothing, until it is turned on
        db.set("notify-muted", &json!(["conversion"])).unwrap();
        tell_paused(&db, &notes, &at(5, true), &car).unwrap();
        assert!(rows(false).is_empty());
        db.set("notify-muted", &json!([])).unwrap();
        tell_paused(&db, &notes, &at(5, true), &car).unwrap();
        let one = rows(true);
        assert_eq!((one.len(), &one[0]["title"], &one[0]["vehicleId"]), (1, &json!("Model 3: automatic conversion has been paused for a day"), &json!("car")));
        assert!(one[0]["message"].as_str().unwrap().starts_with("None of the devices chosen for it is available."));
        // dismissed, held for the hours meanwhile, and after a restart: the same pause is not told again
        notes.dismiss(one[0]["id"].as_i64().unwrap()).unwrap();
        tell_paused(&db, &make(), &at(5, false), &car).unwrap();
        tell_paused(&db, &make(), &at(5, true), &car).unwrap();
        assert_eq!((rows(true).len(), rows(false).len()), (0, 1));
        // it ran and was paused again: a new one, which is over once it runs
        tell_paused(&db, &notes, &at(9, true), &car).unwrap();
        assert_eq!(rows(true).len(), 1);
        tell_paused(&db, &notes, &[], &car).unwrap();
        assert!(rows(true).is_empty());
        assert_eq!(db.get(PAUSED_TOLD).unwrap(), Some(json!({})));
        assert!(paused_words("resume-failed", Some("ENOSPC")).contains("(ENOSPC)"));
    }

    #[test]
    fn a_finished_row_of_an_earlier_version_is_put_right() {
        let db = crate::core::db::Db::memory().unwrap();
        let id = db.start_job(&NewJob { kind: "conversion".into(), title: "Convert".into(), external_id: Some("converter:1".into()), ..Default::default() }).unwrap();
        let mut job = json!({ "config": { "outputMode": "replace" }, "counters": { "savedBytes": 900 }, "pausedMs": 5000 });
        let was = format!("3 converted, 0 skipped, 0 failed{}", saved_words(&job));
        db.update_job(id, &JobUpdate { status: Some("done".into()), detail: Some(was), finished: true, ..Default::default() }).unwrap();
        // (a run of a minute)
        let row = || {
            let r = db.job_by_external("converter:1").unwrap().unwrap();
            crate::core::db::Job { started_at: r.finished_at.unwrap() - 60_000, ..r }
        };
        assert_eq!(row_corrections(&row(), &job), (None, Some(5000)), "its words are right");
        job["config"]["outputMode"] = json!("separate");
        let (detail, _) = row_corrections(&row(), &job);
        assert_eq!(detail.clone().unwrap(), format!("3 converted, 0 skipped, 0 failed{}", saved_words(&job)));
        db.update_job(id, &JobUpdate { detail, ..Default::default() }).unwrap();
        db.set_job_idle(id, 5000).unwrap();
        assert_eq!(row_corrections(&row(), &job), (None, None), "once");
        // a row made for a retry days later: none of the days before it are its own
        job["pausedMs"] = json!(3 * 86_400_000i64);
        assert_eq!(row_corrections(&row(), &job), (None, Some(0)));
    }

    #[test]
    fn a_vehicles_moved_folder_is_handed_on_once_and_never_one_another_vehicle_uses() {
        let car = |id: &str, root: &str, folder: Option<&str>| FolderNow { id: id.into(), key: root.into(), root: root.into(), folder: folder.map(String::from) };
        let said = std::cell::RefCell::new(Vec::new());
        let go = |a: &str, b: &str| {
            said.borrow_mut().push(format!("{a} > {b}"));
            true
        };
        let first = moved_folders(&json!({}), &[car("a", "/footage/car", Some("/footage/car/TeslaCam"))], &go);
        assert_eq!(first, json!({ "a": { "key": "/footage/car", "folder": "/footage/car/TeslaCam" } }));
        assert!(said.borrow().is_empty(), "nothing is known of an earlier folder");
        // not readable yet: kept for later
        assert_eq!(moved_folders(&first, &[car("a", "/footage/tesla", None)], &go), first);
        let to = car("a", "/footage/tesla", Some("/footage/tesla"));
        assert_eq!(moved_folders(&first, std::slice::from_ref(&to), &|_: &str, _: &str| false), first, "not dealt with: again later");
        let next = moved_folders(&first, std::slice::from_ref(&to), &go);
        assert_eq!(said.borrow().as_slice(), ["/footage/car/TeslaCam > /footage/tesla"]);
        assert_eq!(next["a"]["folder"], "/footage/tesla");
        moved_folders(&first, &[to, car("b", "/footage/car", None)], &go);
        assert_eq!(said.borrow().len(), 1, "the old folder is another vehicle's now");
    }

    #[test]
    fn rates_that_cannot_be_read_are_not_cheap_and_are_said_once_until_they_can() {
        let db = Arc::new(crate::core::db::Db::memory().unwrap());
        let logger = crate::core::log::Logger::with("info", 100, true, None, 1);
        let cheap = cheap_now(db.clone(), logger.scope("converter"));
        let said = || logger.recent(100.0, "warn").iter().filter(|e| e.message.starts_with("Automatic conversion waits")).count();
        db.conn().execute_batch("CREATE TABLE gone (x); ALTER TABLE settings RENAME TO settings_kept; CREATE VIEW settings AS SELECT * FROM gone; DROP TABLE gone;").unwrap();
        assert_eq!((cheap(0), cheap(30_000)), (Some(false), Some(false)), "it waits");
        assert_eq!(said(), 1, "once, not every tick");
        db.conn().execute_batch("DROP VIEW settings; ALTER TABLE settings_kept RENAME TO settings;").unwrap();
        cheap(60_000);
        db.conn().execute_batch("CREATE TABLE gone (x); ALTER TABLE settings RENAME TO settings_kept; CREATE VIEW settings AS SELECT * FROM gone; DROP TABLE gone;").unwrap();
        cheap(90_000);
        assert_eq!(said(), 2, "again after it could be read");
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;
    use crate::converter::say;
    use crate::core::log::Logger;

    #[test]
    fn the_converters_messages_are_in_the_log_at_their_level() {
        let logger = Logger::with("info", 100, true, None, 1);
        let s = say::Say::new();
        s.connect(to_logger(logger.scope("converter")));
        let now = std::time::Instant::now();
        assert!(s.hand_on(say::Level::Warn, say::Kind::Every, "[CONVERTER] a clip failed", now));
        assert!(s.hand_on(say::Level::Info, say::Kind::Every, "[CONVERTER] tidied", now));
        let lines: Vec<String> = logger.recent(100.0, "debug").iter().map(|e| format!("{} [{}] {}", e.level, e.scope, e.message)).collect();
        assert_eq!(lines, ["warn [converter] a clip failed", "info [converter] tidied"]);
    }

    #[test]
    fn what_is_said_while_the_converter_opens_and_starts_is_in_the_log_once() {
        let logger = Logger::with("info", 1000, true, None, 1);
        say::connect(to_logger(logger.scope("converter")));
        let d = crate::converter::testutil::tempdir().unwrap();
        let (data, temp) = (d.path().join("data"), d.path().join("temp"));
        // a job whose file cannot be read (a folder stands where it is)
        let id = format!("job-unreadable-{}", std::process::id());
        std::fs::create_dir_all(data.join("converter-jobs").join(&id).join("job.json")).unwrap();
        std::fs::create_dir_all(&temp).unwrap();
        let mut o = RuntimeOptions::new(data, temp, "ffmpeg", "ffprobe");
        o.auto_timer = false;
        let c = Converter::open(o).unwrap();
        c.start().unwrap();
        // (listed more than once by now)
        let _ = c.service.list_summaries();
        let said: Vec<_> = logger.recent(1000.0, "debug").into_iter().filter(|e| e.message.contains(&id)).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!((said[0].level.as_str(), said[0].scope.as_str()), ("warn", "converter"));
        assert!(said[0].message.starts_with("Skipped job "), "{}", said[0].message);
        c.shutdown();
    }
}

#[cfg(test)]
mod snapshot_order_tests {
    use super::*;

    #[test]
    fn an_older_snapshot_delivered_late_is_dropped() {
        let (mut j, mut other) = (None, None);
        let snap = |r: i64| json!({ "id": "j", "state": if r < 9 { "verifying" } else { "completed" }, "revision": r });
        assert!(take_newer(&mut j, &snap(8), true));
        assert!(take_newer(&mut j, &snap(9), true), "the job's end");
        assert!(!take_newer(&mut j, &snap(8), true), "the delayed 'verifying' after the end: it would reopen the row");
        assert!(take_newer(&mut j, &snap(9), true), "the same revision again");
        assert!(!take_newer(&mut j, &snap(9), false), "a startup summary must not erase live clip reasons");
        assert!(!take_newer(&mut j, &snap(8), false), "a late startup listing must not reopen a terminal job");
        assert!(take_newer(&mut j, &snap(10), true), "a retry runs it again");
        assert!(take_newer(&mut other, &snap(1), true), "each job by itself");
        assert!(take_newer(&mut j, &json!({ "id": "j" }), true), "no revision: taken as before");
    }

    #[test]
    fn each_job_has_its_own_snapshot_lock() {
        let revs: Mutex<HashMap<String, JobRev>> = Mutex::new(HashMap::new());
        let get = |id: &str| job_rev(&revs, id);
        let a = get("a");
        let _held = a.lock().unwrap();
        // (job a's snapshot is being mirrored: job b's is not held up, and a is the same lock again)
        assert!(get("b").try_lock().is_ok(), "another job's lock is free");
        assert!(get("a").try_lock().is_err(), "the same job's lock");
    }
}

#[cfg(test)]
mod slim_tests {
    //! A live snapshot is slimmed from its Snap as slim did from the whole snapshot.
    use super::*;
    use crate::converter::service::{snap_tests as jobs, Snap};

    #[test]
    fn the_clips_in_hand_are_those_the_whole_job_shows() {
        let snap = Snap::of(&jobs::job("in-hand", 300));
        let full = snap.to_value();
        let want: Vec<String> = full["items"].as_array().unwrap().iter().filter(|i| i["state"] == "processing").map(|i| format!("/footage/TeslaCam/{}", i["relativePath"].as_str().unwrap())).collect();
        assert_eq!(want.len(), 1);
        assert_eq!(in_hand(&snap), want);
    }

    fn reference_slim(s: &Value) -> Value {
        let mut out = s.clone();
        if s["items"].as_array().is_some_and(|a| !a.is_empty()) {
            let (converted, skipped, failed) = counts(s);
            let (clips, _) = job_progress(s);
            out["items"] = json!([]);
            out["itemCounts"] = json!({ "converted": converted, "skipped": skipped, "failed": failed });
            out["progressClips"] = json!(clips);
            let result = activity_result(s, &Value::Null, None);
            for k in ["itemKeptCounts", "itemFolderWaitCount"] {
                if let Some(v) = result.get(k) { out[k] = v.clone(); }
            }
        }
        out
    }

    #[test]
    fn run_summary_live_snap_carries_kept_and_waiting_reasons_into_activity() {
        let mut job = jobs::job("kept-and-waiting", 600).to_value();
        // Include a copied original and source defects late in the job.
        job["items"][280]["resultCode"] = json!("no-savings");
        job["items"][289]["resultCode"] = json!("source-missing-reference-frames");
        job["items"][303]["resultCode"] = json!("source-mixed-video-settings");
        job["items"][331]["resultCode"] = json!("source-unfinished-file");
        let m = crate::converter::jobstore::normalize_manifest(&job).unwrap();
        let full = jobs::reference_public_snapshot(&m);
        let want = activity_result(&full, &Value::Null, None);
        for code in ["no-savings", "source-missing-reference-frames", "source-mixed-video-settings", "source-unfinished-file"] {
            assert_eq!(want["itemKeptCounts"][code], 1, "{code}");
        }
        assert!(want["itemKeptCounts"]["too-short"].as_u64().unwrap() > 0);
        assert!(want["itemFolderWaitCount"].as_u64().unwrap() > 0);
        let snap = slim_snap(&Snap::of(&m));
        assert_eq!(snap["items"], json!([]));
        assert_eq!(activity_result(&snap, &Value::Null, None), want);
        assert_eq!(slim(&full), snap);
        assert_eq!(slim(&snap), snap);
    }

    #[test]
    fn slim_keeps_what_it_kept() {
        for n in [0, 3, 300] {
            let m = jobs::job(&format!("slim-{n}"), n);
            let full = jobs::reference_public_snapshot(&m);
            let want = reference_slim(&full);
            let text = serde_json::to_string(&want).unwrap();
            assert_eq!(serde_json::to_string(&slim(&full)).unwrap(), text, "{n} clips");
            let snap = Snap::of(&m);
            // (each clip's tally, found when it was made, counts as its fields do)
            assert_eq!(snap.clip_tally(), clip_counts((0..snap.len()).map(|k| snap.clip(k).value()).collect::<Vec<_>>().iter()), "{n} clips");
            let from_snap = slim_snap(&snap);
            assert_eq!(serde_json::to_string(&from_snap).unwrap(), text, "{n} clips");
            // what on_snapshot reads of a live snapshot is the same slimmed
            assert_eq!(job_progress(&from_snap), job_progress(&full));
            assert_eq!(counts(&from_snap), counts(&full));
            assert_eq!(serde_json::to_string(&slim(&from_snap)).unwrap(), text);
        }
        for odd in [json!(null), json!({ "items": 3 }), json!({ "items": [], "itemCounts": { "converted": 2 }, "progressClips": 7 }), json!({ "a": 1, "items": [{ "kind": "video", "state": "completed" }], "b": 2, "itemCounts": 1 })] {
            assert_eq!(serde_json::to_string(&slim(&odd)).unwrap(), serde_json::to_string(&reference_slim(&odd)).unwrap());
        }
    }
}
