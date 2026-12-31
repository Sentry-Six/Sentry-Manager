//! src/main/converter/scanner.js (scanTeslaFootage, compareScanPaths) and
//! src/shared/teslaFilename.mjs parseTeslaFilename: the clips and event
//! files of a footage folder, in the order Node finds them (the sequential
//! walk; Node's look-ahead variant makes the same decisions in the same order).

use super::error::{CError, CResult};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtOrd};

pub const GROUPS: [&str; 3] = ["RecentClips", "SavedClips", "SentryClips"];
/// Clips in no Tesla clip folder (an app's imports, a hand-made copy): converted only when
/// `includedGroups` names them, or when it is not set at all.
pub const OTHER: &str = "OtherClips";
pub const DEFAULT_GROUP_ORDER: [&str; 3] = ["SavedClips", "SentryClips", "RecentClips"];

pub fn canonical_group(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    GROUPS.iter().copied().find(|g| g.to_lowercase() == lower)
}

/// String comparison as JS `<` does it (UTF-16 code units).
pub fn js_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// parseTeslaFilename: /^(\d{4}-\d{2}-\d{2})_(\d{2}-\d{2}-\d{2})-(.+)\.mp4$/i
pub fn parse_tesla_filename(name: &str) -> Option<(String, String)> {
    let b = name.as_bytes();
    let d = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_digit());
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    let date_ok = (0..4).all(d) && at(4, b'-') && d(5) && d(6) && at(7, b'-') && d(8) && d(9);
    let time_ok = at(10, b'_') && d(11) && d(12) && at(13, b'-') && d(14) && d(15) && at(16, b'-') && d(17) && d(18) && at(19, b'-');
    if !date_ok || !time_ok || b.len() < 25 || !b[b.len() - 4..].eq_ignore_ascii_case(b".mp4") || !name.is_char_boundary(b.len() - 4) {
        return None;
    }
    let camera_raw = &name[20..b.len() - 4];
    if camera_raw.is_empty() || camera_raw.contains('\n') || camera_raw.contains('\r') || camera_raw.contains('\u{2028}') || camera_raw.contains('\u{2029}') {
        return None;
    }
    let camera = camera_raw.to_lowercase();
    let camera = match camera.as_str() {
        "left" => "left_repeater".to_string(),
        "right" => "right_repeater".to_string(),
        _ => camera,
    };
    Some((format!("{}_{}", &name[0..10], &name[11..19]), camera))
}

fn classify_event_asset(name: &str, group: Option<&str>, group_rel: &[String]) -> Option<&'static str> {
    if !matches!(group, Some("SavedClips") | Some("SentryClips")) || group_rel.is_empty() {
        return None;
    }
    let lower = name.to_lowercase();
    if lower == "event.json" {
        return Some("event-json");
    }
    if lower == "event.mp4" {
        return Some("event-video");
    }
    let image = |stem: &str| ["png", "jpg", "jpeg", "webp"].iter().any(|e| name.eq_ignore_ascii_case(&format!("{stem}.{e}")));
    if image("event") || image("thumb") || image("thumbnail") {
        return Some("thumbnail");
    }
    None
}

/// path.resolve (lexical)
pub fn resolve(p: &Path) -> PathBuf {
    super::owned::resolve(p)
}

fn same_or_descendant(root: &Path, candidate: &Path) -> bool {
    resolve(candidate).starts_with(resolve(root))
}

/// normalizeGroupOrder
pub fn group_order(v: Option<&Value>) -> CResult<Vec<&'static str>> {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Ok(DEFAULT_GROUP_ORDER.to_vec()) };
    let bad = || CError::type_error("groupOrder must contain each Tesla clip group exactly once");
    let a = v.as_array().ok_or_else(bad)?;
    let mut out = Vec::new();
    for g in a {
        let s = g.as_str().ok_or_else(bad)?;
        let Some(found) = GROUPS.iter().copied().find(|x| *x == s) else { return Err(bad()) };
        if out.contains(&found) {
            return Err(bad());
        }
        out.push(found);
    }
    if out.len() != 3 {
        return Err(bad());
    }
    Ok(out)
}

/// compareScanPaths(left, right, groupOrder)
pub fn compare_scan_paths(left: &str, right: &str, order: &[&str]) -> Ordering {
    let rank = |g: &str| order.iter().position(|x| *x == g).unwrap_or(0) as i64;
    let a: Vec<&str> = left.split('/').collect();
    let b: Vec<&str> = right.split('/').collect();
    for i in 0..a.len().min(b.len()) {
        if a[i] == b[i] {
            continue;
        }
        match (canonical_group(a[i]), canonical_group(b[i])) {
            (Some(l), Some(r)) => {
                let d = rank(l) - rank(r);
                return if d != 0 { d.cmp(&0) } else { js_cmp(a[i], b[i]) };
            }
            (Some(_), None) => return Ordering::Less,
            (None, Some(_)) => return Ordering::Greater,
            _ => return js_cmp(a[i], b[i]),
        }
    }
    a.len().cmp(&b.len())
}

/// A clip or event file the scan found (ino 0: not looked at, see [`Light`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Discovered {
    pub value: Value,
    pub ino: u64,
}

/// What the scan asks before each listing (retryOperation): the job waits
/// out an outage there.
pub type Retry<'a> = &'a dyn Fn(&Path, &mut dyn FnMut() -> std::io::Result<Vec<fs::DirEntry>>) -> std::io::Result<Vec<fs::DirEntry>>;

fn cancelled() -> CError {
    CError::new("CANCELLED", "cancelled")
}

fn io_err(e: std::io::Error) -> CError {
    CError::from(e)
}

/// A folder with BACKUP- names (any case), shown to the replace job's tidy before any of
/// its entries is yielded: the folder as walked, the same folder below the share's real
/// root, its path below the source root, and the names. True: it changed (listed again).
pub struct TidyDir<'a> {
    pub dir: &'a Path,
    pub real_root: &'a Path,
    pub real_dir: PathBuf,
    pub rel: String,
    pub found: Vec<super::leftovers::Found>,
}
pub type Tidy<'a> = &'a dyn Fn(&TidyDir) -> bool;

/// A directory discovery can actually enter, with the same file and group
/// classification as the worker. Folder inventory only needs capture names.
pub(super) struct ScanFolder<'a> {
    pub dir: &'a Path,
    group: Option<&'static str>,
    group_rel: &'a [String],
    entries: &'a [(String, fs::FileType)],
}

impl ScanFolder<'_> {
    pub fn needs_access(&self, copies_assets: bool, window: Option<&super::keep_recent::Window<'_>>) -> bool {
        self.entries.iter().any(|(name, ty)| {
            if !ty.is_file() || name.starts_with('.') || crate::footage::is_converter_artifact(name) { return false; }
            if let Some((stamp, _)) = parse_tesla_filename(name) {
                return !window.is_some_and(|w| w.protects_stamp(Some(&stamp)));
            }
            copies_assets && classify_event_asset(name, self.group, self.group_rel).is_some()
                && !window.is_some_and(|w| w.protects_folder(self.group_rel.first().map(String::as_str)))
        })
    }
}

/// What automatic conversion's check already knows (scan_light): in a folder whose modified time
/// is the one of the last check, a clip that `known` answers for is not looked at.
pub struct Light<'a> {
    /// the folders' times at the last whole check, by their path below the source root; None:
    /// every file is looked at
    pub times: Option<&'a HashMap<String, f64>>,
    /// a clip's (sourceBytes, mtimeMs) by its path below the source root; None: look at it
    pub known: &'a dyn Fn(&str) -> Option<(Value, Value)>,
    /// the folders' times now, each read before its folder was listed
    pub now: std::cell::RefCell<HashMap<String, f64>>,
}

struct Walk<'a> {
    included: Vec<&'static str>,
    include_other: bool,
    order: Vec<&'static str>,
    source_root: PathBuf,
    source_real: PathBuf,
    root_group: Option<&'static str>,
    destination: Option<(PathBuf, PathBuf)>,
    dest_abs_inside: bool,
    dest_real_inside: bool,
    cancel: Option<&'a AtomicBool>,
    retry: Option<Retry<'a>>,
    tidy: Option<Tidy<'a>>,
    issue: &'a dyn Fn(&Path, &std::io::Error),
    visit: Option<&'a dyn Fn(&Path)>,
    folders: Option<&'a dyn Fn(ScanFolder<'_>)>,
    light: Option<&'a Light<'a>>,
}

fn vanished(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

/// A folder this server may not open (not the source root): left out, as the footage scan
/// does, and said once in the log.
fn denied(e: &std::io::Error, dir: &Path) -> bool {
    static SAID: std::sync::Mutex<Option<std::collections::HashSet<PathBuf>>> = std::sync::Mutex::new(None);
    if e.kind() != std::io::ErrorKind::PermissionDenied {
        return false;
    }
    let new = {
        let mut g = SAID.lock().unwrap_or_else(|p| p.into_inner());
        let said = g.get_or_insert_with(Default::default);
        said.len() < 4096 && said.insert(dir.to_path_buf())
    };
    if new {
        super::say::warn_each("unread-folder", format!("[CONVERTER] {dir:?} may not be read by this server, so it is left out ({e})"));
    }
    true
}

/// Whether a clip's path below the source root goes through a folder the scans leave out
/// (a NAS recycle bin or snapshot).
pub fn in_system_folder(rel: &str) -> bool {
    rel.rsplit_once('/').is_some_and(|(dirs, _)| dirs.split('/').any(crate::footage::should_skip_dir))
}

impl<'a> Walk<'a> {
    fn aborted(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(AtOrd::SeqCst))
    }
    fn list_with(&self, dir: &Path, issue: &dyn Fn(&Path, &std::io::Error)) -> std::io::Result<Vec<fs::DirEntry>> {
        let mut op = || -> std::io::Result<Vec<fs::DirEntry>> {
            let mut entries=vec![];
            for e in fs::read_dir(dir)? {match e {Ok(e)=>entries.push(e),Err(e)=>issue(dir,&e)}}
            Ok(entries)
        };
        match self.retry {
            Some(r) => r(dir, &mut op),
            None => op(),
        }
    }
    fn entry_order(&self, a: &str, b: &str) -> Ordering {
        let rank = |g: &str| self.order.iter().position(|x| *x == g).unwrap_or(0);
        match (canonical_group(a), canonical_group(b)) {
            (Some(l), Some(r)) => rank(l).cmp(&rank(r)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => js_cmp(a, b),
        }
    }
    /// The folder's entries in scan order; None: it vanished (not the source root).
    fn listed(&self, dir: &Path) -> CResult<Option<Vec<(String, fs::FileType)>>> {
        self.listed_with(dir, self.issue)
    }
    fn listed_with(&self, dir: &Path, issue: &dyn Fn(&Path, &std::io::Error)) -> CResult<Option<Vec<(String, fs::FileType)>>> {
        let entries = match self.list_with(dir, issue) {
            Ok(e) => e,
            Err(e) if dir != self.source_root && !self.aborted() => { denied(&e, dir); issue(dir,&e); return Ok(None); },
            Err(e) => return Err(CError::new(super::owned::errno_code(&e),format!("Unreadable source root {}: {e}",dir.display()))),
        };
        let mut named: Vec<(String, fs::FileType)> = Vec::new();
        for e in entries {
            let t = match e.file_type() {Ok(t)=>t,Err(err)=>{issue(&e.path(),&err);continue;}};
            named.push((e.file_name().to_string_lossy().to_string(), t));
        }
        // (Array.prototype.sort is stable; equal group ranks keep the listing's order)
        named.sort_by(|a, b| self.entry_order(&a.0, &b.0));
        Ok(Some(named))
    }
    fn walk(&self, dir: &Path, rel: &[String], group: Option<&'static str>, group_rel: &[String], out: &mut dyn FnMut(Discovered) -> bool) -> CResult<bool> {
        if self.aborted() {
            return Err(cancelled());
        }
        if let Some(visit)=self.visit {visit(dir);}
        // (read before the listing: a clip that comes in between changes the time again)
        let time = self.light.and_then(|_| match fs::metadata(dir) {
            Ok(m) => Some(super::jobstore::mtime_ms(&m)),
            Err(e) => { (self.issue)(dir, &e); None }
        });
        let mut named = match self.listed(dir)? {
            Some(n) => n,
            None => return Ok(true),
        };
        let mut unchanged = None;
        if let (Some(light), Some(time)) = (self.light, time) {
            let key = rel.join("/");
            if light.times.is_some_and(|t| t.get(&key) == Some(&time)) {
                unchanged = Some(light);
            }
            light.now.borrow_mut().insert(key, time);
        }
        if let Some(tidy) = self.tidy.filter(|_| group.is_some() || self.include_other) {
            let found: Vec<super::leftovers::Found> = named
                .iter()
                .filter(|(n, _)| super::leftovers::is_leftover_name(n))
                .map(|(n, t)| super::leftovers::Found {
                    name: n.clone(),
                    kind: if t.is_symlink() { super::leftovers::Kind::Link } else if t.is_dir() { super::leftovers::Kind::Dir } else if t.is_file() { super::leftovers::Kind::File } else { super::leftovers::Kind::Other },
                })
                .collect();
            if !found.is_empty() {
                let real_dir = rel.iter().fold(self.source_real.clone(), |p, n| p.join(n));
                let changed = tidy(&TidyDir { dir, real_root: &self.source_real, real_dir, rel: rel.join("/"), found });
                if changed {
                    // (an original put back at its name is found in this same run)
                    named = match self.listed(dir)? {
                        Some(n) => n,
                        None => return Ok(true),
                    };
                }
            }
        }
        // (files outside the chosen groups are never converted, so their folder needs no access)
        if let Some(folders) = self.folders.filter(|_| group.is_some() || self.include_other) {
            folders(ScanFolder { dir, group, group_rel, entries: &named });
        }
        for (name, t) in named {
            if self.aborted() {
                return Err(cancelled());
            }
            if self.folders.is_some() && !t.is_dir() { continue; }
            if t.is_file() && crate::footage::is_converter_artifact(&name) {
                continue;
            }
            if name.starts_with('.') {
                continue;
            }
            let child = dir.join(&name);
            let mut child_rel = rel.to_vec();
            child_rel.push(name.clone());
            if t.is_symlink() {
                continue;
            }
            if t.is_dir() {
                // (a NAS recycle bin, snapshots, lost+found: the footage scan's own rule)
                if crate::footage::should_skip_dir(&name) {
                    continue;
                }
                let child_group = group.or_else(|| canonical_group(&name));
                if child_group.is_some_and(|g| !self.included.contains(&g)) {
                    continue;
                }
                let real = match fs::canonicalize(&child) {
                    Ok(r) => r,
                    Err(e) => {(self.issue)(&child,&e);continue;},
                };
                if !same_or_descendant(&self.source_real, &real) {
                    continue;
                }
                if let Some((abs, dreal)) = &self.destination {
                    if (self.dest_abs_inside && same_or_descendant(abs, &child)) || (self.dest_real_inside && same_or_descendant(dreal, &real)) {
                        continue;
                    }
                }
                let next_group_rel: Vec<String> = match child_group {
                    Some(_) if group.is_some() => {
                        let mut g = group_rel.to_vec();
                        g.push(name.clone());
                        g
                    }
                    _ => vec![],
                };
                if !self.walk(&child, &child_rel, child_group, &next_group_rel, out)? {
                    return Ok(false);
                }
                continue;
            }
            if !t.is_file() {
                continue;
            }
            if group.is_none() && !self.include_other {
                continue;
            }
            let parsed = parse_tesla_filename(&name);
            let asset = classify_event_asset(&name, group, group_rel);
            if parsed.is_none() && asset.is_none() {
                continue;
            }
            let rel_path = child_rel.join("/");
            let (size, mtime, ino) = match unchanged.and_then(|light| (light.known)(&rel_path)) {
                Some((size, mtime)) => (size, mtime, 0),
                None => {
                    // (the folder's real path was checked before it was listed, and a link put in the
                    // clip's place is not followed: the clip is in that folder)
                    let st = match fs::symlink_metadata(&child) {
                        Ok(st) => st,
                        Err(e) => {
                            (self.issue)(&child, &e);
                            continue;
                        }
                    };
                    if !st.is_file() {
                        continue;
                    }
                    (json!(st.len()), super::jobstore::normalize::num(super::jobstore::mtime_ms(&st)), st.ino())
                }
            };
            let event_id = match group {
                Some("SavedClips") | Some("SentryClips") if !group_rel.is_empty() => Value::from(group_rel[0].clone()),
                _ => Value::Null,
            };
            let mut item = Map::new();
            item.insert("kind".into(), json!(if parsed.is_some() { "video" } else { "asset" }));
            item.insert("group".into(), group.map(Value::from).unwrap_or(Value::Null));
            item.insert("eventId".into(), event_id);
            item.insert("relativePath".into(), json!(rel_path));
            item.insert("sourcePath".into(), json!(child.to_string_lossy()));
            item.insert("sourceBytes".into(), size);
            item.insert("mtimeMs".into(), mtime);
            if let Some((ts, camera)) = parsed {
                item.insert("timestampKey".into(), json!(ts));
                item.insert("camera".into(), json!(camera));
            } else {
                item.insert("assetType".into(), json!(asset.unwrap()));
            }
            if !out(Discovered { value: Value::Object(item), ino }) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// resolveDestinationRoot: its path, and its real path (the missing part
/// appended to its deepest existing folder's real path).
fn resolve_destination(dest: &str) -> CResult<(PathBuf, PathBuf)> {
    let abs = resolve(Path::new(dest));
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut existing = abs.clone();
    loop {
        match fs::canonicalize(&existing) {
            Ok(real) => {
                let mut r = real;
                for m in &missing {
                    r.push(m);
                }
                return Ok((abs, r));
            }
            Err(e) if vanished(&e) => {
                if fs::symlink_metadata(&existing).is_ok() {
                    return Err(CError::new("UNSAFE_DESTINATION_PATH", format!("Destination path cannot be resolved safely: {}", existing.display())));
                }
                let Some(parent) = existing.parent().map(Path::to_path_buf) else { return Err(io_err(e)) };
                missing.insert(0, existing.file_name().unwrap_or_default().to_os_string());
                existing = parent;
            }
            Err(e) => return Err(io_err(e)),
        }
    }
}

/// scanTeslaFootage(config): calls `out` for each clip in scan order until
/// it returns false.
pub fn scan(config: &Value, cancel: Option<&AtomicBool>, retry: Option<Retry>, out: &mut dyn FnMut(Discovered) -> bool) -> CResult<()> {
    scan_tidy(config, cancel, retry, None, out)
}

/// scan, with `tidy` shown each folder's BACKUP- names first (replace jobs).
pub fn scan_tidy(config: &Value, cancel: Option<&AtomicBool>, retry: Option<Retry>, tidy: Option<Tidy>, out: &mut dyn FnMut(Discovered) -> bool) -> CResult<()> {
    scan_reporting(config, cancel, retry, tidy, &log_issue, None, out)
}

fn log_issue(p: &Path, e: &std::io::Error) {
    super::service::log_line(format!("[CONVERTER] Discovery skipped {}: {}: {e}", p.display(), super::owned::errno_code(e)));
}

/// Only the automatic check may reuse a clip's size and time (inode 0). Job
/// discovery and folder inventory still walk the selected folders directly.
/// False means the walk ended early or skipped an unreadable entry. Other
/// clips still reach the caller, but this walk cannot establish a baseline.
pub fn scan_light(config: &Value, cancel: Option<&AtomicBool>, light: &Light, out: &mut dyn FnMut(Discovered) -> bool) -> CResult<bool> {
    let complete = std::cell::Cell::new(true);
    let issue = |p: &Path, e: &std::io::Error| {
        complete.set(false);
        log_issue(p, e);
    };
    let Some(mut w) = walk_for(config, cancel, None, None, &issue, None, None)? else { return Ok(true) };
    w.light = Some(light);
    Ok(w.walk(&w.source_root, &[], w.root_group, &[], out)? && complete.get())
}

pub fn scan_reporting(config:&Value,cancel:Option<&AtomicBool>,retry:Option<Retry>,tidy:Option<Tidy>,issue:&dyn Fn(&Path,&std::io::Error),visit:Option<&dyn Fn(&Path)>,out:&mut dyn FnMut(Discovered)->bool)->CResult<()> {
    scan_with(config, cancel, retry, tidy, issue, visit, None, out)
}

/// Folder listings in flight at once while checking folders. On a network
/// share one listing is a run of round trips, so listing the selected folders
/// one after another took minutes on a NAS.
const FOLDER_LISTERS: usize = 8;

/// Every selected folder with its entries, in no particular order, listed by
/// up to FOLDER_LISTERS threads. The folders visited and what each one is
/// given are those of the scanner's own walk (`scan_folders_in_order`).
pub(super) fn scan_folders(config: &Value, issue: &(dyn Fn(&Path, &std::io::Error) + Sync), folders: &(dyn Fn(ScanFolder<'_>) + Sync)) -> CResult<()> {
    use std::collections::VecDeque;
    use std::sync::{Condvar, Mutex};
    let no_issue = |_: &Path, _: &std::io::Error| {};
    let Some(w) = walk_for(config, None, None, None, &no_issue, None, None)? else { return Ok(()) };
    let first = Job { dir: w.source_root.clone(), rel: vec![], group: w.root_group, group_rel: vec![] };
    let lister = Lister { included: w.included, include_other: w.include_other, order: w.order, source_root: w.source_root, source_real: w.source_real, destination: w.destination, dest_abs_inside: w.dest_abs_inside, dest_real_inside: w.dest_real_inside, issue, folders };
    // (folders still to list, folders being listed)
    let work = Mutex::new((VecDeque::from([first]), 0usize));
    let changed = Condvar::new();
    let failed: Mutex<Option<CError>> = Mutex::new(None);
    // A panic in a folder (or a callback) stops every lister and is raised again here.
    let panicked: Mutex<Option<Box<dyn std::any::Any + Send>>> = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..FOLDER_LISTERS {
            scope.spawn(|| loop {
                let job = {
                    let mut g = work.lock().unwrap();
                    loop {
                        if failed.lock().unwrap().is_some() || panicked.lock().unwrap().is_some() { return; }
                        if let Some(job) = g.0.pop_front() { g.1 += 1; break job; }
                        if g.1 == 0 { changed.notify_all(); return; }
                        g = changed.wait(g).unwrap();
                    }
                };
                let children = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lister.visit(&job))) {
                    Ok(Ok(c)) => c,
                    Ok(Err(e)) => { failed.lock().unwrap().get_or_insert(e); Vec::new() }
                    Err(p) => { panicked.lock().unwrap().get_or_insert(p); Vec::new() }
                };
                let mut g = work.lock().unwrap();
                g.1 -= 1;
                g.0.extend(children);
                changed.notify_all();
            });
        }
    });
    if let Some(p) = panicked.into_inner().unwrap() { std::panic::resume_unwind(p); }
    match failed.into_inner().unwrap() { Some(e) => Err(e), None => Ok(()) }
}

/// The scanner's own walk over the folders, one at a time and in scan order.
#[cfg(test)]
pub(super) fn scan_folders_in_order(config: &Value, issue: &dyn Fn(&Path, &std::io::Error), folders: &dyn Fn(ScanFolder<'_>)) -> CResult<()> {
    scan_with(config, None, None, None, issue, None, Some(folders), &mut |_| true)
}

struct Job { dir: PathBuf, rel: Vec<String>, group: Option<&'static str>, group_rel: Vec<String> }

struct Lister<'a> {
    included: Vec<&'static str>,
    include_other: bool,
    order: Vec<&'static str>,
    source_root: PathBuf,
    source_real: PathBuf,
    destination: Option<(PathBuf, PathBuf)>,
    dest_abs_inside: bool,
    dest_real_inside: bool,
    issue: &'a (dyn Fn(&Path, &std::io::Error) + Sync),
    folders: &'a (dyn Fn(ScanFolder<'_>) + Sync),
}

impl Lister<'_> {
    /// Walk::listed without retries: the entries in scan order; None when a
    /// folder other than the source root cannot be read.
    fn listed(&self, dir: &Path) -> CResult<Option<Vec<(String, fs::FileType)>>> {
        let read = fs::read_dir(dir).and_then(|it| {
            let mut entries = vec![];
            for e in it { match e { Ok(e) => entries.push(e), Err(e) => (self.issue)(dir, &e) } }
            Ok(entries)
        });
        let entries = match read {
            Ok(e) => e,
            Err(e) if dir != self.source_root => { denied(&e, dir); (self.issue)(dir, &e); return Ok(None); }
            Err(e) => return Err(CError::new(super::owned::errno_code(&e), format!("Unreadable source root {}: {e}", dir.display()))),
        };
        let mut named: Vec<(String, fs::FileType)> = Vec::new();
        for e in entries {
            let t = match e.file_type() { Ok(t) => t, Err(err) => { (self.issue)(&e.path(), &err); continue; } };
            named.push((e.file_name().to_string_lossy().to_string(), t));
        }
        let rank = |g: &str| self.order.iter().position(|x| *x == g).unwrap_or(0);
        named.sort_by(|a, b| match (canonical_group(&a.0), canonical_group(&b.0)) {
            (Some(l), Some(r)) => rank(l).cmp(&rank(r)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => js_cmp(&a.0, &b.0),
        });
        Ok(Some(named))
    }
    /// Lists one folder, hands it to `folders` and returns the subfolders the
    /// walk enters (the same choices as Walk::walk makes for a folder check).
    fn visit(&self, job: &Job) -> CResult<Vec<Job>> {
        let named = match self.listed(&job.dir)? {
            Some(n) => n,
            None => return Ok(vec![]),
        };
        if job.group.is_some() || self.include_other {
            (self.folders)(ScanFolder { dir: &job.dir, group: job.group, group_rel: &job.group_rel, entries: &named });
        }
        let mut next = vec![];
        for (name, t) in named {
            if !t.is_dir() || crate::footage::should_skip_dir(&name) { continue; }
            let child = job.dir.join(&name);
            let child_group = job.group.or_else(|| canonical_group(&name));
            if child_group.is_some_and(|g| !self.included.contains(&g)) { continue; }
            let real = match fs::canonicalize(&child) {
                Ok(r) => r,
                Err(e) => { (self.issue)(&child, &e); continue; }
            };
            if !same_or_descendant(&self.source_real, &real) { continue; }
            if let Some((abs, dreal)) = &self.destination {
                if (self.dest_abs_inside && same_or_descendant(abs, &child)) || (self.dest_real_inside && same_or_descendant(dreal, &real)) { continue; }
            }
            let group_rel = match child_group {
                Some(_) if job.group.is_some() => { let mut g = job.group_rel.clone(); g.push(name.clone()); g }
                _ => vec![],
            };
            let mut rel = job.rel.clone();
            rel.push(name);
            next.push(Job { dir: child, rel, group: child_group, group_rel });
        }
        Ok(next)
    }
}

fn scan_with(config:&Value,cancel:Option<&AtomicBool>,retry:Option<Retry>,tidy:Option<Tidy>,issue:&dyn Fn(&Path,&std::io::Error),visit:Option<&dyn Fn(&Path)>,folders:Option<&dyn Fn(ScanFolder<'_>)>,out:&mut dyn FnMut(Discovered)->bool)->CResult<()> {
    let Some(w) = walk_for(config, cancel, retry, tidy, issue, visit, folders)? else { return Ok(()) };
    let root = w.source_root.clone();
    w.walk(&root, &[], w.root_group, &[], out)?;
    Ok(())
}

/// The walk scan_with makes for `config`; None: the source root is a group that is not included.
fn walk_for<'a>(config:&Value,cancel:Option<&'a AtomicBool>,retry:Option<Retry<'a>>,tidy:Option<Tidy<'a>>,issue:&'a dyn Fn(&Path,&std::io::Error),visit:Option<&'a dyn Fn(&Path)>,folders:Option<&'a dyn Fn(ScanFolder<'_>)>)->CResult<Option<Walk<'a>>> {
    let Some(root) = config.get("sourceRoot").and_then(Value::as_str).filter(|s| !s.is_empty()) else { return Err(CError::type_error("sourceRoot is required")) };
    let mut include_other = false;
    let included: Vec<&'static str> = match config.get("includedGroups") {
        None | Some(Value::Null) => {
            include_other = true;
            GROUPS.to_vec()
        }
        Some(Value::Array(a)) => {
            let mut v = Vec::new();
            for g in a {
                let name = g.as_str().unwrap_or("");
                if name == OTHER {
                    include_other = true;
                    continue;
                }
                let Some(c) = canonical_group(name) else { return Err(CError::type_error(format!("Unknown Tesla clip group: {name}"))) };
                if !v.contains(&c) {
                    v.push(c);
                }
            }
            v
        }
        _ => return Err(CError::type_error("includedGroups must be an array")),
    };
    let order = group_order(config.get("groupOrder"))?;
    let source_root = resolve(Path::new(root));
    let source_real = fs::canonicalize(&source_root).map_err(|e|CError::new(super::owned::errno_code(&e),format!("Unreadable source root {}: {e}",source_root.display())))?;
    let destination = match config.get("destinationRoot").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(d) => Some(resolve_destination(d)?),
        None => None,
    };
    let root_group = source_root.file_name().and_then(|n| canonical_group(&n.to_string_lossy()));
    if root_group.is_some_and(|g| !included.contains(&g)) {
        return Ok(None);
    }
    if let Some((abs, real)) = &destination {
        if *abs == source_root || *real == source_real {
            return Err(CError::type_error("destinationRoot must differ from sourceRoot"));
        }
    }
    let dest_abs_inside = destination.as_ref().is_some_and(|(a, _)| same_or_descendant(&source_root, a));
    let dest_real_inside = destination.as_ref().is_some_and(|(_, r)| same_or_descendant(&source_real, r));
    Ok(Some(Walk { included, include_other, order, source_root, source_real, root_group, destination, dest_abs_inside, dest_real_inside, cancel, retry, tidy, issue, visit, folders, light: None }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parallel folder check visits the folders the scanner's own walk
    /// visits, with the same entries and groups, and reports the same issues.
    #[test]
    fn parallel_folder_listing_matches_the_walk() {
        use std::collections::BTreeSet;
        use std::os::unix::fs::{symlink, PermissionsExt};
        use std::sync::Mutex;
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path().join("car");
        let outside = temp.path().join("outside");
        fs::create_dir_all(outside.join("2024-01-01_00-00-00")).unwrap();
        for d in ["SavedClips/2024-02-01_10-00-00", "SentryClips/2024-03-01_11-00-00", "SentryClips/2024-03-02_12-00-00/nested",
                  "RecentClips/2024-04-01", "sentryclips/2024-05-01_09-00-00", "Other/stuff", ".hidden/x", "SentryClips/.trash", "copies/SentryClips/a", "copies/RecentClips/2024-06-01"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["SavedClips/2024-02-01_10-00-00/2024-02-01_09-59-00-front.mp4", "SavedClips/2024-02-01_10-00-00/event.json",
                  "SentryClips/2024-03-01_11-00-00/2024-03-01_10-59-00-back.mp4", "RecentClips/2024-04-01/2024-04-01_08-00-00-front.mp4", "top.txt"] {
            fs::write(root.join(f), b"x").unwrap();
        }
        symlink(&outside, root.join("SentryClips/escape")).unwrap();
        symlink(root.join("SavedClips"), root.join("SavedAgain")).unwrap();
        let locked = root.join("SentryClips/2024-03-02_12-00-00/nested");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let dest = root.join("copies").to_string_lossy().into_owned();
        let configs = [
            json!({"sourceRoot": root.to_string_lossy(), "includedGroups": ["SavedClips", "SentryClips"]}),
            json!({"sourceRoot": root.to_string_lossy()}),
            json!({"sourceRoot": root.to_string_lossy(), "includedGroups": ["RecentClips"], "destinationRoot": dest}),
            json!({"sourceRoot": root.join("SentryClips").to_string_lossy(), "includedGroups": ["SentryClips"]}),
            json!({"sourceRoot": root.join("SentryClips").to_string_lossy(), "includedGroups": ["SavedClips"]}),
        ];
        type Seen = BTreeSet<(String, Option<&'static str>, Vec<String>, Vec<String>)>;
        let record = |seen: &Mutex<Seen>, f: ScanFolder<'_>| {
            let names = f.entries.iter().map(|(n, t)| format!("{n}:{}", t.is_dir())).collect();
            seen.lock().unwrap().insert((f.dir.to_string_lossy().into_owned(), f.group, f.group_rel.to_vec(), names));
        };
        for config in configs {
            let (a, b) = (Mutex::new(Seen::new()), Mutex::new(Seen::new()));
            let (ia, ib) = (Mutex::new(BTreeSet::new()), Mutex::new(BTreeSet::new()));
            scan_folders_in_order(&config, &|p, _| { ia.lock().unwrap().insert(p.to_path_buf()); }, &|f| record(&a, f)).unwrap();
            scan_folders(&config, &|p, _| { ib.lock().unwrap().insert(p.to_path_buf()); }, &|f| record(&b, f)).unwrap();
            assert_eq!(a.into_inner().unwrap(), b.into_inner().unwrap(), "{config}");
            assert_eq!(ia.into_inner().unwrap(), ib.into_inner().unwrap(), "{config}");
        }
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_panic_while_listing_is_raised_instead_of_hanging() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        for i in 0..40 { fs::create_dir_all(temp.path().join(format!("SentryClips/2024-01-{:02}_00-00-00", i % 28 + 1)).join(i.to_string())).unwrap(); }
        let config = json!({"sourceRoot": temp.path().to_string_lossy()});
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // one lister panics; the others must not wait forever for its folder
            let once = std::sync::atomic::AtomicBool::new(false);
            let r = std::panic::catch_unwind(|| scan_folders(&config, &|_, _| {}, &|f| if f.group_rel.len() == 1 && !once.swap(true, AtOrd::SeqCst) { panic!("boom") }));
            let _ = tx.send(r.is_err());
        });
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(20)), Ok(true), "the panic must reach the caller");
    }

    #[test]
    fn parallel_folder_listing_fails_like_the_walk_on_a_missing_root() {
        let config = json!({"sourceRoot": "/no/such/footage/root"});
        let walk = scan_folders_in_order(&config, &|_, _| {}, &|_| {}).unwrap_err();
        let par = scan_folders(&config, &|_, _| {}, &|_| {}).unwrap_err();
        assert_eq!(format!("{walk:?}"), format!("{par:?}"));
    }

    #[test]
    fn names_and_order() {
        assert_eq!(parse_tesla_filename("2026-10-20_07-44-14-front.mp4"), Some(("2026-10-20_07-44-14".into(), "front".into())));
        assert_eq!(parse_tesla_filename("2026-10-20_07-44-14-LEFT.MP4"), Some(("2026-10-20_07-44-14".into(), "left_repeater".into())));
        assert_eq!(parse_tesla_filename("2026-10-20_07-44-14-.mp4"), None);
        assert_eq!(parse_tesla_filename("2026-10-20-07-44-14-front.mp4"), None);
        let order = DEFAULT_GROUP_ORDER;
        assert_eq!(compare_scan_paths("SavedClips/a/x.mp4", "RecentClips/x.mp4", &order), Ordering::Less);
        assert_eq!(compare_scan_paths("SentryClips/a", "SentryClips/a/x.mp4", &order), Ordering::Less);
        assert_eq!(compare_scan_paths("SentryClips/b/x.mp4", "SentryClips/a/x.mp4", &order), Ordering::Greater);
        assert_eq!(compare_scan_paths("x", "x", &order), Ordering::Equal);
    }

    /// The same folder scanned by this scanner answers as Node's scanner
    /// (src/main/converter/scanner.js, through lean/parity/converterScan.js)
    /// answered: tests/fixtures/node-reference/converter-scan.json. Every
    /// file gets a fixed time; the inode numbers are this run's, put into
    /// Node's answer for the same file.
    /// SentryClips and sentryclips are one group, so they are walked in the
    /// order the disk lists them (Node's stable sort does the same): Node's
    /// answer has the recording disk's order. Put in this disk's, and the
    /// pairwise comparisons in the same order; nothing else moves.
    fn listing_order(root: &Path, theirs: &mut Value) {
        let listed: Vec<String> = fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        let tied = ["SentryClips", "sentryclips"];
        let top = |i: &Value| i.get("relativePath").and_then(Value::as_str).map(|p| p.split('/').next().unwrap().to_string());
        let place = |i: &Value| top(i).filter(|t| tied.contains(&t.as_str())).and_then(|t| listed.iter().position(|l| *l == t));
        let paths = |items: &[Value]| -> Vec<String> { items.iter().filter_map(|i| i.get("relativePath").and_then(Value::as_str).map(String::from)).collect() };
        let mut items = theirs["items"].as_array().unwrap().clone();
        let before = paths(&items);
        // the tied folders' items are one run (the same rank): sort that run by the listing, stably
        let Some(start) = items.iter().position(|i| place(i).is_some()) else { return };
        let end = start + items[start..].iter().take_while(|i| place(i).is_some()).count();
        assert!(items[end..].iter().all(|i| place(i).is_none()), "the tied folders' items are together");
        items[start..end].sort_by_key(|i| place(i).unwrap());
        let after = paths(&items);
        if after == before {
            return;
        }
        let n = before.len();
        let compared = theirs["compared"].as_array().unwrap();
        assert_eq!(compared.len(), n * n);
        let at = |p: &String| before.iter().position(|b| b == p).unwrap();
        let reordered: Vec<Value> = after.iter().flat_map(|a| after.iter().map(move |b| (a, b))).map(|(a, b)| compared[at(a) * n + at(b)].clone()).collect();
        theirs["items"] = Value::Array(items);
        theirs["compared"] = Value::Array(reordered);
    }

    /// The Node scanner took clips in no Tesla clip folder whatever the selection; here a
    /// selection that does not name Other leaves them out (and their row of `compared`).
    fn other_opt_in(config: &Value, theirs: &mut Value) {
        let Some(groups) = config.get("includedGroups").and_then(Value::as_array) else { return };
        if groups.iter().any(|g| g == OTHER) {
            return;
        }
        let items = theirs["items"].as_array().cloned().unwrap_or_default();
        let keep: Vec<usize> = (0..items.len()).filter(|&i| !items[i]["group"].is_null() || items[i].get("error").is_some()).collect();
        if keep.len() == items.len() {
            return;
        }
        let n = items.len();
        let compared = theirs["compared"].as_array().cloned().unwrap_or_default();
        let paths = items.iter().filter(|i| i.get("relativePath").is_some()).count();
        theirs["items"] = Value::Array(keep.iter().map(|&i| items[i].clone()).collect());
        if compared.len() == paths * paths && paths == n {
            theirs["compared"] = Value::Array(keep.iter().flat_map(|&a| keep.iter().map(move |&b| (a, b))).map(|(a, b)| compared[a * n + b].clone()).collect());
        }
    }

    #[test]
    fn clips_in_no_clip_folder_are_converted_only_when_other_is_chosen() {
        let base = std::env::temp_dir().join(format!("lean-scan-other-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("TeslaCam");
        for f in ["SavedClips/2026-10-19_10-00-00/2026-10-19_09-59-00-front.mp4", "Imported/2026-01-02_13-49-16/2026-01-02_13-38-41-back.mp4", "2026-10-16_01-00-00-front.mp4"] {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"clip").unwrap();
        }
        let found = |groups: Value| {
            let mut out = Vec::new();
            scan(&json!({ "sourceRoot": root, "includedGroups": groups }), None, None, &mut |d| {
                out.push(d.value["relativePath"].as_str().unwrap().to_string());
                true
            }).unwrap();
            out.sort();
            out
        };
        assert_eq!(found(json!(["SavedClips"])), ["SavedClips/2026-10-19_10-00-00/2026-10-19_09-59-00-front.mp4"]);
        assert_eq!(found(json!(["SavedClips", "SentryClips", "RecentClips"])).len(), 1);
        assert_eq!(found(json!(["OtherClips"])), ["2026-10-16_01-00-00-front.mp4", "Imported/2026-01-02_13-49-16/2026-01-02_13-38-41-back.mp4"]);
        assert_eq!(found(json!(["SavedClips", "OtherClips"])).len(), 3);
        assert_eq!(found(Value::Null).len(), 3, "a setup that never chose groups keeps converting everything");
        let needing = |groups: Value| {
            let seen = std::sync::Mutex::new(Vec::new());
            scan_folders(&json!({ "sourceRoot": root, "includedGroups": groups }), &|_, _| {}, &|f| {
                if f.needs_access(false, None) {
                    seen.lock().unwrap().push(f.dir.strip_prefix(&root).unwrap().to_string_lossy().into_owned());
                }
            }).unwrap();
            let mut v = seen.into_inner().unwrap();
            v.sort();
            v
        };
        assert_eq!(needing(json!(["SavedClips"])), ["SavedClips/2026-10-19_10-00-00"], "folders holding only unchosen clips need no access");
        assert_eq!(needing(json!(["OtherClips"])), ["", "Imported/2026-01-02_13-49-16"]);
        assert_eq!(needing(Value::Null).len(), 3);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn parity_with_node_scanner() {
        let base = std::env::temp_dir().join(format!("lean-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("TeslaCam");
        let files = [
            "RecentClips/2026-10-20_07-44-14-front.mp4",
            "RecentClips/2026-10-20_07-44-14-LEFT_REPEATER.MP4",
            "RecentClips/2026-10-20_07-44-14-left.mp4",
            "RecentClips/notes.txt",
            "RecentClips/TEMP-H265-2026-10-20_07-44-14-front.mp4",
            "RecentClips/backup-2026-10-20_07-44-14-front.mp4",
            "SentryClips/2026-10-21_08-00-00/2026-10-21_07-59-00-back.mp4",
            "SentryClips/2026-10-21_08-00-00/event.json",
            "SentryClips/2026-10-21_08-00-00/thumb.PNG",
            "SentryClips/2026-10-21_08-00-00/event.mp4",
            "SentryClips/2026-10-21_08-00-00/.sentryusb-partial/2026-10-21_07-58-00-back.mp4",
            "SentryClips/2026-10-21_08-00-00/sub/2026-10-21_07-57-00-front.mp4",
            "SentryClips/2026-10-21_08-00-00/sub/event.json",
            "SentryClips/éclair/2026-10-21_07-56-00-front.mp4",
            "SentryClips/Zed/2026-10-21_07-55-00-front.mp4",
            "SavedClips/2026-10-19_10-00-00/2026-10-19_09-59-00-right.mp4",
            "SavedClips/2026-10-19_10-00-00/event.json",
            "sentryclips/2026-10-18_01-00-00-front.mp4",
            "Other/2026-10-17_01-00-00-front.mp4",
            "Other/event.json",
            "2026-10-16_01-00-00-front.mp4",
            ".hidden/2026-10-16_01-00-00-front.mp4",
        ];
        for (n, f) in files.iter().enumerate() {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, f.as_bytes()).unwrap();
            // a fixed time, with a fraction of a millisecond
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(1_792_000_000_000_000_000 + n as u64 * 61_000_123_457);
            fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        }
        std::os::unix::fs::symlink(root.join("RecentClips/2026-10-20_07-44-14-front.mp4"), root.join("RecentClips/2026-10-20_07-44-15-front.mp4")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("SavedClips/loop")).unwrap();
        let ino_of = |v: &mut Value| {
            for i in v.as_array_mut().into_iter().flatten() {
                if let (Some(p), Some(_)) = (i.get("sourcePath").and_then(Value::as_str), i.get("ino")) {
                    use std::os::unix::fs::MetadataExt;
                    let ino = fs::metadata(p).unwrap().ino();
                    i["ino"] = json!(ino);
                }
            }
        };
        let configs = [
            json!({ "sourceRoot": root, "destinationRoot": base.join("out") }),
            json!({ "sourceRoot": root, "includedGroups": ["SentryClips", "RecentClips"], "groupOrder": ["RecentClips", "SentryClips", "SavedClips"] }),
            json!({ "sourceRoot": root.join("SentryClips"), "includedGroups": ["SentryClips"] }),
            json!({ "sourceRoot": root.join("SentryClips"), "includedGroups": ["RecentClips"] }),
            json!({ "sourceRoot": root, "destinationRoot": root.join("SentryClips/Zed") }),
            json!({ "sourceRoot": root, "destinationRoot": root }),
        ];
        for (n, config) in configs.iter().enumerate() {
            let places = [("{BASE}", base.to_string_lossy().into_owned())];
            let mut theirs = crate::reference::answer("converter-scan", &places, config);
            other_opt_in(config, &mut theirs);
            ino_of(&mut theirs["items"]);
            listing_order(&root, &mut theirs);
            let mut mine = Vec::new();
            let r = scan(config, None, None, &mut |d| {
                let mut v = d.value.clone();
                v.as_object_mut().unwrap().shift_insert(7, "ino".into(), json!(d.ino));
                mine.push(v);
                true
            });
            if let Err(e) = r {
                mine.push(json!({ "error": if e.code.is_empty() { "TypeError".to_string() } else { e.code } }));
            }
            assert_eq!(Value::Array(mine.clone()), theirs["items"], "config {n}");
            let order = group_order(config.get("groupOrder")).unwrap();
            let paths: Vec<&str> = mine.iter().filter_map(|i| i.get("relativePath").and_then(Value::as_str)).collect();
            let mut compared = Vec::new();
            for a in &paths {
                for b in &paths {
                    compared.push(json!(compare_scan_paths(a, b, &order) as i8));
                }
            }
            assert_eq!(Value::Array(compared), theirs["compared"], "config {n}");
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn cleanup_only_touches_selected_folders_even_under_an_unselected_ancestor() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path();
        let other = root.join("Imported");
        let saved = other.join("SavedClips/2024-01-01_12-00-00");
        fs::create_dir_all(&saved).unwrap();
        let clip = "2024-01-01_12-00-00-front.mp4";
        let backup = format!("BACKUP-{clip}");
        for dir in [&other, &saved] {
            fs::write(dir.join(&backup), b"original").unwrap();
        }
        let tidy = |d: &TidyDir| fs::rename(d.dir.join(&backup), d.dir.join(clip)).is_ok();
        let run = |group: &str| {
            scan_tidy(&json!({"sourceRoot":root, "includedGroups":[group]}), None, None, Some(&tidy), &mut |_| true).unwrap();
        };
        run("SavedClips");
        assert_eq!(fs::read(saved.join(clip)).unwrap(), b"original");
        assert!(other.join(&backup).exists() && !other.join(clip).exists(), "an unselected backup stays put");
        run("OtherClips");
        assert_eq!(fs::read(other.join(clip)).unwrap(), b"original");
    }

    #[test]
    #[cfg(unix)]
    fn recycle_bins_snapshots_and_folders_that_may_not_be_read_are_left_out() {
        use std::os::unix::fs::PermissionsExt;
        let d = crate::converter::testutil::tempdir().unwrap();
        let root = d.path().join("car");
        let clip = "RecentClips/2026-10-20_07-44-14-front.mp4";
        for dir in ["", "#recycle/", "@Recycle/", "#snapshot/daily/", "$RECYCLE.BIN/", "lost+found/", "private/"] {
            let p = root.join(format!("{dir}{clip}"));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"x").unwrap();
        }
        let mode = |name: &str, m: u32| fs::set_permissions(root.join(name), fs::Permissions::from_mode(m)).unwrap();
        let found = |root: &Path| {
            let mut out = Vec::new();
            let r = scan(&json!({ "sourceRoot": root }), None, None, &mut |c| {
                out.push(c.value["relativePath"].as_str().unwrap().to_string());
                true
            });
            r.map(|()| out)
        };
        assert_eq!(found(&root).unwrap(), [clip.to_string(), format!("private/{clip}")]);
        // (root reads every folder: the rest only as another user)
        if unsafe { libc::geteuid() } != 0 {
            mode("lost+found", 0o000);
            mode("#recycle", 0o000);
            mode("private", 0o000);
            assert_eq!(found(&root).unwrap(), [clip.to_string()], "one folder that may not be read does not end the scan");
            fs::set_permissions(&root, fs::Permissions::from_mode(0o000)).unwrap();
            assert!(found(&root).is_err(), "the source folder itself must be readable");
            fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
            for n in ["lost+found", "#recycle", "private"] {
                mode(n, 0o755);
            }
        }
        assert!(in_system_folder(&format!("#recycle/{clip}")) && in_system_folder("#snapshot/daily/SentryClips/a/b.mp4"));
        assert!(!in_system_folder(clip) && !in_system_folder("clip.mp4"));
    }

    #[test]
    fn a_light_scan_looks_only_at_clips_not_known_and_at_every_one_in_a_changed_folder() {
        let d = crate::converter::testutil::tempdir().unwrap();
        let root = d.path().join("car");
        let clip = |ev: &str, n: usize| format!("SentryClips/{ev}/2026-10-20_07-44-1{n}-front.mp4");
        for rel in [clip("a", 0), clip("a", 1), clip("b", 0)] {
            fs::create_dir_all(root.join(&rel).parent().unwrap()).unwrap();
            fs::write(root.join(&rel), b"x").unwrap();
        }
        fn look(root: &Path, times: Option<&HashMap<String, f64>>) -> (Vec<(String, u64)>, HashMap<String, f64>) {
            let known = |rel: &str| (!rel.ends_with("11-front.mp4")).then(|| (json!(77), json!(5)));
            let light = Light { times, known: &known, now: Default::default() };
            let mut sizes = Vec::new();
            scan_light(&json!({ "sourceRoot": root }), None, &light, &mut |c| {
                sizes.push((c.value["relativePath"].as_str().unwrap().to_string(), c.value["sourceBytes"].as_u64().unwrap()));
                true
            })
            .unwrap();
            (sizes, light.now.into_inner())
        }
        let all = |a0: u64, b0: u64| vec![(clip("a", 0), a0), (clip("a", 1), 1), (clip("b", 0), b0)];
        let (found, mut times) = look(&root, None);
        assert_eq!(found, all(1, 1), "every file is looked at");
        let mut dirs: Vec<&str> = times.keys().map(String::as_str).collect();
        dirs.sort();
        assert_eq!(dirs, ["", "SentryClips", "SentryClips/a", "SentryClips/b"]);
        assert_eq!(look(&root, Some(&times)).0, all(77, 77), "the known ones are not");
        times.insert("SentryClips/a".into(), 1.0);
        assert_eq!(look(&root, Some(&times)).0, all(1, 77), "a folder that changed is looked at");
        // a link put in a clip's place is left out, known or not
        fs::remove_file(root.join(clip("b", 0))).unwrap();
        std::os::unix::fs::symlink(root.join(clip("a", 0)), root.join(clip("b", 0))).unwrap();
        assert_eq!(look(&root, Some(&times)).0.len(), 2);
        assert_eq!(look(&root, None).0.len(), 2);
    }

    #[test]
    fn a_folders_leftover_names_are_shown_before_its_clips_and_a_change_lists_it_again() {
        let base = std::env::temp_dir().join(format!("lean-scan-tidy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("TeslaCam");
        let ev = root.join("SentryClips/2026-10-21_08-00-00");
        fs::create_dir_all(&ev).unwrap();
        fs::write(ev.join("2026-10-21_07-59-00-front.mp4"), b"x").unwrap();
        fs::write(ev.join("BACKUP-2026-10-21_07-59-00-back.mp4"), b"y").unwrap();
        fs::write(ev.join("TEMP-H265-2026-10-21_07-59-00-front.mp4"), b"z").unwrap();
        fs::create_dir_all(root.join("RecentClips")).unwrap();
        fs::write(root.join("RecentClips/2026-10-20_07-44-14-front.mp4"), b"r").unwrap();
        let seen: std::cell::RefCell<Vec<String>> = Default::default();
        let tidy = |d: &TidyDir| -> bool {
            let names: Vec<String> = d.found.iter().map(|f| f.name.clone()).collect();
            seen.borrow_mut().push(format!("tidy {} {:?} {}", d.rel, names, d.real_dir == fs::canonicalize(d.dir).unwrap()));
            // an original put back at its name
            fs::rename(d.dir.join("BACKUP-2026-10-21_07-59-00-back.mp4"), d.dir.join("2026-10-21_07-59-00-back.mp4")).is_ok()
        };
        let config = json!({ "sourceRoot": root, "groupOrder": ["SentryClips", "RecentClips", "SavedClips"] });
        scan_tidy(&config, None, None, Some(&tidy), &mut |d| {
            seen.borrow_mut().push(d.value["relativePath"].as_str().unwrap().to_string());
            true
        })
        .unwrap();
        assert_eq!(
            seen.into_inner(),
            vec![
                "tidy SentryClips/2026-10-21_08-00-00 [\"BACKUP-2026-10-21_07-59-00-back.mp4\", \"TEMP-H265-2026-10-21_07-59-00-front.mp4\"] true".to_string(),
                "SentryClips/2026-10-21_08-00-00/2026-10-21_07-59-00-back.mp4".into(),
                "SentryClips/2026-10-21_08-00-00/2026-10-21_07-59-00-front.mp4".into(),
                "RecentClips/2026-10-20_07-44-14-front.mp4".into(),
            ]
        );
        // without a tidy (separate jobs), nothing is shown and the names stay hidden
        let mut n = 0;
        scan(&config, None, None, &mut |_| {
            n += 1;
            true
        })
        .unwrap();
        assert_eq!(n, 3);
        fs::remove_dir_all(&base).unwrap();
    }
}


#[cfg(test)]
mod readonly_tests {
    use super::*;
    #[test]
    fn readonly_discovery_skips_one_unreadable_subfolder_but_not_the_root() {
        let d = crate::converter::testutil::tempdir().unwrap();
        for name in ["bad", "good"] {
            fs::create_dir_all(d.path().join("SavedClips").join(name)).unwrap();
            fs::write(d.path().join("SavedClips").join(name).join("2026-01-01_00-00-00-front.mp4"), b"generated").unwrap();
        }
        let retry = |p: &Path, op: &mut dyn FnMut() -> std::io::Result<Vec<fs::DirEntry>>| {
            if p.ends_with("bad") { Err(std::io::Error::from_raw_os_error(libc::EACCES)) } else { op() }
        };
        let mut found = vec![];
        let r = scan(&json!({"sourceRoot":d.path()}), None, Some(&retry), &mut |v| {found.push(v);true});
        assert!(r.is_ok(), "a child permission error must not kill discovery: {r:?}");
        assert_eq!(found.len(), 1);
        let deny = |_: &Path, _: &mut dyn FnMut() -> std::io::Result<Vec<fs::DirEntry>>| Err(std::io::Error::from_raw_os_error(libc::EACCES));
        let err = scan(&json!({"sourceRoot":d.path()}), None, Some(&deny), &mut |_| true).unwrap_err();
        assert_eq!(err.code, "EACCES");
        assert!(err.message.contains("source root"), "{err}");
    }
}
