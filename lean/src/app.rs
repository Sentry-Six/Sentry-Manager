//! The server's state: vehicles, the catalog, what the last scan of each
//! found, and the background work after a scan (codecs, speed index).

use crate::catalog::Catalog;
use crate::inventory::{self, Codecs, Recording};
use crate::jobs::{par_each, Jobs, Priority};
use crate::scanner::{self, FileEntry, FileList};
use crate::thumbnails::Thumbnails;
use crate::footage::ctx::{Ctx, Fail, Level, Res};
use crate::footage::vehicles::Vehicles;
use crate::{footage, mp4};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// Clip codec reads at once without a running viewer (inventory.js limiter(this.codecChecks || 8)); scan threads (scanner.js concurrency 16).
const PROBE_THREADS: usize = 8;
const SCAN_THREADS: usize = 16;
/// Every sixth background rescan looks at every file (inventory.js).
const LIGHT_SCANS: u32 = 5;

// (vehicles live in the footage area now: footage/vehicles.rs)
pub use crate::footage::vehicles::Vehicle;

static GENERATIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether a regular file is at `rel` under `root`, looked at without following any symlink on
/// the way (as the scan, which skips them): Ok(false) when it is not there (NotFound), is not a
/// file, or is reached through a symlink; Err when a part of the way cannot be looked at.
fn file_at(root: &Path, rel: &str) -> std::io::Result<bool> {
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    let mut p = root.to_path_buf();
    for (i, part) in parts.iter().enumerate() {
        p.push(part);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if i + 1 == parts.len() => return Ok(m.is_file()),
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

/// The mounts at and below a footage folder (share::mounts_at_and_below) by the folder of their
/// point under it ("" for the one holding it), deepest first.
struct Mounts(Vec<(String, String, String)>);

impl Mounts {
    /// None: a mount table share::mounts_at_and_below does not read.
    fn of(table: &str, root: &Path) -> Option<Mounts> {
        let r = root.to_string_lossy();
        let mut at: Vec<(String, String, String)> = footage::share::mounts_at_and_below(table, &r)?
            .into_iter()
            .map(|(point, what)| {
                let folder = point.strip_prefix(&*r).unwrap_or("").trim_start_matches('/').to_string();
                let below = format!("{folder}/");
                (folder, below, what)
            })
            .collect();
        at.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        Some(Mounts(at))
    }

    /// The mount holding `rel` (a file or a folder): (the folder of its point, what it is).
    fn holding(&self, rel: &str) -> Option<(&str, &str)> {
        self.0.iter().find(|(folder, below, _)| folder.is_empty() || rel == folder || rel.starts_with(below.as_str())).map(|(f, _, w)| (f.as_str(), w.as_str()))
    }

    /// The mount at `folder` ("" the one holding the footage folder).
    fn at(&self, folder: &str) -> Option<&str> {
        self.0.iter().find(|(f, _, _)| f == folder).map(|(_, _, w)| w.as_str())
    }
}

/// The noted mount folders (drive_gone; "" the footage folder's own) footage is found on: each
/// file counts for the deepest one above it only.
fn noted_on<'a, 'f>(ats: &'a [String], files: impl Iterator<Item = &'f FileEntry>) -> HashSet<&'a str> {
    files
        .filter_map(|f| ats.iter().filter(|at| at.is_empty() || f.rel.strip_prefix(at.as_str()).is_some_and(|r| r.starts_with('/'))).max_by_key(|at| at.len()))
        .map(String::as_str)
        .collect()
}

/// A vehicle id as slug() makes them: safe as the name of a file or folder of its own.
fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// The files that are `beside` (paths in lower case: Vehicles::protected_beside) count as protected too.
fn protect_beside(protected: &mut HashSet<String>, beside: &HashSet<String>, files: &[FileEntry]) {
    if !beside.is_empty() {
        protected.extend(files.iter().filter(|f| beside.contains(&f.rel.to_lowercase())).map(|f| f.rel.to_string()));
    }
}

fn next_generation() -> u64 {
    GENERATIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// Tells the open pages of the end of a scan, however it ends: they show it as "scanning".
struct ScanEnds(Arc<dyn Ctx>);

impl Drop for ScanEnds {
    fn drop(&mut self) {
        self.0.announce("vehicles");
    }
}

#[derive(Default, Clone)]
pub struct VehicleState {
    pub recordings: Arc<Vec<Recording>>,
    /// new whenever `recordings` is replaced; never reused (an Arc's address can be)
    pub generation: u64,
    pub codecs: Arc<Codecs>,
    pub files: usize,
    pub scanned_at: Option<f64>,
    pub scanning: bool,
    pub last_error: Option<String>,
    /// the last scan could not see the footage at all (its folder unreadable, its drive gone)
    pub unseen: bool,
    /// whether a scan has finished (Node: inventory.get(id).files)
    pub scanned: bool,
    pub light_scans: u32,
    pub error_count: usize,
    /// every file of the last scan, in the scan's order (inventory.js entry.files)
    pub file_list: Arc<FileList>,
    pub dirs: Arc<HashMap<String, f64>>,
    pub started_at: f64,
    /// the footage source the scan read (Vehicle::source_key): what is known of another one is
    /// not carried over
    pub root: String,
    /// files the scan could not read, kept as the scan before saw them
    pub kept: usize,
}

pub struct App {
    pub vehicles: Arc<Vehicles>,
    /// what the footage area needs from core (footage/ctx.rs)
    pub core: Arc<dyn Ctx>,
    /// the footage area's own state (Recycle Bin locks, footage checks, scans running)
    pub footage: footage::State,
    pub catalog: Catalog,
    pub jobs: Arc<Jobs>,
    pub state: RwLock<HashMap<String, VehicleState>>,
    pub app_root: PathBuf,
    pub thumbnails: Thumbnails,
}

/// A vehicle's name as vehicles.js normalizeVehicle keeps it: `String(name).trim().slice(0, 60)`
/// (JavaScript's white space, 60 UTF-16 units); None when nothing is left (Node refuses it).
/// (A cut through a character outside the BMP leaves half of it in Node; here it is left out.)
pub fn vehicle_name(raw: &str) -> Option<String> {
    let js_space = |c: char| matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}');
    let mut units = 0;
    let name: String = raw.trim_matches(js_space).chars().take_while(|c| {
        units += c.len_utf16();
        units <= 60
    }).collect();
    (!name.is_empty()).then_some(name)
}

/// vehicles.js slug:`String(name || 'vehicle').toLowerCase().normalize('NFKD')`, every run
/// of other characters than a-z and 0-9 one dash, no dash at either end, at most 40
/// characters (a cut can end on a dash, as in Node), else "vehicle". The NFKD step splits
/// an accented letter into its base letter and the accent, so é gives e.
pub fn slug(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let name = if name.is_empty() { "vehicle" } else { name };
    let mut out = String::new();
    let mut dash = false;
    for c in name.to_lowercase().nfkd() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c);
        } else {
            dash = true;
        }
    }
    let s: String = out.chars().take(40).collect();
    if s.is_empty() { "vehicle".into() } else { s }
}

/// The shallowest folder at most three levels down with clip folders in it, preferring
/// one called TeslaCam (vehicles.js findClipRoot); else None.
pub fn find_clip_root(root: &Path) -> Option<PathBuf> {
    let mut level = vec![root.to_path_buf()];
    let mut read = 0;
    for _ in 0..=3 {
        if level.is_empty() {
            break;
        }
        let mut hits: Vec<PathBuf> = Vec::new();
        let mut next: Vec<PathBuf> = Vec::new();
        for dir in &level {
            read += 1;
            if read > 200 {
                return None;
            }
            let Ok(list) = std::fs::read_dir(dir) else { continue };
            let entries: Vec<(String, bool)> = list.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().is_ok_and(|t| t.is_dir()))).collect();
            if entries.iter().any(|(n, d)| *d && matches!(n.to_lowercase().as_str(), "recentclips" | "sentryclips" | "savedclips")) {
                hits.push(dir.clone());
            } else {
                for (n, d) in &entries {
                    if *d && !footage::should_skip_dir(n) {
                        next.push(dir.join(n));
                    }
                }
            }
        }
        if !hits.is_empty() {
            if let Some(t) = hits.iter().find(|d| d.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("teslacam"))) {
                return Some(t.clone());
            }
            hits.sort();
            return hits.into_iter().next();
        }
        next.sort();
        level = next;
    }
    None
}

impl App {
    /// `thumbnails`: made from clips with ffmpeg, cached in DATA_PATH/thumbnails.
    pub fn new(vehicles: Arc<Vehicles>, core: Arc<dyn Ctx>, catalog: Catalog, app_root: PathBuf, thumbnails: Thumbnails) -> Arc<App> {
        Arc::new(App {
            vehicles,
            core,
            footage: footage::State::default(),
            catalog,
            jobs: Jobs::start(0),
            state: RwLock::new(HashMap::new()),
            app_root,
            thumbnails,
        })
    }

    pub fn vehicle(&self, id: &str) -> Option<Vehicle> {
        self.vehicles.get(id)
    }

    pub fn state_of(&self, id: &str) -> Option<VehicleState> {
        self.state.read().unwrap().get(id).cloned()
    }

    /// vehicles.js studioRoot (kept a minute)
    pub fn studio_root(&self, v: &Vehicle) -> PathBuf {
        self.vehicles.studio_root(v)
    }

    /// Queue a scan of a vehicle (light: reuse unchanged folders). Returns whether it was queued.
    pub fn scan(self: &Arc<Self>, id: &str, light: bool) -> bool {
        let app = self.clone();
        let vid = id.to_string();
        self.jobs.submit(format!("scan:{id}"), Priority::High, move || {
            let _ = app.scan_now(&vid, light);
            app.core.announce("inventory");
        })
    }

    /// inventory.js scan, on this thread: a scan already running is waited for, not run twice.
    /// `light`: the background rescan (unchanged folders keep what they knew; every sixth is
    /// full); the first light scan after a start begins from the catalog's last scan of the
    /// same folder.
    pub fn scan_now(self: &Arc<Self>, vid: &str, light: bool) -> Res<VehicleState> {
        self.scan_with(vid, light, true)
    }

    /// scan_now after files were put back: a scan that began its walk before they were is no
    /// answer. A whole one that began after them is, so those put back during one walk share the
    /// next.
    pub fn scan_fresh(self: &Arc<Self>, vid: &str, light: bool) -> Res<VehicleState> {
        self.scan_with(vid, light, false)
    }

    fn scan_with(self: &Arc<Self>, vid: &str, light: bool, share_answer: bool) -> Res<VehicleState> {
        let v = self.vehicle(vid).ok_or_else(|| Fail::new(404, "No such vehicle."))?;
        if self.vehicles.share(vid).is_some_and(|s| !s.ready_for_scan()) {
            return Err(Fail::new(503, format!("{}: the share is not available.", v.name)));
        }
        let lock = self.footage.scan_lock(vid);
        let asked = lock.done.load(std::sync::atomic::Ordering::SeqCst);
        let put_back = lock.restores.load(std::sync::atomic::Ordering::SeqCst);
        let _one = lock.running.lock().unwrap();
        // (the vehicle as it is now: its footage source, and its share, may have changed while this waited)
        let v = self.vehicle(vid).ok_or_else(|| Fail::new(404, "No such vehicle."))?;
        if self.vehicles.share(vid).is_some_and(|s| !s.ready_for_scan()) {
            return Err(Fail::new(503, format!("{}: the share is not available.", v.name)));
        }
        let key = v.source_key();
        let fresh = lock.restores.load(std::sync::atomic::Ordering::SeqCst) == lock.walk_restores.load(std::sync::atomic::Ordering::SeqCst);
        if share_answer && fresh && lock.done.load(std::sync::atomic::Ordering::SeqCst) != asked {
            // (one finished while this waited: its answer is this one's, when it read this footage
            // source; one of a source the vehicle had before is not, and this one scans)
            let failed = lock.failed.lock().unwrap().clone();
            match failed {
                Some((r, f)) if r == key => return Err(f),
                Some(_) => {}
                None => {
                    if let Some(s) = self.state_of(vid).filter(|s| s.root == key) {
                        return Ok(s);
                    }
                }
            }
        }
        if !share_answer && lock.walk_restores.load(std::sync::atomic::Ordering::SeqCst) >= put_back {
            // (never the answer of a light scan: it may have skipped the folder a file went back to,
            // as the times of folders are coarse on some shares; nor of one that failed)
            let failed = lock.failed.lock().unwrap().is_some();
            if let Some(s) = self.state_of(vid).filter(|s| !failed && s.scanned && s.root == key && s.light_scans == 0) {
                return Ok(s);
            }
        }
        let prev = {
            let mut st = self.state.write().unwrap();
            let e = st.entry(vid.to_string()).or_default();
            e.scanning = true;
            e.clone()
        };
        self.core.announce("vehicles");
        let _ends = ScanEnds(self.core.clone());
        // (what is known of another footage source this vehicle had is not this one's)
        let same_source = prev.scanned && prev.root == key;
        let mut lights = prev.light_scans;
        let mut resumed = false;
        let previous = if light && same_source && lights < LIGHT_SCANS {
            Some(scanner::Previous { files: prev.file_list.clone(), dirs: (*prev.dirs).clone(), started_ms: None })
        } else if light && !same_source {
            let p = self.catalog.resume(vid, &key).unwrap_or_else(|e| {
                self.core.log("inventory", Level::Warn, &format!("Footage catalog not read: {e}"));
                None
            });
            if p.is_some() {
                lights = 0;
                resumed = true;
            }
            p
        } else {
            None
        };
        let reuse = previous.is_some();
        lock.moved.lock().unwrap().clear();
        lock.walking_from.store(lock.restores.load(std::sync::atomic::Ordering::SeqCst), std::sync::atomic::Ordering::SeqCst);
        let mut res = scanner::scan(&v.root, previous.as_ref(), SCAN_THREADS);
        // (the share Settings > Test connection has mounted for a moment is no footage of a
        // vehicle whose folder holds its mount point)
        if let Some(test) = self.test_mount(&v.root) {
            let below = format!("{test}/");
            res.files.retain(|f| !f.rel.starts_with(&below));
        }
        // a footage folder that cannot be listed says nothing about the footage: what was known stays
        if res.unread.root {
            return self.unseen(vid, &v.name, &key, &lock, &prev, format!("The footage folder could not be read ({}).", res.first_error()));
        }
        // (what the scan found; keep_unread adds after it what the last scan saw where this one
        // could not look)
        let n_found = res.files.len();
        let kept = if res.unread.is_empty() {
            0
        } else {
            let last = match previous {
                Some(p) => Ok(Some(p)),
                None if same_source => Ok(Some(scanner::Previous { files: prev.file_list.clone(), dirs: (*prev.dirs).clone(), started_ms: None })),
                None => self.catalog.previous_for(vid, &key),
            };
            match last {
                Ok(l) => l.map_or(0, |l| res.keep_unread(&l)),
                // (without it, what could not be read would be taken for gone)
                Err(e) => {
                    let msg = format!("Part of the footage could not be read ({}), and neither could the footage catalog ({e}): nothing changes until one of them can.", res.first_error());
                    return self.unseen(vid, &v.name, &key, &lock, &prev, msg);
                }
            }
        };
        // nor does a drive footage was on that is not mounted now (unplugged, or not mounted yet:
        // its mount point empty, or a folder made in its place)
        let (found, kept_files) = res.files.split_at(n_found);
        match self.drive_gone(vid, &key, &v.root, found, kept_files) {
            Ok(None) => {}
            Ok(Some(at)) => {
                let which = if at.is_empty() { "The drive the footage folder is on".to_string() } else { format!("The drive mounted at {at}") };
                let msg = format!("{which} is not mounted. If it is unplugged or not mounted yet, plug it in: what it held is kept until it is back. If it is gone for good, say so on the Footage page.");
                return self.unseen(vid, &v.name, &key, &lock, &prev, msg);
            }
            Err(e) => {
                let msg = format!("No footage was found, and the footage catalog could not be read ({e}): nothing changes until it can.");
                return self.unseen(vid, &v.name, &key, &lock, &prev, msg);
            }
        }
        let whole = res.unread.is_empty();
        let unread = (!whole).then(|| {
            let (dirs, n_files) = (res.unread.dirs.len(), res.unread.files.len());
            let msg = if kept > 0 {
                format!("{dirs} folders and {n_files} files could not be read ({}): {kept} files are kept as the last scan saw them.", res.first_error())
            } else {
                // (never seen before: nothing of them is shown, so which one it is)
                let (at, why) = res.errors.iter().min_by(|a, b| a.0.cmp(&b.0)).map_or(("", ""), |(at, e)| (at.as_str(), e.as_str()));
                format!("{dirs} folders and {n_files} files could not be read, so footage in them is not shown. The first: {at} ({why}).")
            };
            if prev.last_error.as_ref() != Some(&msg) {
                self.core.log("inventory", Level::Warn, &format!("{}: {msg}", v.name));
            }
            msg
        });
        let writing = lock.writing.lock().unwrap();
        // (the protected clips, which cleanup goes by: recordings that cannot be marked are not shown)
        let read = self.core.db().protected_set(vid).and_then(|own| Ok((own, self.vehicles.protected_beside(vid)?)));
        let (own, beside) = match read {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("The protected clips could not be read ({e}): nothing changes until they can.");
                return self.unseen(vid, &v.name, &key, &lock, &prev, msg);
            }
        };
        // (files the Recycle Bin moved in this source while this scan walked are not put back)
        let moved: HashSet<String> = std::mem::take(&mut *lock.moved.lock().unwrap()).into_iter().filter(|(s, _)| *s == key).map(|(_, r)| r).collect();
        if !moved.is_empty() {
            res.files.retain(|f| !moved.contains(f.rel.as_str()));
        }
        // (the mounts footage is on, and all mounts here, noted for the next scans)
        let found_on = self.footage_mounts(&v.root, &res.files);
        if let Err(e) = self.catalog.save_scan(vid, &key, &res) {
            self.core.log("inventory", Level::Warn, &format!("Footage catalog not updated: {e}"));
        }
        let (n_files, took, unchanged) = (res.files.len(), res.duration_ms, res.reused);
        let files = Arc::new(FileList::from(res.files));
        let (mut protected, shifted) = self.follow_protection(vid, &v.name, own, &files);
        protect_beside(&mut protected, &beside, &files);
        let mut recs = inventory::build_recordings(&files, vid);
        inventory::mark_protected(&mut recs, &protected);
        self.core.log("inventory", Level::Info, &format!("{}: {} recordings, {} files ({:.1}s{})", v.name, recs.len(), n_files, took / 1000.0,
            if reuse { format!(", {} unchanged{}", unchanged, if resumed { " since the last run" } else { "" }) } else { String::new() }));
        let probe = self.adopt_saved_codecs(vid, &v.name);
        let codecs = self.codec_map(vid, &files);
        let entry = VehicleState {
            recordings: Arc::new(recs),
            generation: next_generation(),
            codecs: Arc::new(codecs),
            files: files.len(),
            scanned_at: Some(res.scanned_at),
            scanning: false,
            last_error: unread,
            unseen: false,
            scanned: true,
            light_scans: if reuse { lights + 1 } else { 0 },
            error_count: res.errors.len(),
            file_list: files.clone(),
            dirs: Arc::new(res.dirs),
            started_at: res.started_at,
            root: key.clone(),
            kept,
        };
        self.state.write().unwrap().insert(vid.to_string(), entry.clone());
        if let Some((found, seen)) = found_on {
            self.note_mounts(vid, &key, found, seen);
        }
        drop(writing);
        // (after the write lock: a star being changed may wait for it)
        self.follow_stars(vid, &shifted);
        *lock.failed.lock().unwrap() = None;
        lock.walk_restores.store(lock.walking_from.load(std::sync::atomic::Ordering::SeqCst), std::sync::atomic::Ordering::SeqCst);
        lock.done.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let app = self.clone();
        let id = vid.to_string();
        if probe {
            self.jobs.submit(format!("codecs:{vid}"), Priority::Normal, move || app.probe_codecs(&id));
        }
        footage::integrity::resume(self, vid);
        // (the scan's earlier file list goes once the last answer made with it is out)
        crate::core::trim::soon();
        Ok(entry)
    }

    /// The protected clips `own`, with the new paths of those whose vehicle's folder was set a level
    /// up or down, or whose event folder was renamed (inventory::moved_protection): kept in the
    /// database under them too. The old ones stay: their files may only be away (a drive not
    /// mounted, with a copy of them still here). A new path is added once (followed_key), so one
    /// unprotected since stays so. Also what was added, for the stars.
    #[allow(clippy::type_complexity)]
    fn follow_protection(&self, vid: &str, name: &str, mut own: HashSet<String>, files: &FileList) -> (HashSet<String>, Vec<(String, Vec<String>)>) {
        let db = self.core.db();
        let key = footage::vehicles::followed_key(vid);
        // (not read: at worst one is protected again)
        let had: Vec<(String, String)> = db.get(&key).ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        // (only while the old path is protected and gone)
        let mut followed: HashSet<(String, String)> = had.iter().filter(|(o, _)| own.contains(o) && !files.contains_key(o)).cloned().collect();
        let mut pairs: Vec<(String, String)> = inventory::moved_protection(&own, files).into_iter().flat_map(|(o, now)| now.into_iter().map(move |n| (o.clone(), n))).collect();
        pairs.retain(|p| !followed.contains(p));
        if pairs.is_empty() && followed.len() == had.len() {
            return (own, Vec::new());
        }
        let mut added: Vec<(String, Vec<String>)> = Vec::new();
        for (o, n) in pairs.iter().filter(|(_, n)| !own.contains(n)) {
            match added.last_mut().filter(|(last, _)| last == o) {
                Some((_, now)) => now.push(n.clone()),
                None => added.push((o.clone(), vec![n.clone()])),
            }
        }
        if !added.is_empty() {
            let now: Vec<String> = added.iter().flat_map(|(_, n)| n.iter().cloned()).collect();
            own.extend(now.iter().cloned());
            if let Err(e) = db.set_protected(vid, &now, true) {
                self.core.log("inventory", Level::Warn, &format!("{name}: the new places of {} protected files were not kept (tried again at the next scan): {e}", added.len()));
                return (own, Vec::new());
            }
            self.core.log("inventory", Level::Info, &format!("{name}: {} protected files were found in another folder (moved up or down, or renamed) and stay protected.", added.len()));
        }
        followed.extend(pairs);
        let mut list: Vec<&(String, String)> = followed.iter().collect();
        list.sort();
        if let Err(e) = db.set(&key, &serde_json::json!(list)) {
            self.core.log("inventory", Level::Warn, &format!("{name}: which protected files were found up or down was not noted: {e}"));
        }
        (own, added)
    }

    /// The files the vehicle's stars protected, under their new paths too (follow_protection):
    /// removing the star unprotects both.
    fn follow_stars(&self, vid: &str, moved: &[(String, Vec<String>)]) {
        if moved.is_empty() {
            return;
        }
        let to: HashMap<&str, &Vec<String>> = moved.iter().map(|(o, n)| (o.as_str(), n)).collect();
        let _edit = crate::setting_edit();
        let db = self.core.db();
        let done = db.get("stars").and_then(|stars| {
            let Some(Value::Array(mut stars)) = stars else { return Ok(()) };
            let mut changed = false;
            for star in stars.iter_mut().filter(|s| s["vehicle"].as_str() == Some(vid)) {
                let Some(files) = star.get_mut("protectsFiles").and_then(Value::as_array_mut) else { continue };
                let more: Vec<Value> = files.iter().filter_map(Value::as_str).filter_map(|f| to.get(f)).flat_map(|now| now.iter().cloned().map(Value::String)).collect();
                if !more.is_empty() {
                    files.extend(more);
                    changed = true;
                }
            }
            if changed { db.set("stars", &Value::Array(stars)) } else { Ok(()) }
        });
        // (they stay protected either way: only removing the star would not unprotect them)
        if let Err(e) = done {
            self.core.log("inventory", Level::Warn, &format!("The stars of {vid} were not updated to its new folder: {e}"));
        }
    }

    /// What was kept of a removed vehicle's footage goes: its file list, the clip codecs, speeds and
    /// footage check results, all made from the footage, which is never touched. After a scan of it
    /// still running; not while a vehicle has the id (again), nor when the list cannot be read.
    pub fn forget_footage(&self, vid: &str) {
        let lock = self.footage.scan_lock(vid);
        let _one = lock.running.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(self.vehicles.try_get(vid), Ok(None)) {
            return;
        }
        self.state.write().unwrap().remove(vid);
        if let Err(e) = self.catalog.forget(vid) {
            self.core.log("inventory", Level::Warn, &format!("The file list of the removed vehicle {vid} stays until the next start: {e}"));
        }
        if plain_id(vid) {
            let data = self.core.data_dir();
            let _ = std::fs::remove_dir_all(data.join("speeds").join(vid));
            let _ = std::fs::remove_file(data.join("integrity").join(format!("{vid}.json")));
        }
    }

    /// At a start: what is still kept of vehicles that were removed (by a version that left it, or
    /// just before a stop). Nothing when the vehicles cannot be read.
    pub fn forget_left_overs(&self) {
        let Ok(known) = self.vehicles.try_list() else { return };
        let mut ids = self.catalog.vehicle_ids().unwrap_or_else(|e| {
            self.core.log("inventory", Level::Warn, &format!("Footage catalog not read: {e}"));
            Default::default()
        });
        let names = |dir: &str| -> Vec<String> { std::fs::read_dir(self.core.data_dir().join(dir)).map(|l| l.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default() };
        ids.extend(names("speeds").into_iter().filter(|n| plain_id(n)));
        ids.extend(names("integrity").iter().filter_map(|n| n.strip_suffix(".json")).filter(|n| plain_id(n)).map(String::from));
        for id in ids.iter().filter(|id| !known.iter().any(|v| v.id == **id)) {
            self.forget_footage(id);
        }
    }

    /// A scan that saw nothing of the footage (its folder unreadable, or gone with its drive): what
    /// is known of this footage folder stays, the reason is shown, and a scan that waited gets it.
    fn unseen(&self, vid: &str, name: &str, key: &str, lock: &footage::ScanLock, prev: &VehicleState, msg: String) -> Res<VehicleState> {
        if prev.last_error.as_ref() != Some(&msg) {
            self.core.log("inventory", Level::Warn, &format!("{name}: {msg}"));
        }
        {
            let mut st = self.state.write().unwrap();
            if prev.scanned && prev.root == key {
                if let Some(e) = st.get_mut(vid) {
                    e.scanning = false;
                    e.last_error = Some(msg.clone());
                    e.unseen = true;
                }
            } else {
                // (the recordings of another footage folder are not shown as this one's)
                st.insert(vid.to_string(), VehicleState { generation: next_generation(), last_error: Some(msg.clone()), unseen: true, ..VehicleState::default() });
            }
        }
        let fail = Fail::new(503, format!("{name}: {msg}"));
        *lock.failed.lock().unwrap() = Some((key.to_string(), fail.clone()));
        lock.walk_restores.store(lock.walking_from.load(std::sync::atomic::Ordering::SeqCst), std::sync::atomic::Ordering::SeqCst);
        lock.done.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(fail)
    }

    /// A drive footage was on that is not mounted now: the folder it was mounted at ("" the footage
    /// folder itself), from the mounts the last scans found footage on (footageMount:<vehicle>), in
    /// a mount table share::mounts_at_and_below reads.
    /// One is gone when it is not mounted at its folder now (an empty mount point, the file system
    /// under it, or another mount that looks the same deeper or higher up), it is not mounted at a
    /// folder here where it was not at the last scan (moved: not gone), and no footage is found
    /// on what holds its folder now (footage on a drive mounted deeper does not count, nor footage
    /// only kept: with a mount table, the drive's mount decides). With a note but no mount table
    /// it reads now: a noted drive's folder where no footage is found or kept (noted_on). Not noted
    /// yet (a server from before the notes, or never a table it reads): no footage found or kept
    /// where the catalog's last scan of this source found some. `found`: the files the scan found;
    /// `kept`: what keep_unread put back. Err: the catalog could not be read.
    fn drive_gone(&self, vid: &str, key: &str, root: &Path, found: &[FileEntry], kept: &[FileEntry]) -> Result<Option<String>, String> {
        let noted = self.core.db().get(&format!("footageMount:{vid}")).map_err(|e| e.to_string())?.filter(|n| n["source"].as_str() == Some(key));
        let now = std::fs::read_to_string(self.vehicles.mountinfo()).ok().and_then(|t| Mounts::of(&t, root));
        let Some(noted) = noted else {
            let saw = found.is_empty() && kept.is_empty() && self.catalog.saw_footage(vid, key).map_err(|e| e.to_string())?;
            return Ok(saw.then(String::new));
        };
        // (a connection test's mount, noted by an older server, is never waited for)
        let test = self.test_mount(root);
        let pairs = |key: &str| -> Vec<(String, String)> {
            noted[key].as_array().into_iter().flatten().filter_map(|m| Some((m["at"].as_str()?.to_string(), m["mount"].as_str()?.to_string()))).filter(|(at, _)| test.as_deref() != Some(at.as_str())).collect()
        };
        let below = |at: &str, f: &FileEntry| at.is_empty() || f.rel.starts_with(&format!("{at}/"));
        let Some(now) = now else {
            // (no mount table it reads now: a noted drive's folder where no footage is found or
            // kept is taken for that drive gone; footage below a noted drive deeper is that one's)
            let ats: Vec<String> = pairs("mounts").into_iter().map(|(at, _)| at).collect();
            let on = noted_on(&ats, found.iter().chain(kept));
            return Ok(ats.iter().find(|at| !on.contains(at.as_str())).cloned());
        };
        let seen = pairs("seen");
        // (a note without the mounts it saw, from before they were kept, never tells a move)
        let knows_moves = noted["seen"].is_array();
        for (at, then) in pairs("mounts") {
            if now.at(&at) == Some(then.as_str()) || (knows_moves && now.0.iter().any(|(p, _, w)| *w == then && !seen.iter().any(|(sp, sw)| sp == p && *sw == then))) {
                continue;
            }
            let held_at = now.holding(&at).map_or("", |(h, _)| h);
            if !found.iter().any(|f| below(&at, f) && now.holding(&f.rel).is_some_and(|(h, _)| h == held_at)) {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// Where Settings > Test connection mounts a share, as a folder below `root` (None: not below it).
    fn test_mount(&self, root: &Path) -> Option<String> {
        let at = self.vehicles.footage_root().join(footage::vehicles::TEST_ID);
        at.strip_prefix(root).ok().and_then(Path::to_str).filter(|r| !r.is_empty()).map(String::from)
    }

    /// "This drive is gone for good": the drives noted for this vehicle's footage that are not
    /// mounted at their folder now are not waited for any more (drive_gone), and the next scan
    /// shows what is there. Nothing on a disk changes; one plugged in again is read again.
    pub fn forget_gone_drives(&self, vid: &str) -> Res<()> {
        let v = self.vehicles.try_get(vid)?.ok_or_else(|| Fail::new(404, "No such vehicle."))?;
        let k = format!("footageMount:{vid}");
        let key = v.source_key();
        let db = self.core.db();
        let noted = db.get(&k)?.filter(|n| n["source"].as_str() == Some(key.as_str()));
        let now = std::fs::read_to_string(self.vehicles.mountinfo()).ok().and_then(|t| Mounts::of(&t, &v.root));
        let mounts: Vec<Value> = noted.as_ref().and_then(|n| n["mounts"].as_array().cloned()).unwrap_or_default();
        let here = |m: &Value| m["at"].as_str().is_some_and(|at| now.as_ref().and_then(|n| n.at(at)) == m["mount"].as_str());
        let keep: Vec<Value> = mounts.into_iter().filter(here).collect();
        // (a note with none: an empty footage folder is then taken as it is)
        let mut note = noted.unwrap_or_else(|| serde_json::json!({ "source": key }));
        note["mounts"] = Value::Array(keep);
        db.set(&k, &note)?;
        Ok(())
    }

    /// The mounts the files are on, and all the mounts here, as (the folder of its mount point
    /// under `root`, "" for the one holding `root`; share::mount_holding's description). None: no
    /// mount table.
    #[allow(clippy::type_complexity)]
    fn footage_mounts(&self, root: &Path, files: &[FileEntry]) -> Option<(Vec<(String, String)>, Vec<(String, String)>)> {
        let table = std::fs::read_to_string(self.vehicles.mountinfo()).ok()?;
        let now = Mounts::of(&table, root)?;
        let mut found: Vec<(String, String)> = Vec::new();
        for f in files {
            let Some((at, what)) = now.holding(&f.rel) else { continue };
            if !found.iter().any(|(a, _)| a == at) {
                found.push((at.to_string(), what.to_string()));
            }
        }
        let seen = now.0.iter().map(|(at, _, what)| (at.clone(), what.clone())).collect();
        Some((found, seen))
    }

    /// Note the mounts footage was found on and all the mounts here (drive_gone); written only
    /// when it changed.
    fn note_mounts(&self, vid: &str, key: &str, found: Vec<(String, String)>, seen: Vec<(String, String)>) {
        let k = format!("footageMount:{vid}");
        let list = |v: Vec<(String, String)>| -> Vec<Value> { v.into_iter().map(|(at, mount)| serde_json::json!({ "at": at, "mount": mount })).collect() };
        let want = serde_json::json!({ "source": key, "mounts": list(found), "seen": list(seen) });
        let db = self.core.db();
        // (a note for the next scans: one not read or kept is logged, and noted again by the next)
        let noted = db.get(&k).and_then(|n| if n.as_ref() != Some(&want) { db.set(&k, &want) } else { Ok(()) });
        if let Err(e) = noted {
            self.core.log("inventory", Level::Warn, &format!("The mounts footage of {vid} is on were not noted: {e}"));
        }
    }

    /// With no mount table it reads (footage_mounts None): the noted mounts no footage in `files`
    /// is on now (noted_on) are not noted any more, so a drive the Recycle Bin emptied is not
    /// taken for gone.
    fn unnote_emptied(&self, vid: &str, key: &str, files: &[FileEntry]) {
        let k = format!("footageMount:{vid}");
        let db = self.core.db();
        let noted = match db.get(&k) {
            Ok(n) => n,
            Err(e) => {
                self.core.log("inventory", Level::Warn, &format!("The mounts footage of {vid} is on were not updated: {e}"));
                return;
            }
        };
        let Some(mut noted) = noted.filter(|n| n["source"].as_str() == Some(key)) else { return };
        let mounts: Vec<Value> = noted["mounts"].as_array().cloned().unwrap_or_default();
        let ats: Vec<String> = mounts.iter().filter_map(|m| m["at"].as_str().map(String::from)).collect();
        let on = noted_on(&ats, files.iter());
        let keep: Vec<Value> = mounts.iter().filter(|m| m["at"].as_str().is_some_and(|at| on.contains(at))).cloned().collect();
        if keep.len() != mounts.len() {
            noted["mounts"] = Value::Array(keep);
            if let Err(e) = db.set(&k, &noted) {
                self.core.log("inventory", Level::Warn, &format!("The mounts footage of {vid} is on were not updated: {e}"));
            }
        }
    }

    /// inventory.js rebuild: the recordings again after files moved (trash, restore, protect),
    /// without a scan; the catalog follows (under the scans' write lock: ScanLock.writing).
    pub fn rebuild(&self, vid: &str, files: Option<Vec<FileEntry>>) {
        self.rebuild_by(vid, |_| files);
        // (a vehicle on the same share keeps what is protected here)
        for (other, ..) in self.vehicles.sharing(vid).unwrap_or_default() {
            self.rebuild_by(&other.id, |_| None);
        }
    }

    /// rebuild() after a Recycle Bin move in footage source `source`: the files it took away, out
    /// of the files as they are then (a scan may have finished since the move began), but not one
    /// that is back at its place as a file (restored meanwhile; file_at), nor one whose place
    /// cannot be looked at; nothing when the state is of another source now. (The move marks them
    /// in ScanLock.moved itself.)
    pub fn rebuild_without(&self, vid: &str, gone: &HashSet<String>, source: &str) {
        let lock = self.footage.scan_lock(vid);
        let writing = lock.writing.lock().unwrap();
        let Some(root) = self.vehicle(vid).filter(|v| v.source_key() == source).map(|v| v.root) else { return };
        let away: HashSet<&str> = gone.iter().filter(|rel| matches!(file_at(&root, rel), Ok(false))).map(String::as_str).collect();
        self.rebuild_locked(vid, writing, |e| (e.root == source).then(|| e.file_list.iter().filter(|f| !away.contains(f.rel.as_str())).cloned().collect()));
    }

    fn rebuild_by(&self, vid: &str, files: impl FnOnce(&VehicleState) -> Option<Vec<FileEntry>>) {
        let lock = self.footage.scan_lock(vid);
        let writing = lock.writing.lock().unwrap();
        self.rebuild_locked(vid, writing, files);
    }

    /// rebuild_by with the scans' write lock held (dropped at the end).
    fn rebuild_locked(&self, vid: &str, _writing: std::sync::MutexGuard<'_, ()>, files: impl FnOnce(&VehicleState) -> Option<Vec<FileEntry>>) {
        let read = self.core.db().protected_set(vid).and_then(|own| Ok((own, self.vehicles.protected_beside(vid)?)));
        let mut st = self.state.write().unwrap();
        let Some(e) = st.get_mut(vid).filter(|e| e.scanned) else { return };
        // (protected clips that cannot be read: the recordings keep the protection they had, which cleanup goes by)
        let (mut protected, beside) = match read {
            Ok(p) => p,
            Err(err) => {
                self.core.log("inventory", Level::Warn, &format!("Recordings of {vid} keep the protection they had: the protected clips could not be read: {err}"));
                (e.recordings.iter().filter(|r| r.protected).flat_map(|r| r.files().map(|(rel, _)| rel.to_string())).collect(), HashSet::new())
            }
        };
        let changed = match files(e) {
            Some(f) => {
                e.file_list = Arc::new(FileList::from(f));
                e.files = e.file_list.len();
                e.codecs = Arc::new(e.codecs.remap(e.file_list.clone()));
                true
            }
            None => false,
        };
        protect_beside(&mut protected, &beside, &e.file_list);
        let mut recs = inventory::build_recordings(&e.file_list, vid);
        inventory::mark_protected(&mut recs, &protected);
        e.recordings = Arc::new(recs);
        e.generation = next_generation();
        let (list, source) = (e.file_list.clone(), e.root.clone());
        drop(st);
        if let Err(err) = self.catalog.sync_files(vid, &list) {
            self.core.log("inventory", Level::Warn, &format!("Footage catalog not updated: {err}"));
        }
        // (the mounts footage is on now: one the Recycle Bin took the last clip from is not noted)
        if changed {
            if let Some(v) = self.vehicle(vid).filter(|v| v.source_key() == source) {
                match self.footage_mounts(&v.root, &list) {
                    Some((found, seen)) => self.note_mounts(vid, &source, found, seen),
                    None => self.unnote_emptied(vid, &source, &list),
                }
            }
        }
    }

    /// inventory.js codecs(): the clip codecs an older server kept as one settings value
    /// (`codecs:<vehicle>`, rel -> [size, mtimeMs, codec]) move into the catalog, so none of those
    /// clips is read again: the rows the catalog lacks are added (its own rows are kept), then the
    /// value is deleted. False when the move failed: the value stays, and the codec probe waits
    /// for the next scan to finish the move instead of reading every clip.
    fn adopt_saved_codecs(&self, vid: &str, name: &str) -> bool {
        let key = format!("codecs:{vid}");
        let db = self.core.db();
        let saved = match db.get(&key) {
            Ok(s) => s,
            Err(e) => {
                // (not read: the probe waits, as when the move fails)
                self.core.log("inventory", Level::Warn, &format!("{name}: clip codecs kept from before not read yet: {e}"));
                return false;
            }
        };
        let Some(saved) = saved else { return true };
        let rows = saved_codec_rows(&saved);
        // (no entry a server wrote: left as it is, as inventory.js does)
        if rows.is_empty() {
            return true;
        }
        match self.catalog.adopt_codecs(vid, &rows) {
            Ok(added) => {
                // (left: moved again next time, the rows the catalog has kept as they are)
                if let Err(e) = db.del(&key) {
                    self.core.log("inventory", Level::Warn, &format!("{name}: clip codecs kept from before were moved but their old copy stays: {e}"));
                }
                if added > 0 {
                    self.core.log("inventory", Level::Info, &format!("{name}: {added} clip codecs kept from before"));
                }
                true
            }
            Err(e) => {
                self.core.log("inventory", Level::Warn, &format!("{name}: clip codecs kept from before not moved yet: {e}"));
                false
            }
        }
    }

    fn codec_map(&self, vid: &str, list: &Arc<FileList>) -> Codecs {
        // (the rows as they are read; none when they cannot all be read, as codecs() fails)
        let mut codecs = Codecs::none(list.clone());
        match self.catalog.each_codec(vid, |rel, _, _, c| codecs.set(rel, c)) {
            Ok(()) => codecs,
            Err(_) => Codecs::none(list.clone()),
        }
    }

    /// Read the codec of every clip that is new or changed since it was last read; forget clips that are gone.
    /// Works on the newest file list, again if a scan replaces it meanwhile, and leaves its codecs as saved.
    fn probe_codecs(self: &Arc<Self>, vid: &str) {
        let Some(v) = self.vehicle(vid) else { return };
        let mut read_any = false;
        for _ in 0..4 {
            let list = self.state.read().unwrap().get(vid).map(|e| e.file_list.clone());
            let Some(list) = list else { return };
            let known = KnownCodecs::read(&self.catalog, vid, &list);
            let gone: Vec<String> = known.gone.iter().map(|(rel, ..)| rel.clone()).collect();
            let todo: Vec<&FileEntry> = list
                .iter()
                .enumerate()
                .filter(|(_, f)| f.kind == footage::Kind::Clip && f.rel.to_lowercase().ends_with(".mp4"))
                .filter(|(i, f)| known.read[*i].is_none_or(|(s, m)| s != f.size || m != f.mtime_ms))
                .map(|(_, f)| f)
                .collect();
            let save = |rows: &[(String, u64, f64, Option<String>)], gone: &[String]| match self.catalog.update_codecs(vid, rows, gone) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("{}: saving clip codecs failed: {e}", v.name);
                    false
                }
            };
            let slots = codec_slots(&v.root);
            let (n_read, rest) = read_saving(
                &todo,
                most_codec_checks(),
                &slots,
                crate::catalog::BATCH,
                |f| mp4::video_codec(&v.root.join(&f.rel)).ok().map(|c| (f.rel.to_string(), f.size, f.mtime_ms, c)),
                |rows| save(rows, &[]),
            );
            let (codecs, known) = if n_read == 0 && gone.is_empty() {
                (known.codecs, None)
            } else {
                save(&rest, &gone);
                // (a save that failed after committing some of its 1,000-row chunks still changed the
                // catalog, and an extra announce only makes clients read the same rows again)
                read_any |= n_read > 0;
                (self.codec_map(vid, &list), Some(known))
            };
            // a newer list: the rows forgotten for this one that it still holds come back first
            let back: Option<Vec<_>> = match self.state.write().unwrap().get_mut(vid) {
                Some(e) if !Arc::ptr_eq(&e.file_list, &list) => Some(
                    known.map_or_else(Vec::new, |k| k.gone.into_iter().filter(|(r, ..)| e.file_list.contains_key(r)).collect()),
                ),
                Some(e) => {
                    e.codecs = Arc::new(codecs);
                    None
                }
                None => None,
            };
            let Some(back) = back else { break };
            if !back.is_empty() {
                if let Err(e) = self.catalog.update_codecs(vid, &back, &[]) {
                    eprintln!("{}: saving clip codecs failed: {e}", v.name);
                }
            }
        }
        if read_any {
            self.core.announce("inventory");
        }
        // (the speed index is the viewer area's: speeds in the Node server's day files)
    }
}

/// The clip codecs the catalog has (catalog.codecs()), by the places of their files in a file list:
/// what was read of each (size, mtime), the codecs, and the rows of files not in the list.
struct KnownCodecs {
    read: Vec<Option<(u64, f64)>>,
    codecs: Codecs,
    gone: Vec<(String, u64, f64, Option<String>)>,
}

impl KnownCodecs {
    /// None known when the rows cannot all be read (as catalog.codecs() fails).
    fn read(catalog: &crate::catalog::Catalog, vid: &str, list: &Arc<FileList>) -> KnownCodecs {
        let none = || KnownCodecs { read: vec![None; list.len()], codecs: Codecs::none(list.clone()), gone: Vec::new() };
        let mut k = none();
        let read = catalog.each_codec(vid, |rel, size, m, c| match list.position(rel) {
            Some(i) => {
                k.read[i] = Some((size, m));
                k.codecs.set_at(i, c);
            }
            None => k.gone.push((rel.to_string(), size, m, c.map(String::from))),
        });
        if read.is_ok() { k } else { none() }
    }
}

/// Clip codecs read at once now: index.js workLimit('codecChecks') as Settings > Advanced >
/// Background work has it (inventory.js's `|| 8` before the viewer runs), but see codec_limit.
fn codec_checks(spinning: bool) -> usize {
    let Some(v) = crate::viewer::get() else { return codec_limit(PROBE_THREADS as u32, false, spinning, false) };
    // (the limits' lock is let go before the pace's is taken)
    let (limit, set) = {
        let l = v.limits.read().unwrap();
        (l.get("codecChecks"), l.is_set("codecChecks"))
    };
    codec_limit(limit, set, spinning, v.pace.viewing())
}

/// One at a time while footage plays in the Viewer (as the speed index reads), and, unless an
/// admin set the number, when the footage is on a spinning disk: a check is a few small reads
/// at both ends of a file, so checks at once only add seeks there. On a USB hard drive, 8 at
/// once read 42 to 65 clips a second and 1 at once 66 to 73, and four videos read next to 8 at
/// once waited twice as long (p95 200 to 215 ms against 91 to 108 with 1).
fn codec_limit(limit: u32, set: bool, spinning: bool, viewing: bool) -> usize {
    if viewing || (spinning && !set) {
        1
    } else {
        limit.max(1) as usize
    }
}

/// The disk a block device is on, as sysfs shows it: (its folder there, the same for every
/// partition of it; whether sysfs calls it rotational, a spinning disk). None: a device sysfs
/// does not show (a network share or tmpfs: major 0).
fn disk_in(sys: &Path, major: u64, minor: u64) -> Option<(String, bool)> {
    if major == 0 {
        return None;
    }
    let mut dir = std::fs::canonicalize(sys.join(format!("dev/block/{major}:{minor}"))).ok()?;
    if dir.join("partition").exists() {
        dir.pop();
    }
    let spinning = std::fs::read_to_string(dir.join("queue/rotational")).is_ok_and(|s| s.trim() == "1");
    Some((dir.to_string_lossy().into_owned(), spinning))
}

/// A Linux dev_t's major and minor numbers (glibc gnu_dev_major and gnu_dev_minor).
fn dev_numbers(dev: u64) -> (u64, u64) {
    let major = ((dev >> 8) & 0xfff) | (((dev >> 32) as u32 & !0xfff) as u64);
    let minor = (dev & 0xff) | (((dev >> 12) as u32 & !0xff) as u64);
    (major, minor)
}

/// The codec checks of every vehicle on one disk share one limit (two partitions of a disk are
/// one disk), so two vehicles on the same drive do not each read while footage plays (or each
/// add seeks on a spinning disk). The disk and whether it spins come from one stat of the
/// footage folder, looked at again each pass: another drive may come to have the same numbers.
fn codec_slots(root: &Path) -> Arc<crate::viewer::telemetry_api::Limiter> {
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    type Slot = (Arc<AtomicBool>, Arc<crate::viewer::telemetry_api::Limiter>);
    static SLOTS: std::sync::OnceLock<Mutex<std::collections::HashMap<String, Slot>>> = std::sync::OnceLock::new();
    let dev = std::fs::metadata(root).map_or(0, |m| m.dev());
    let (major, minor) = dev_numbers(dev);
    let (disk, spinning) = disk_in(Path::new("/sys"), major, minor).unwrap_or_else(|| (format!("device {dev}"), false));
    let mut slots = SLOTS.get_or_init(Default::default).lock().unwrap();
    let (flag, limiter) = slots.entry(disk).or_insert_with(|| {
        let flag = Arc::new(AtomicBool::new(spinning));
        let f = flag.clone();
        (flag, crate::viewer::telemetry_api::Limiter::new(move || codec_checks(f.load(Ordering::Relaxed))))
    });
    flag.store(spinning, Ordering::Relaxed);
    limiter.clone()
}

/// The most codecChecks may be set to (workLimits.js MAX).
fn most_codec_checks() -> usize {
    use crate::viewer::work_limits::{KEYS, MAX};
    KEYS.iter().zip(MAX).find(|(k, _)| **k == "codecChecks").map_or(PROBE_THREADS, |(_, n)| n as usize)
}

/// inventory.js's codec pass: at most as many reads at once as `slots` allows (its limit read again
/// for each item, scanner.js limiter), and what was read saved every `batch` rows as it comes, so a
/// restart halfway through keeps it (rows whose save fails wait until another `batch` rows have
/// been read, or for the caller). How many were read, and the rows not saved yet.
fn read_saving<T: Sync, R: Send>(
    items: &[T],
    threads: usize,
    slots: &crate::viewer::telemetry_api::Limiter,
    batch: usize,
    read: impl Fn(&T) -> Option<R> + Sync,
    save: impl Fn(&[R]) -> bool + Sync,
) -> (usize, Vec<R>) {
    // rows not saved yet, and how many came since the last save was tried
    let pending = Mutex::new((Vec::new(), 0usize));
    let done = std::sync::atomic::AtomicUsize::new(0);
    par_each(items, threads, |item| {
        let got = {
            let _slot = slots.take();
            read(item)
        };
        let Some(row) = got else { return };
        done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let full = {
            let mut p = pending.lock().unwrap();
            p.0.push(row);
            p.1 += 1;
            (p.1 >= batch.max(1)).then(|| {
                p.1 = 0;
                std::mem::take(&mut p.0)
            })
        };
        if let Some(rows) = full {
            if !save(&rows) {
                pending.lock().unwrap().0.extend(rows);
            }
        }
    });
    (done.into_inner(), pending.into_inner().unwrap().0)
}

/// The rows of a `codecs:<vehicle>` value: rel -> [size, mtimeMs, codec or null], as Node wrote
/// them (an entry of another shape is left out, so its clip is read).
fn saved_codec_rows(saved: &Value) -> Vec<(String, u64, f64, Option<String>)> {
    let Some(m) = saved.as_object() else { return Vec::new() };
    m.iter()
        .filter_map(|(rel, v)| match v.as_array().map(Vec::as_slice) {
            Some([size, mtime, codec]) => Some((
                rel.clone(),
                size.as_u64()?,
                mtime.as_f64()?,
                match codec {
                    Value::Null => None,
                    Value::String(c) => Some(c.clone()),
                    _ => return None,
                },
            )),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn write(root: &Path, rel: &str) {
        std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
        std::fs::write(root.join(rel), b"clip").unwrap();
    }

    #[test]
    fn a_vehicle_set_to_a_folder_a_level_down_or_up_keeps_its_protection_and_its_stars() {
        use crate::footage::{policies, stars};
        let f = crate::footage::testing::on_core("app-level");
        let car = f.dir.join("footage/car");
        let (clip, other) = ("SavedClips/2020-01-01_08-00-00/2020-01-01_07-59-00-front.mp4", "RecentClips/2020-01-01_09-00-00-front.mp4");
        write(&car, &format!("TeslaCam/{clip}"));
        write(&car, &format!("TeslaCam/{other}"));
        f.app.scan_now("car", false).unwrap();
        let who = crate::footage::ctx::Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let star = stars::add(&f.app, &who, &json!({ "vehicle": "car", "clip": "2020-01-01_07-59-00", "second": 1 })).unwrap();
        policies::set(&f.app, &who, "car", &json!({ "keepDays": { "Saved": 30 } })).unwrap();
        let set_to = |dir: &Path| {
            f.app.vehicles.update("car", &json!({ "source": { "type": "path", "path": dir.to_string_lossy() } })).unwrap();
            for _ in 0..400 {
                if f.app.vehicles.share("car").is_some_and(|s| s.is_writable()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            f.app.scan_now("car", false).unwrap();
        };
        for (dir, rel) in [(car.join("TeslaCam"), clip.to_string()), (car.clone(), format!("TeslaCam/{clip}"))] {
            set_to(&dir);
            // (under both paths: the old one is never taken off)
            assert_eq!(f.app.core.db().protected_set("car").unwrap(), HashSet::from([format!("TeslaCam/{clip}"), clip.to_string()]));
            assert_eq!(f.kept("stars").unwrap()[0]["protectsFiles"], json!([format!("TeslaCam/{clip}"), clip]));
            assert!(policies::run(&f.app, "car", None).unwrap()["moved"].as_array().unwrap().is_empty());
            assert!(dir.join(&rel).exists());
        }
        // (and removing the star still unprotects it)
        stars::remove(&f.app, &who, star["star"]["id"].as_str().unwrap()).unwrap();
        assert!(f.app.core.db().protected_set("car").unwrap().is_empty());
    }

    #[test]
    fn an_event_folder_renamed_on_the_share_keeps_its_protection_and_its_star() {
        use crate::footage::{policies, stars};
        let f = crate::footage::testing::on_core("app-renamed");
        let saved = f.dir.join("footage/car/TeslaCam/SavedClips");
        let (event, clip) = ("2020-01-01_08-00-00", "2020-01-01_07-59-00-front.mp4");
        write(&saved, &format!("{event}/{clip}"));
        write(&saved, "2020-01-02_08-00-00/2020-01-02_07-59-00-front.mp4");
        f.app.scan_now("car", false).unwrap();
        let who = crate::footage::ctx::Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        stars::add(&f.app, &who, &json!({ "vehicle": "car", "clip": "2020-01-01_07-59-00", "second": 1 })).unwrap();
        policies::set(&f.app, &who, "car", &json!({ "keepDays": { "Saved": 30 } })).unwrap();
        std::fs::rename(saved.join(event), saved.join(format!("{event} parking lot hit"))).unwrap();
        assert_eq!(policies::run(&f.app, "car", None).unwrap()["moved"].as_array().unwrap().len(), 1, "only the other event");
        assert!(saved.join(format!("{event} parking lot hit/{clip}")).exists());
        assert_eq!(f.kept("stars").unwrap()[0]["protectsFiles"], json!([format!("TeslaCam/SavedClips/{event}/{clip}"), format!("TeslaCam/SavedClips/{event} parking lot hit/{clip}")]));
    }

    #[test]
    fn footage_away_for_a_while_beside_a_copy_of_it_stays_protected() {
        use crate::footage::bin::set_protected;
        let f = crate::footage::testing::on_core("app-copy");
        let car = f.dir.join("footage/car");
        let clip = "TeslaCam/SavedClips/2020-01-01_08-00-00/2020-01-01_07-59-00-front.mp4".to_string();
        let copy = format!("Backup/{clip}");
        write(&car, &clip);
        write(&car, &copy);
        f.app.scan_now("car", false).unwrap();
        set_protected(&f.app, "car", std::slice::from_ref(&clip), true).unwrap();
        let kept = || f.app.core.db().protected_set("car").unwrap();
        std::fs::rename(car.join("TeslaCam"), f.dir.join("away")).unwrap();
        for _ in 0..2 {
            f.app.scan_now("car", false).unwrap();
            assert_eq!(kept(), HashSet::from([clip.clone(), copy.clone()]));
        }
        assert_eq!(f.logged("stay protected"), 1, "said once");
        // (the copy unprotected by hand is not protected again)
        set_protected(&f.app, "car", std::slice::from_ref(&copy), false).unwrap();
        f.app.scan_now("car", false).unwrap();
        assert_eq!(kept(), HashSet::from([clip.clone()]));
        std::fs::rename(f.dir.join("away"), car.join("TeslaCam")).unwrap();
        let st = f.app.scan_now("car", false).unwrap();
        assert!(st.recordings.iter().any(|r| r.protected && r.files().any(|(rel, _)| rel == clip)));
        assert_eq!(kept(), HashSet::from([clip]));
    }

    #[test]
    fn what_a_vehicle_on_the_same_share_protects_is_kept_here_too() {
        let f = crate::footage::testing::on_core("app-share");
        let root = f.dir.join("footage/cam");
        let rel = "TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4";
        write(&root, rel);
        // (two from before this was refused, on one share; the second's mount point stands for it)
        let smb = |id: &str, share: &str| json!({ "id": id, "name": id, "timezone": "UTC", "source": { "type": "smb", "share": share }, "createdAt": 0 });
        f.app.core.db().set("vehicles", &json!([smb("top", "//nas/cam"), smb("cam", "//NAS/cam")])).unwrap();
        f.app.core.db().set_protected("top", &[rel.to_string()], true).unwrap();
        f.app.scan_now("cam", false).unwrap();
        let protected = || f.app.state_of("cam").unwrap().recordings[0].protected;
        assert!(protected());
        f.app.core.db().set_protected("top", &[rel.to_string()], false).unwrap();
        f.app.rebuild("top", None);
        assert!(!protected(), "followed at once");
        f.app.core.db().set_protected("top", &[rel.to_string()], true).unwrap();
        f.app.rebuild("top", None);
        assert!(protected());
        assert!(f.app.core.db().protected_set("cam").unwrap().is_empty(), "nothing is copied");
    }

    #[test]
    fn a_new_folder_that_cannot_be_read_is_named_until_it_can() {
        use std::os::unix::fs::PermissionsExt;
        let f = crate::footage::testing::on_core("app-unread");
        let car = f.dir.join("footage/car");
        let event = "TeslaCam/SentryClips/2026-11-10_07-00-00";
        write(&car, "TeslaCam/RecentClips/2026-11-10_06-00-00-front.mp4");
        write(&car, &format!("{event}/2026-11-10_06-59-00-front.mp4"));
        let mode = |m: u32| std::fs::set_permissions(car.join(event), std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o000);
        if std::fs::read_dir(car.join(event)).is_ok() {
            // (permissions do not stop root)
            mode(0o755);
            return;
        }
        let first = f.app.scan_now("car", false);
        let again = f.app.scan_now("car", false);
        let summary = || crate::footage::routes::vehicle_summary(&f.app, &f.app.vehicle("car").unwrap()).unwrap();
        let partly = summary();
        mode(0o755);
        let (first, again) = (first.unwrap(), again.unwrap());
        assert!(first.kept == 0 && first.last_error.as_deref().is_some_and(|e| e.contains(event) && e.contains("not shown")), "{:?}", first.last_error);
        assert_eq!(again.last_error, first.last_error);
        assert!(partly["scanPartial"].as_str() == first.last_error.as_deref() && partly.get("scanError").is_none(), "{partly}");
        assert_eq!(f.logged("so footage in them is not shown"), 1, "said once");
        let st = f.app.scan_now("car", false).unwrap();
        assert!(st.last_error.is_none() && st.recordings.len() == 2);
        assert!(summary().get("scanPartial").is_none());
    }

    #[test]
    fn what_was_kept_of_a_removed_vehicle_s_footage_goes_and_nothing_else_s() {
        let f = crate::footage::testing::on_core("app-forget");
        let van = f.dir.join("footage/van");
        write(&f.dir.join("footage/car"), "TeslaCam/RecentClips/2026-11-10_06-00-00-front.mp4");
        write(&van, "TeslaCam/RecentClips/2026-11-10_06-00-00-front.mp4");
        f.app.vehicles.add(&json!({ "id": "van", "name": "Van", "source": { "type": "path", "path": van.to_string_lossy() } })).unwrap();
        for _ in 0..400 {
            if f.app.vehicles.share("van").is_some_and(|s| s.is_healthy()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let data = f.dir.join("data");
        for id in ["car", "van"] {
            f.app.scan_now(id, false).unwrap();
            write(&data, &format!("speeds/{id}/2026-11-10.json"));
            write(&data, &format!("integrity/{id}.json"));
            // (its codec reads write to the catalog too)
            while f.app.jobs.busy(&format!("codecs:{id}")) {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        let kept = |id: &str| (f.app.catalog.previous(id).unwrap().files.len(), data.join(format!("speeds/{id}")).exists(), data.join(format!("integrity/{id}.json")).exists());
        // a vehicle that is there, or a list that cannot be read: nothing goes
        f.app.forget_footage("van");
        f.app.vehicles.remove("van").unwrap();
        f.db.fail_setting_reads("vehicles");
        f.app.forget_left_overs();
        f.app.forget_footage("van");
        f.db.mend_reads();
        assert_eq!(kept("van"), (1, true, true));
        // left by a version that did not clear it: gone at the next start
        f.app.forget_left_overs();
        assert_eq!(kept("van"), (0, false, false));
        assert_eq!(kept("car"), (1, true, true));
        assert_eq!(f.app.catalog.vehicle_ids().unwrap().into_iter().collect::<Vec<_>>(), ["car"]);
        assert!(van.join("TeslaCam/RecentClips/2026-11-10_06-00-00-front.mp4").exists());
    }

    #[test]
    fn codec_reads_never_run_more_at_once_than_the_limit() {
        for limit in [1usize, 3] {
            let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let items: Vec<usize> = (0..40).collect();
            let (n, rest) = read_saving(
                &items,
                32,
                &crate::viewer::telemetry_api::Limiter::new(move || limit),
                1000,
                |i| {
                    most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    now.fetch_sub(1, Ordering::SeqCst);
                    Some(*i)
                },
                |_| panic!("fewer rows than a batch are left to the caller"),
            );
            let mut rest = rest;
            rest.sort();
            assert_eq!(n, items.len());
            assert_eq!(rest, items, "fewer rows than a batch all come back unsaved");
            assert!(most.load(Ordering::SeqCst) <= limit, "{} at once with a limit of {limit}", most.load(Ordering::SeqCst));
        }
    }

    #[test]
    fn codecs_read_are_saved_every_batch_as_they_come_and_a_clip_not_read_is_not_saved() {
        let started = AtomicUsize::new(0);
        let saves: Mutex<Vec<(Vec<usize>, usize)>> = Mutex::new(Vec::new());
        let items: Vec<usize> = (0..37).collect();
        let (n, rest) = read_saving(
            &items,
            32,
            &crate::viewer::telemetry_api::Limiter::new(|| 2),
            10,
            |i| {
                started.fetch_add(1, Ordering::SeqCst);
                (i % 9 != 4).then_some(*i)
            },
            |rows| {
                saves.lock().unwrap().push((rows.to_vec(), started.load(Ordering::SeqCst)));
                true
            },
        );
        let saves = saves.into_inner().unwrap();
        let read: Vec<usize> = items.iter().copied().filter(|i| i % 9 != 4).collect();
        assert_eq!(n, read.len());
        assert_eq!(saves.iter().map(|(rows, _)| rows.len()).collect::<Vec<_>>(), vec![10, 10, 10]);
        assert!(saves[0].1 < items.len(), "the first rows were saved while clips were still being read");
        let mut saved: Vec<usize> = saves.iter().flat_map(|(rows, _)| rows.iter().copied()).chain(rest.iter().copied()).collect();
        saved.sort();
        assert_eq!(saved, read, "every row read is saved once, the last ones by the caller");
        assert_eq!(rest.len(), 3);
    }

    #[test]
    fn rows_whose_save_failed_are_saved_with_a_later_batch() {
        let calls = AtomicUsize::new(0);
        let saved: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        let failed: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        let items: Vec<usize> = (0..25).collect();
        // (one thread: a failed batch is back in the queue before the next row is read)
        let (n, rest) = read_saving(&items, 1, &crate::viewer::telemetry_api::Limiter::new(|| 1), 10, |i| Some(*i), |rows| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                failed.lock().unwrap().extend_from_slice(rows);
                return false;
            }
            saved.lock().unwrap().extend_from_slice(rows);
            true
        });
        assert_eq!(n, 25);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "tried again only after another full batch, not on every read");
        let failed = failed.into_inner().unwrap();
        let mut all = saved.into_inner().unwrap();
        assert_eq!(failed.len(), 10);
        assert!(failed.iter().all(|r| all.contains(r)), "the rows of the failed save went out with a later one");
        all.extend(rest);
        all.sort();
        assert_eq!(all, items, "every row read is saved once or handed back");
    }

    #[test]
    fn a_kept_codec_list_gives_its_rows_and_leaves_out_entries_of_another_shape() {
        let v = json!({
            "a.mp4": [10, 1700000000123.456, "h265"],
            "b.mp4": [20, 1700000000000u64, null],
            "c.mp4": [30, 1.0],
            "d.mp4": ["30", 1.0, "h264"],
            "e.mp4": [30, 1.0, 5],
            "f.mp4": { "size": 1 },
            "g.mp4": [-1, 1.0, "h264"]
        });
        let mut rows = saved_codec_rows(&v);
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(rows, vec![("a.mp4".to_string(), 10, 1700000000123.456, Some("h265".to_string())), ("b.mp4".to_string(), 20, 1700000000000.0, None)]);
        assert!(saved_codec_rows(&json!([1, 2, 3])).is_empty());
    }

    #[test]
    fn codec_checks_follow_the_work_limits_and_their_maximum() {
        assert_eq!(most_codec_checks(), 32);
        if crate::viewer::get().is_none() {
            assert_eq!(codec_checks(false), PROBE_THREADS);
            assert_eq!(codec_checks(true), 1);
        }
    }

    #[test]
    fn one_codec_read_at_a_time_while_footage_plays_or_on_a_spinning_disk_nobody_tuned() {
        assert_eq!(codec_limit(8, false, false, false), 8);
        assert_eq!(codec_limit(8, false, false, true), 1, "footage playing");
        assert_eq!(codec_limit(8, false, true, false), 1, "spinning disk");
        assert_eq!(codec_limit(6, true, true, false), 6, "an admin's number wins on a spinning disk");
        assert_eq!(codec_limit(6, true, true, true), 1, "but not while footage plays");
        assert_eq!(codec_limit(0, true, false, false), 1);
    }

    #[test]
    fn dev_numbers_as_glibc_splits_them() {
        assert_eq!(dev_numbers(0x830), (8, 48));
        assert_eq!(dev_numbers(0x10301), (259, 1));
        assert_eq!(dev_numbers(0x11ff2c), (511, 300));
        assert_eq!(dev_numbers(0x1000_0002_3400), (0x1234, 0), "a major past 12 bits");
    }

    #[test]
    fn a_disk_and_each_of_its_partitions_are_one_disk_spinning_when_sysfs_says_rotational() {
        let sys = std::env::temp_dir().join(format!("sysfs-{}", std::process::id()));
        let disk = sys.join("devices/usb/sdd");
        std::fs::create_dir_all(disk.join("queue")).unwrap();
        std::fs::write(disk.join("queue/rotational"), "1\n").unwrap();
        for p in ["sdd1", "sdd2"] {
            std::fs::create_dir_all(disk.join(p)).unwrap();
            std::fs::write(disk.join(p).join("partition"), "1\n").unwrap();
        }
        let ssd = sys.join("devices/pci/nvme0n1");
        std::fs::create_dir_all(ssd.join("queue")).unwrap();
        std::fs::write(ssd.join("queue/rotational"), "0\n").unwrap();
        std::fs::create_dir_all(sys.join("dev/block")).unwrap();
        std::os::unix::fs::symlink(&disk, sys.join("dev/block/8:48")).unwrap();
        std::os::unix::fs::symlink(disk.join("sdd1"), sys.join("dev/block/8:49")).unwrap();
        std::os::unix::fs::symlink(disk.join("sdd2"), sys.join("dev/block/8:50")).unwrap();
        std::os::unix::fs::symlink(&ssd, sys.join("dev/block/259:0")).unwrap();
        let sdd = disk_in(&sys, 8, 48).unwrap();
        assert!(sdd.1, "a spinning disk");
        assert_eq!(disk_in(&sys, 8, 49), Some(sdd.clone()), "a partition: the disk it is on");
        assert_eq!(disk_in(&sys, 8, 50), Some(sdd.clone()), "another partition of it: the same disk");
        assert_eq!(disk_in(&sys, 259, 0).map(|d| d.1), Some(false));
        assert_eq!(disk_in(&sys, 0, 51), None, "a network share or tmpfs");
        assert_eq!(disk_in(&sys, 7, 7), None, "a device sysfs does not show");
        std::fs::remove_dir_all(sys).unwrap();
    }

    #[test]
    fn footage_folders_on_one_disk_share_one_codec_limiter() {
        let base = std::env::temp_dir().join(format!("codec-slots-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        assert!(Arc::ptr_eq(&codec_slots(&a), &codec_slots(&b)));
        std::fs::remove_dir_all(base).unwrap();
    }
}
