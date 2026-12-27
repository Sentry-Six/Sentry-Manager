//! Folder access checks, performed by the server's effective identity. Only `try_write` writes.
//! Never infer access from mode bits: ACL masks and mounted filesystems decide it.
use super::service::{Fail, SResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{BTreeSet, HashMap, HashSet}, ffi::CString, fs, os::unix::{ffi::OsStrExt, fs::MetadataExt}, path::{Path, PathBuf}, sync::{Mutex, OnceLock}};

pub const EXAMPLES: usize = 5;
const MAX_FOLDERS: usize = 500;
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all="camelCase", deny_unknown_fields)]
pub struct Issues { pub count: u64, pub examples: Vec<String> }
impl Issues {
    pub fn note(&mut self, path: &Path, error: &std::io::Error) {
        self.count += 1;
        if self.examples.len() < EXAMPLES { self.examples.push(format!("{}: {} ({})",path.display(),super::owned::errno_code(error),error)); }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all="camelCase", deny_unknown_fields)]
pub struct RootReport { pub root: String, pub role: String, pub read_only_count: u64, pub examples: Vec<Value>, pub unreadable: Issues,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only_source: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all="camelCase", deny_unknown_fields)]
pub struct FixHost {
    pub platform: String,
    pub docker: bool,
    pub containerized: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container_id: Option<String>,
}

fn cgroup_docker_id(cgroups: &str) -> Option<&str> {
    for line in cgroups.lines() {
        let path = line.splitn(3, ':').nth(2).unwrap_or_default();
        let mut previous = "";
        for part in path.split('/') {
            let id = part.strip_prefix("docker-").and_then(|s| s.strip_suffix(".scope"))
                .or_else(|| (previous == "docker").then_some(part));
            if let Some(id) = id.filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
                return Some(id);
            }
            previous = part;
        }
    }
    None
}

fn fix_host(table: Option<&super::mount_place::Table>, roots: &[RootReport]) -> FixHost {
    let (os, containerized) = crate::ops::build::host_info();
    let cgroups = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let id = table.and_then(|t| t.docker_id()).or_else(|| cgroup_docker_id(&cgroups));
    let docker = Path::new("/.dockerenv").exists() || id.is_some();
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().to_lowercase();
    let desktop = docker && (kernel.contains("linuxkit") || kernel.contains("docker-desktop")
        || Path::new("/run/desktop/mnt/host").is_dir()
        || table.is_some_and(|t| roots.iter().any(|r| t.desktop_share(Path::new(&r.root), &kernel)
            || r.folders.iter().filter_map(|f| f["folder"].as_str()).any(|f| t.desktop_share(Path::new(f), &kernel)))));
    FixHost { platform: if desktop { "docker-desktop" } else { os.unwrap_or("unknown") }.into(),
        docker, containerized, container_id: id.map(str::to_owned) }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all="camelCase", deny_unknown_fields)]
pub struct Report {
    pub roots: Vec<RootReport>, pub read_only_count: u64, pub process_uid: u32, pub process_gid: u32, pub hint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_host: Option<FixHost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_folder: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub root_blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<super::replacement_storage::StorageNotice>,
}
/// Whether a job's `folderWarning` is about folders: on a share it also carries a passed storage check.
pub(super) fn names_folders(warning: Option<&Value>) -> bool {
    warning.is_some_and(|w| w["readOnlyCount"].as_u64().unwrap_or(0) > 0 || w["rootBlocked"] == true)
}
impl Report {
    pub fn has_warning(&self) -> bool { self.read_only_count > 0 || self.root_blocked }

    pub fn storage_refusal(&self) -> Option<Fail> {
        self.storage.as_ref().filter(|s| s.blocked).map(|s| Fail {
            code: Some("REPLACEMENT_STORAGE_UNSAFE".into()), detail: Some(s.message.clone()), ..Default::default()
        })
    }

    pub fn refusal(&self) -> Fail {
        Fail { code: Some("FOLDERS_NOT_WRITABLE".into()), retryable: true, detail: Some(self.detail()), ..Default::default() }
    }
    pub fn detail(&self)->String {
        let roots=self.roots.iter().map(|r|format!("{} {}: {} folders are read-only{}{}",r.role,r.root,r.read_only_count,
            if r.examples.is_empty(){String::new()}else{format!("; {}",r.examples.iter().map(|e| {
                let folder=e["folder"].as_str().unwrap_or("");
                if e["refusedByServer"]==true {format!("{folder} (refused by the server behind this share)")}
                else {format!("{folder} (owner uid/gid {}/{}, mode {})",e["ownerUid"],e["ownerGid"],e["mode"].as_str().unwrap_or("unknown"))}
            }).collect::<Vec<_>>().join("; "))},
            if r.unreadable.count==0 {String::new()}else{format!("; {} paths could not be read: {}",r.unreadable.count,r.unreadable.examples.join("; "))})).collect::<Vec<_>>().join(". ");
        let newest = self.newest_folder.as_ref().map(|p| format!(" Newest dated folder: {p}.")).unwrap_or_default();
        format!("{roots}.{newest} {}", self.hint)
    }
}
pub(super) const SHARE_HINT: &str = "Check the permissions where the footage is stored: on a NAS, the user name this share signs in with needs write access to the footage folder and everything in it.";
pub fn hint()->String {format!("Check the host permissions and mount settings for uid/gid {}/{}. A separate output needs read and search access to the source, and write and search access at the destination. Replacement needs write and search access in the footage folders. Check read-only mounts, ACL masks, and the permissions the uploader gives new footage.",unsafe{libc::geteuid()},unsafe{libc::getegid()})}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum FolderAccess { Read, Write }

impl FolderAccess {
    pub(super) fn source(config: &Value) -> Self {
        if config["outputMode"] == "separate" { Self::Read } else { Self::Write }
    }

    pub(super) fn check(self, dir: &Path) -> std::io::Result<()> {
        self.mounted(dir)?;
        if self == Self::Write && refused(dir) { return Err(std::io::Error::from_raw_os_error(libc::EACCES)); }
        Ok(())
    }

    /// As the mount says, which on a share need not be what its server allows.
    fn mounted(self, dir: &Path) -> std::io::Result<()> {
        let path = CString::new(dir.as_os_str().as_bytes()).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
        let access = match self { Self::Read => libc::R_OK, Self::Write => libc::W_OK };
        if unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), access | libc::X_OK, libc::AT_EACCESS) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

/// Folders a share's server refused a write in although the mount allows it, as last tried.
/// The folder walks and Health write nothing and go by these.
static REFUSED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
const MAX_REFUSED: usize = 20_000;

fn refused(dir: &Path) -> bool { REFUSED.lock().unwrap().contains(dir) }

fn write_root(config: &Value) -> Option<&Path> {
    let field = if config["outputMode"] == "separate" { "destinationRoot" } else { "sourceRoot" };
    config[field].as_str().filter(|s| !s.is_empty()).map(Path::new)
}

/// Whether a server refused a folder this setup writes in.
fn refused_in(config: &Value) -> bool {
    write_root(config).is_some_and(|root| REFUSED.lock().unwrap().iter().any(|dir| dir.starts_with(root)))
}

#[cfg(test)]
pub(super) fn forget_refused(root: &Path) { REFUSED.lock().unwrap().retain(|dir| !dir.starts_with(root)); }

/// Low-level publication errors supply only a canonical target. Without a
/// selected root, no component of that path is trusted to be a link.
pub(super) fn try_write_canonical(dir: &Path) -> std::io::Result<()> {
    try_write(Path::new("/"), dir)
}

/// Write access as the server behind a share decides it, not only as its mount shows it.
pub(super) fn try_write(root: &Path, dir: &Path) -> std::io::Result<()> {
    FolderAccess::Write.mounted(dir)?;
    let result = super::replacement_storage::write_trial(root, dir);
    let mut refused = REFUSED.lock().unwrap();
    match &result {
        Ok(()) => { refused.remove(dir); }
        Err(error) if denied(error) && refused.len() < MAX_REFUSED => { refused.insert(dir.to_path_buf()); }
        // (any other error, as from a share that is away, says nothing about access)
        Err(_) => {}
    }
    result
}

/// Which folders a check asks a share's server about: none, those it refused before (what a
/// waiting job does every half minute), or some of the others too.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask { Nothing, Refused, Sample }

/// Folders of one parent in a sample; its last one comes on top.
const SAMPLE: usize = 32;

/// Those of `dirs` that refuse a write: all are tried once one does (or `known` to).
fn refusing(root: &Path, mut dirs: Vec<PathBuf>, known: bool) -> HashSet<PathBuf> {
    dirs.sort();
    dirs.dedup();
    let (mut sample, mut rest) = (Vec::new(), Vec::new());
    for siblings in dirs.chunk_by(|a, b| a.parent() == b.parent()) {
        let step = siblings.len().div_ceil(SAMPLE);
        for (i, dir) in siblings.iter().enumerate() {
            if i % step == 0 || i + 1 == siblings.len() { sample.push(dir); } else { rest.push(dir); }
        }
    }
    let mut refusing = refusing_of(root, &sample);
    if known || !refusing.is_empty() { refusing.extend(refusing_of(root, &rest)); }
    refusing
}

fn refusing_of(root: &Path, dirs: &[&PathBuf]) -> HashSet<PathBuf> {
    std::thread::scope(|scope| {
        let parts: Vec<_> = dirs.chunks(dirs.len().div_ceil(WALK_LISTERS).max(1))
            .map(|part| scope.spawn(move || part.iter().filter(|dir| try_write(root, dir).is_err_and(|e| denied(&e))).map(|dir| dir.to_path_buf()).collect::<Vec<_>>())).collect();
        parts.into_iter().flat_map(|part| part.join().unwrap()).collect()
    })
}

/// Match discovery's first Tesla group, including a source that is itself a group.
/// An ancestor outside a group may be needed to create any selected group.
pub(super) fn selected_for_probe(config: &Value, relative: &Path, clip_folder: bool) -> bool {
    if relative.iter().any(|n| crate::footage::should_skip_dir(&n.to_string_lossy())) { return false; }
    let Some(groups) = config["includedGroups"].as_array() else { return true };
    let root = config["sourceRoot"].as_str().and_then(|s| Path::new(s).file_name());
    let group = root.into_iter().chain(relative.iter()).find_map(|n| super::scanner::canonical_group(&n.to_string_lossy()));
    (group.is_none() && !clip_folder) || groups.iter().any(|g| g == group.unwrap_or(super::scanner::OTHER))
}

/// Asks again about selected folders at and below `root` that were refused. Whether one still is.
fn retry_refused(root: &Path, config: &Value) -> bool {
    let known: Vec<_> = REFUSED.lock().unwrap().iter()
        .filter(|dir| dir.strip_prefix(root).is_ok_and(|rel| selected_for_probe(config, rel, false))).cloned().collect();
    let still = refusing_of(root, &known.iter().collect::<Vec<_>>());
    for dir in known.iter().filter(|dir| !still.contains(*dir) && matches!(dir.try_exists(), Ok(false))) { REFUSED.lock().unwrap().remove(dir); }
    !still.is_empty()
}

pub fn writable(dir:&Path)->std::io::Result<()> { FolderAccess::Write.check(dir) }
pub fn denied(error:&std::io::Error)->bool {matches!(error.raw_os_error(),Some(libc::EACCES|libc::EPERM|libc::EROFS))}
pub fn folder_detail(dir:&Path)->Value {
    let m=fs::metadata(dir).ok();
    let mut detail=json!({"folder":dir.to_string_lossy(),"ownerUid":m.as_ref().map(|m|m.uid()),"ownerGid":m.as_ref().map(|m|m.gid()),"mode":m.map(|m|format!("{:04o}",m.mode()&0o7777)),"processUid":unsafe{libc::geteuid()},"processGid":unsafe{libc::getegid()}});
    if refused(dir) {detail["refusedByServer"]=json!(true);}
    detail
}
/// Missing copy subfolders need permission on the nearest existing ancestor.
pub fn existing_parent(dir:&Path)->PathBuf {
    let mut p=dir.to_path_buf();
    while fs::symlink_metadata(&p).is_err_and(|e|e.kind()==std::io::ErrorKind::NotFound) {if !p.pop(){break;}}
    p
}
/// Tesla dates sort chronologically across clip groups, including timestamped event folders.
fn footage_date_name(path: &str) -> Option<&str> {
    let name = Path::new(path).file_name()?.to_str()?;
    chrono::NaiveDate::parse_from_str(name.get(..10)?, "%Y-%m-%d").ok()?;
    Some(name)
}

impl RootReport {
    fn note_read_only(&mut self, dir: &Path, table: Option<&super::mount_place::Table>, leaf: bool, limit: usize) {
        self.read_only_count += 1;
        let name = dir.to_str().and_then(footage_date_name);
        let at = self.examples.iter().position(|e| name > e["folder"].as_str().and_then(footage_date_name))
            .unwrap_or(self.examples.len());
        if at >= EXAMPLES && self.folders.len() >= limit { return; }
        let mut detail = folder_detail(dir);
        if at < EXAMPLES {
            self.examples.insert(at, detail.clone());
            self.examples.truncate(EXAMPLES);
        }
        if let Some((fs, ro)) = table.and_then(|t| t.permission_mount(dir)) {
            detail["filesystem"] = json!(fs);
            detail["mountReadOnly"] = json!(ro);
        }
        detail["leaf"] = json!(leaf);
        if dir.to_str().is_none() { detail["pathLossy"] = json!(true); }
        if self.folders.len() < limit { self.folders.push(detail); }
    }
}

/// Folder listings in flight at once during a permission walk. Over a network
/// share each listing is a run of round trips, and Health walks every car
/// without an Encoder setup, so one folder at a time took minutes on a NAS.
const WALK_LISTERS: usize = 8;

/// What listing one folder found; `walk` notes these in path order.
struct Visit { dir: PathBuf, issues: Vec<(PathBuf, std::io::Error)>, blocked: bool, leaf: bool, clips: bool }

fn visit(dir: &Path, root: &Path, access: FolderAccess) -> (Visit, Vec<PathBuf>) {
    #[cfg(test)]
    if dir.file_name().is_some_and(|n| n == "panic-while-listing") { panic!("boom") }
    let mut v = Visit { dir: dir.to_path_buf(), issues: Vec::new(), blocked: false, leaf: dir != root, clips: false };
    match access.check(dir) {
        Err(error) if denied(&error) => v.blocked = true,
        Err(error) => v.issues.push((dir.to_path_buf(), error)),
        Ok(()) => {}
    }
    let mut children = Vec::new();
    match fs::read_dir(dir) {
        Err(error) => { v.issues.push((dir.to_path_buf(), error)); v.leaf = false; }
        Ok(entries) => for entry in entries {
            match entry {
                Ok(entry) => match entry.file_type() {
                    Ok(t) if t.is_dir() => {
                        v.leaf = false;
                        if !entry.file_name().to_string_lossy().starts_with('.') { children.push(entry.path()); }
                    }
                    Ok(t) => {
                        v.leaf &= t.is_file();
                        v.clips |= t.is_file() && super::scanner::parse_tesla_filename(&entry.file_name().to_string_lossy()).is_some();
                    }
                    Err(error) => { v.issues.push((entry.path(), error)); v.leaf = false; }
                },
                Err(error) => { v.issues.push((dir.to_path_buf(), error)); v.leaf = false; }
            }
        },
    }
    (v, children)
}

/// Every folder under `dir` (dot folders skipped), listed by up to WALK_LISTERS
/// threads, then noted in path order: the same folders, counts and problems
/// as `walk_in_order`. Recurse in a suggested ownership command only for a
/// known leaf below the root. `sample` also asks the server behind a share (`refusing`).
fn walk(dir: &Path, out: &mut RootReport, seen: &mut HashSet<PathBuf>, table: Option<&super::mount_place::Table>, access: FolderAccess, limit: usize, sample: Option<(&Value, bool)>) {
    use std::collections::VecDeque;
    use std::sync::Condvar;
    if !seen.insert(dir.to_path_buf()) { return; }
    let root = PathBuf::from(&out.root);
    // (folders still to list, folders being listed)
    let work = Mutex::new((VecDeque::from([dir.to_path_buf()]), 0usize));
    let changed = Condvar::new();
    let seen_now = Mutex::new(std::mem::take(seen));
    let visits = Mutex::new(Vec::<Visit>::new());
    // A panic while listing stops every lister and is raised again here.
    let panicked: Mutex<Option<Box<dyn std::any::Any + Send>>> = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..WALK_LISTERS {
            scope.spawn(|| loop {
                let next = {
                    let mut g = work.lock().unwrap();
                    loop {
                        if panicked.lock().unwrap().is_some() { return; }
                        if let Some(next) = g.0.pop_front() { g.1 += 1; break next; }
                        if g.1 == 0 { changed.notify_all(); return; }
                        g = changed.wait(g).unwrap();
                    }
                };
                let children = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| visit(&next, &root, access))) {
                    Ok((v, children)) => {
                        visits.lock().unwrap().push(v);
                        let mut seen = seen_now.lock().unwrap();
                        children.into_iter().filter(|c| seen.insert(c.clone())).collect()
                    }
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
    *seen = seen_now.into_inner().unwrap();
    let mut visits = visits.into_inner().unwrap();
    visits.sort_by(|a, b| a.dir.cmp(&b.dir));
    if let Some((config, known, target)) = sample.and_then(|(config, known)| Some((config, known, write_root(config)?))) {
        // Sample from the source listing even for copies. The subsequent destination
        // walk sees any server refusals in REFUSED, including in empty folders.
        let dirs = visits.iter().filter(|v| v.clips && !v.blocked).filter_map(|v| {
            let rel = v.dir.strip_prefix(&root).ok()?;
            if !selected_for_probe(config, rel, true) { return None; }
            if access == FolderAccess::Write { return Some(v.dir.clone()); }
            let parent = existing_parent(&target.join(rel));
            parent.starts_with(target).then_some(parent)
        });
        let refusing = refusing(target, dirs.collect(), known);
        if access == FolderAccess::Write {
            for v in &mut visits { v.blocked |= refusing.contains(&v.dir); }
        }
    }
    for v in visits {
        for (path, error) in &v.issues { out.unreadable.note(path, error); }
        if v.blocked { out.note_read_only(&v.dir, table, v.leaf, limit); }
    }
}
/// The walk one folder at a time, in listing order: what `walk` must match.
#[cfg(test)]
fn walk_in_order(dir: &Path, out: &mut RootReport, seen: &mut HashSet<PathBuf>, table: Option<&super::mount_place::Table>, access: FolderAccess, limit: usize) {
    if !seen.insert(dir.to_path_buf()) { return; }
    let blocked = match access.check(dir) {
        Err(error) if denied(&error) => true,
        Err(error) => { out.unreadable.note(dir, &error); false }
        Ok(()) => false,
    };
    // Recurse in a suggested ownership command only for a known leaf below the root.
    let mut leaf = dir != Path::new(&out.root);
    match fs::read_dir(dir) {
        Err(error) => { out.unreadable.note(dir, &error); leaf = false; }
        Ok(entries) => for entry in entries {
            match entry {
                Ok(entry) => match entry.file_type() {
                    Ok(t) if t.is_dir() => {
                        leaf = false;
                        if !entry.file_name().to_string_lossy().starts_with('.') {
                            walk_in_order(&entry.path(), out, seen, table, access, limit);
                        }
                    }
                    Ok(t) => leaf &= t.is_file(),
                    Err(error) => { out.unreadable.note(&entry.path(), &error); leaf = false; }
                },
                Err(error) => { out.unreadable.note(dir, &error); leaf = false; }
            }
        },
    }
    if blocked { out.note_read_only(dir, table, leaf, limit); }
}
pub(super) fn scoped(config: &Value) -> bool { config.get("keepRecent").is_some_and(super::keep_recent::valid) }

/// Expert may carry a saved keep setting, but its manual runs include every
/// selected age. Guided checks and automatic jobs use the vehicle's window.
pub(super) fn job_eligibility(config: &Value) -> std::borrow::Cow<'_, Value> {
    if config["autoConvert"] != true && scoped(config) {
        let mut all_ages = config.clone();
        all_ages.as_object_mut().unwrap().remove("keepRecent");
        std::borrow::Cow::Owned(all_ages)
    } else { std::borrow::Cow::Borrowed(config) }
}

fn protected_folder(config: &Value, path: &Path, window: Option<&super::keep_recent::Window<'_>>) -> bool {
    let Some(root) = config["sourceRoot"].as_str() else { return false };
    path.strip_prefix(root).ok().and_then(|rel| rel.iter().filter_map(|c| c.to_str()).find_map(super::keep_recent::folder_day))
        .is_some_and(|day| window.is_some_and(|w| w.protects_folder(Some(day))))
}

/// A copy destination can be empty, or several of its subdirectories may
/// still need creating. Match access to the selected *source* clip names and
/// their actual output parents. Healthy folders need no per-file stat or probe.
fn selected_folders(config: &Value, roots: &mut [RootReport], mounts: Option<&super::mount_place::Table>, sample: Option<bool>) {
    use std::sync::Mutex;
    let Some(source) = config["sourceRoot"].as_str().map(Path::new) else { return };
    let target = config["destinationRoot"].as_str().filter(|_| config["outputMode"] == "separate").map(Path::new);
    let window = super::keep_recent::Window::from_config(config, super::jobstore::now_ms() as i64);
    // (filled by several folder listers at once)
    let denied_dirs = Mutex::new([HashSet::<PathBuf>::new(), HashSet::new()]);
    let allowed_dirs = Mutex::new([Vec::<PathBuf>::new(), Vec::new()]);
    let unreadable = Mutex::new(Issues::default());
    let issue = |path: &Path, error: &std::io::Error| {
        if protected_folder(config, path, window.as_ref()) { return; }
        unreadable.lock().unwrap().note(path, error);
        if denied(error) && !fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir()) {
            denied_dirs.lock().unwrap()[0].insert(path.to_owned());
        }
    };
    let denied_at = |path: &Path, access: FolderAccess| access.check(path).is_err_and(|e| denied(&e));
    let result = super::scanner::scan_folders(config, &issue, &|folder| {
        let source_denied = denied_at(folder.dir, FolderAccess::source(config));
        let dest = target.and_then(|root| Some(existing_parent(&root.join(folder.dir.strip_prefix(source).ok()?))));
        let dest_denied = dest.as_ref().is_some_and(|dest| denied_at(dest, FolderAccess::Write));
        if (source_denied || dest_denied || sample.is_some()) && folder.needs_access(target.is_some(), window.as_ref()) {
            let mut dirs = denied_dirs.lock().unwrap();
            let mut allowed = allowed_dirs.lock().unwrap();
            if source_denied { dirs[0].insert(folder.dir.to_owned()); }
            else if target.is_none() { allowed[0].push(folder.dir.to_owned()); }
            if let Some(dest) = dest { if dest_denied { dirs[1].insert(dest); } else { allowed[1].push(dest); } }
        }
    });
    let mut denied_dirs = denied_dirs.into_inner().unwrap();
    if let Some(known) = sample {
        for ((dirs, mut allowed), root) in denied_dirs.iter_mut().zip(allowed_dirs.into_inner().unwrap()).zip(roots.iter()) {
            allowed.retain(|dir| dir.starts_with(&root.root));
            dirs.extend(refusing(Path::new(&root.root), allowed, known));
        }
    }
    if let Some(root) = roots.first_mut() {
        root.unreadable = unreadable.into_inner().unwrap();
        if let Err(e) = result { root.unreadable.note(source, &std::io::Error::other(e)); }
    }
    let mut remaining = MAX_FOLDERS;
    for (root, mut dirs) in roots.iter_mut().zip(denied_dirs) {
        let base = PathBuf::from(&root.root);
        let dir = existing_parent(&base);
        let access = if root.read_only_source { FolderAccess::Read } else { FolderAccess::Write };
        if denied_at(&dir, access) { dirs.insert(dir); }
        let mut ordered: Vec<_> = dirs.into_iter().collect();
        ordered.sort();
        for path in ordered {
            let leaf = path.starts_with(&base) && path != base && fs::read_dir(&path)
                .is_ok_and(|mut entries| entries.all(|e| e.and_then(|entry| entry.file_type()).is_ok_and(|ty| ty.is_file())));
            root.note_read_only(&path, mounts, leaf, remaining);
        }
        remaining -= root.folders.len();
    }
}

fn key(config:&Value, job: bool)->String {
    let manual = job && config["autoConvert"] != true && scoped(config);
    json!([config["outputMode"], config["sourceRoot"], config["destinationRoot"], config["keepRecent"], config["includedGroups"], manual]).to_string()
}
static REPORTS:OnceLock<Mutex<HashMap<String,Report>>>=OnceLock::new();
pub fn scan(config: &Value) -> Report { inventory(config, Ask::Nothing, false) }
pub(super) fn job_report(config: &Value, ask: Ask) -> Report { inventory(config, ask, true) }

pub fn automatic_check(config: &Value) -> Report {
    let again = refused_in(config) || cached(config).is_some_and(|r| r.storage_refusal().is_some());
    inventory(config, if again { Ask::Refused } else { Ask::Nothing }, false)
}

/// Setup, start and resume test replacement on this mount configuration.
/// Periodic permission walks and Health only report the last observed result.
pub fn assess(config: &Value) -> Report { inventory(config, Ask::Sample, false) }

fn inventory(config:&Value, ask: Ask, job: bool)->Report {
    let mounts = super::mount_place::Table::read();
    let mut r=Report{process_uid:unsafe{libc::geteuid()},process_gid:unsafe{libc::getegid()},hint:hint(),..Default::default()};
    let mut remaining = MAX_FOLDERS;
    let known = ask != Ask::Nothing && write_root(config).is_some_and(|root| retry_refused(root, config));
    for (field,role) in [("sourceRoot","Source"),("destinationRoot","Copy destination")] {
        let Some(root)=config[field].as_str().filter(|s|!s.is_empty()) else{continue};
        if field=="destinationRoot" && config["outputMode"]=="replace" {continue;}
        let access = if field == "sourceRoot" { FolderAccess::source(config) } else { FolderAccess::Write };
        let mut rr=RootReport{root:root.into(),role:role.into(),read_only_source:access == FolderAccess::Read,..Default::default()};
        let dir=if field=="destinationRoot"{existing_parent(Path::new(root))}else{PathBuf::from(root)};
        // The root (or the parent where a future destination must be created)
        // is an admission prerequisite, independent of the examples we retain.
        // A missing copy root needs mount permission on its parent, but never
        // create a trial file outside the selected tree.
        let probe = ask != Ask::Nothing && access == FolderAccess::Write && dir == Path::new(root);
        let mut allowed = if probe { try_write(Path::new(root), &dir) } else { access.check(&dir) };
        // (a copy folder that is there can refuse writes and hold folders that do not)
        if field == "destinationRoot" && dir == Path::new(root) { allowed = access.mounted(&dir); }
        r.root_blocked |= allowed.is_err_and(|e| denied(&e))
            || (field == "sourceRoot" && fs::read_dir(&dir).is_err_and(|e| denied(&e)));
        if scoped(config) {
            r.roots.push(rr);
            continue;
        }
        if field=="destinationRoot" && dir!=Path::new(root) {
            if let Err(e)=writable(&dir) {if denied(&e){rr.note_read_only(&dir, mounts.as_ref(), false, remaining);}else{rr.unreadable.note(&dir,&e);}}
        } else {
            let sample = (field == "sourceRoot" && ask == Ask::Sample).then_some((config, known));
            walk(&dir,&mut rr,&mut HashSet::new(),mounts.as_ref(),access,remaining,sample);
        }
        remaining -= rr.folders.len();
        rr.folders.sort_by(|a,b| a["folder"].as_str().cmp(&b["folder"].as_str()));
        r.read_only_count+=rr.read_only_count;r.roots.push(rr);
    }
    if scoped(config) {
        let selection = if job { job_eligibility(config) } else { std::borrow::Cow::Borrowed(config) };
        selected_folders(&selection, &mut r.roots, mounts.as_ref(), (ask == Ask::Sample).then_some(known));
        r.read_only_count = r.roots.iter().map(|root| root.read_only_count).sum();
    }
    if r.has_warning() {
        let host = fix_host(mounts.as_ref(), &r.roots);
        let folders: Vec<_> = r.roots.iter().flat_map(|root| &root.folders).collect();
        let by_server = folders.iter().filter(|f| f["refusedByServer"] == true).count();
        if by_server > 0 && by_server == folders.len() {
            r.hint = SHARE_HINT.into();
        } else {
            if host.platform == "unraid" || folders.iter().any(|f| f["filesystem"] == "fuse.shfs") {
                r.hint.push_str(" On Unraid, open Tools > Docker Safe New Perms and check which shares it will change.");
            }
            if by_server > 0 { r.hint = format!("{} {SHARE_HINT}", r.hint); }
        }
        r.fix_host = Some(host);
    }
    r.newest_folder = r.roots.iter().flat_map(|root| &root.examples)
        .filter_map(|e| e["folder"].as_str()).filter_map(|p| footage_date_name(p).map(|date| (date, p)))
        .max().map(|(_, path)| path.to_owned());
    if ask != Ask::Nothing && !r.root_blocked { r.storage = super::replacement_storage::assess(config); }
    let mut cache=REPORTS.get_or_init(Default::default).lock().unwrap();
    let key = key(config, job);
    if ask == Ask::Nothing && config["outputMode"] != "separate" {
        r.storage = cache.get(&key).and_then(|last| last.storage.clone());
    }
    if cache.len()>=128 && !cache.contains_key(&key){cache.clear();}
    cache.insert(key,r.clone());r
}
pub fn cached(config:&Value)->Option<Report>{REPORTS.get_or_init(Default::default).lock().unwrap().get(&key(config, false)).cloned()}
/// Recovery and explicit retry must report the result for the current mounts.
pub(super) fn recheck_storage(config: &Value) -> Option<Report> {
    let storage = super::replacement_storage::assess(config);
    let key = key(config, true);
    let previous = REPORTS.get_or_init(Default::default).lock().unwrap().get(&key).cloned();
    if storage.is_none() && previous.as_ref().is_none_or(|r| r.storage.is_none()) { return None; }
    let mut report = previous.unwrap_or_else(|| job_report(config, Ask::Nothing));
    report.storage = storage;
    REPORTS.get_or_init(Default::default).lock().unwrap().insert(key, report.clone());
    Some(report)
}

/// Only permission errors become a folder wait. A vanished file or a network
/// error still goes through the existing source and publication recovery paths.
fn check_dir(dir: &Path, access: FolderAccess, probe_root: Option<&Path>) -> SResult<()> {
    let parent = existing_parent(dir);
    let result = match probe_root {
        Some(root) if access == FolderAccess::Write && parent.starts_with(root) => try_write(root, &parent),
        _ => access.check(&parent),
    };
    if let Err(error) = result {
        if denied(&error) {
            return Err(Fail { code: Some("FOLDER_NOT_WRITABLE".into()), retryable: true,
                detail: Some(format!("{}: {error}", folder_detail(&parent))), ..Default::default() });
        }
    }
    Ok(())
}

fn check_targets(config: &Value, item: &Value, mut check: impl FnMut(&Path, FolderAccess) -> SResult<()>) -> SResult<()> {
    // process_asset retains a sidecar in place without opening or modifying it.
    if config["outputMode"] == "replace" && item["kind"] == "asset" { return Ok(()); }
    if let Some(dir) = item["sourcePath"].as_str().and_then(|p| Path::new(p).parent()) {
        check(dir, FolderAccess::source(config))?;
    }
    if config["outputMode"] == "separate" {
        let output = super::service::output_path(config, item);
        if let Some(dir) = Path::new(&output).parent() { check(dir, FolderAccess::Write)?; }
    }
    Ok(())
}

pub fn check_item(config: &Value, item: &Value) -> SResult<()> {
    check_targets(config, item, |dir, access| check_dir(dir, access, None))
}

/// `check_item` before a clip is converted: also asks the server behind a share.
pub fn try_item(config: &Value, item: &Value) -> SResult<()> {
    check_targets(config, item, |dir, access| check_dir(dir, access, write_root(config)))
}

/// Cache only within one admission decision. The worker and the publisher
/// check afresh, including permission changes on ancestors and remounted shares.
#[derive(Default)]
pub struct FolderChecks(HashMap<(PathBuf, FolderAccess), SResult<()>>);

impl FolderChecks {
    pub fn allows(&mut self, config: &Value, item: &Value) -> bool {
        check_targets(config, item, |dir, access| {
            let key = (dir.to_owned(), access);
            if let Some(result) = self.0.get(&key) { return result.clone(); }
            let result = check_dir(dir, access, write_root(config));
            self.0.insert(key, result.clone());
            result
        }).is_ok()
    }
}

/// Only walk the eligible clips if the folder inventory found a problem.
/// Stop at the first writable candidate. An empty future schedule is allowed.
pub fn discovery_access(config: &Value, skip: impl Fn(&super::scanner::Discovered) -> bool) -> SResult<Option<bool>> {
    let order = super::scanner::group_order(config.get("groupOrder")).map_err(Fail::from)?;
    let after = config["resumeAfter"].as_str();
    let mut checks = FolderChecks::default();
    let mut writable_work = None;
    let inaccessible = std::cell::Cell::new(false);
    let window = super::keep_recent::Window::from_config(config, super::jobstore::now_ms() as i64);
    let issue = |path: &Path, error: &std::io::Error| {
        if denied(error) && !protected_folder(config, path, window.as_ref()) { inaccessible.set(true); }
        super::service::log_line(format!("[CONVERTER] Discovery skipped {}: {}: {error}", path.display(), super::owned::errno_code(error)));
    };
    super::scanner::scan_reporting(config, None, None, None, &issue, None, &mut |clip| {
        if after.is_some_and(|p| super::scanner::compare_scan_paths(clip.value["relativePath"].as_str().unwrap_or(""), p, &order).is_le())
            || skip(&clip) { return true; }
        let writable = checks.allows(config, &clip.value);
        writable_work = Some(writable);
        !writable
    }).map_err(Fail::from)?;
    // A selected directory that discovery could not enter may hold work.
    // Only a fully enumerated, empty selection can admit an idle schedule.
    Ok(writable_work.or_else(|| inaccessible.get().then_some(false)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn walk_both(root: &Path, access: FolderAccess, limit: usize) -> (RootReport, RootReport) {
        let new = |r: &Path| RootReport { root: r.to_string_lossy().into(), role: "Source".into(), ..Default::default() };
        let (mut par, mut seq) = (new(root), new(root));
        let table = super::super::mount_place::Table::read();
        walk(root, &mut par, &mut HashSet::new(), table.as_ref(), access, limit, None);
        walk_in_order(root, &mut seq, &mut HashSet::new(), table.as_ref(), access, limit);
        (par, seq)
    }
    fn sorted(v: &[Value]) -> Vec<String> { let mut v: Vec<String> = v.iter().map(|f| f.to_string()).collect(); v.sort(); v }
    fn sorted_issues(i: &Issues) -> Vec<String> { let mut v = i.examples.clone(); v.sort(); v }

    /// Four events in Sentry, two in Saved, each with a clip.
    fn share_with_clips(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let events = |group: &str, days: std::ops::RangeInclusive<u32>| days.map(|day| {
            let dir = root.join(group).join(format!("2026-12-{day:02}_10-00-00"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("2026-12-{day:02}_10-00-00-front.mp4")), b"clip").unwrap();
            dir
        }).collect();
        (events("SentryClips", 1..=4), events("SavedClips", 1..=2))
    }
    fn replace_config(root: &Path) -> Value {
        json!({"sourceRoot":root, "destinationRoot":null, "outputMode":"replace", "includedGroups":["SavedClips","SentryClips"],
            "groupOrder":["SavedClips","SentryClips","RecentClips"]})
    }
    fn clip_in(dir: &Path) -> Value {
        json!({"kind":"video", "sourcePath":dir.join(format!("{}-front.mp4", dir.file_name().unwrap().to_str().unwrap()))})
    }
    fn names(dirs: &[&PathBuf]) -> BTreeSet<PathBuf> { dirs.iter().map(|d| d.to_path_buf()).collect() }

    #[test]
    fn folders_a_share_refuses_behind_its_mount_are_found_before_a_start() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path().join("TeslaCam");
        let (sentry, saved) = share_with_clips(&root);
        let share = crate::converter::testutil::RefusingShare::new(&root);
        let mut guided = replace_config(&root);
        guided["keepRecent"] = json!({"days":7, "zone":"America/New_York"});
        for config in [replace_config(&root), guided] {
            share.refuse(&[]);
            share.tried();
            let fine = assess(&config);
            assert!(!fine.has_warning() && !fine.root_blocked, "{fine:?}");
            assert!(fine.storage_refusal().is_none(), "{:?}", fine.storage);
            assert_eq!(share.tried().into_iter().collect::<BTreeSet<_>>(), names(&[&root, &sentry[0], &sentry[1], &sentry[2], &sentry[3], &saved[0], &saved[1]]));

            share.refuse(&[&sentry[1], &sentry[3]]);
            let report = assess(&config);
            assert_eq!((report.read_only_count, report.root_blocked), (2, false), "{report:?}");
            let folders: Vec<_> = report.roots[0].folders.iter().map(|f| (f["folder"].as_str().unwrap(), f["refusedByServer"] == true)).collect();
            assert_eq!(folders, [(sentry[1].to_str().unwrap(), true), (sentry[3].to_str().unwrap(), true)]);
            assert_eq!(report.hint, SHARE_HINT);
            assert!(report.detail().contains("refused by the server behind this share") && !report.detail().contains("uid/gid"), "{}", report.detail());
            share.tried();
            assert_eq!(scan(&config).read_only_count, 2, "a look that writes nothing goes by the last answer");
            assert!(share.tried().is_empty());
            assert!(check_item(&config, &clip_in(&sentry[3])).unwrap_err().is("FOLDER_NOT_WRITABLE"));
            assert!(try_item(&config, &clip_in(&sentry[1])).unwrap_err().is("FOLDER_NOT_WRITABLE"));
            assert!(try_item(&config, &clip_in(&sentry[2])).is_ok());
            share.tried();
            assert_eq!(job_report(&config, Ask::Refused).read_only_count, 2);
            assert_eq!(share.tried().into_iter().collect::<BTreeSet<_>>(), names(&[&root, &sentry[1], &sentry[3]]), "a waiting job leaves the healthy folders alone");

            share.refuse(&[&sentry[1]]);
            assert_eq!(assess(&config).read_only_count, 1, "a repaired folder is found by the next check");
            share.refuse(&[]);
            assert!(try_item(&config, &clip_in(&sentry[1])).is_ok());
            assert_eq!(scan(&config).read_only_count, 0);
        }
        for dir in sentry.iter().chain(&saved).chain([&root]) {
            assert!(fs::read_dir(dir).unwrap().all(|e| !e.unwrap().file_name().as_encoded_bytes().starts_with(b".")), "{dir:?}");
        }
    }

    #[test]
    fn a_large_share_is_tried_here_and_there_until_a_folder_refuses() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path().join("SentryClips");
        let dirs: Vec<_> = (0..200).map(|i| root.join(format!("event-{i:03}"))).collect();
        for dir in &dirs { fs::create_dir_all(dir).unwrap(); }
        let share = crate::converter::testutil::RefusingShare::new(&root);
        assert!(refusing(&root, dirs.clone(), false).is_empty());
        let tried = share.tried();
        assert!(tried.len() <= SAMPLE + 1 && tried.contains(&dirs[0]) && tried.contains(&dirs[199]), "{tried:?}");
        let week: HashSet<_> = dirs[90..100].iter().cloned().collect();
        share.refuse(&week.iter().map(|d| d.as_path()).collect::<Vec<_>>());
        assert_eq!(refusing(&root, dirs.clone(), false), week, "a refused week in the middle is found whole");
        share.tried();
        assert!(retry_refused(&root, &replace_config(&root)));
        assert_eq!(share.tried().into_iter().collect::<HashSet<_>>(), week, "a waiting job leaves the healthy folders alone");
        fs::remove_dir(&dirs[90]).unwrap();
        share.refuse(&[]);
        assert!(!retry_refused(&root, &replace_config(&root)) && !dirs.iter().any(|dir| refused(dir)));
    }

    #[test]
    fn a_copy_folder_that_refuses_writes_can_hold_folders_that_do_not() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path().join("TeslaCam");
        let (sentry, _) = share_with_clips(&root);
        let copies = temp.path().join("copies");
        fs::create_dir_all(copies.join("SentryClips")).unwrap();
        let share = crate::converter::testutil::RefusingShare::new(&copies);
        share.refuse(&[&copies]);
        let mut config = replace_config(&root);
        config["outputMode"] = json!("separate");
        config["destinationRoot"] = json!(copies);
        let item = |dir: &Path, group: &str| {
            let mut item = clip_in(dir);
            item["relativePath"] = json!(format!("{group}/{}", item["sourcePath"].as_str().unwrap().split(&format!("{group}/")).last().unwrap()));
            item
        };
        assert!(try_item(&config, &item(&sentry[0], "SentryClips")).is_ok());
        let saved = root.join("SavedClips/2026-12-01_10-00-00");
        assert!(try_item(&config, &item(&saved, "SavedClips")).unwrap_err().is("FOLDER_NOT_WRITABLE"), "a missing one is made in it");
        let start = |config: &Value| (assess(config).root_blocked, discovery_access(config, |_| false).unwrap());
        assert_eq!(start(&config), (false, Some(true)), "which holds up only the clips that need it");
        fs::remove_dir(copies.join("SentryClips")).unwrap();
        assert!(assess(&config).has_warning());
        assert_eq!(start(&config), (false, Some(false)), "and here every one does");
    }

    #[test]
    fn share_probes_follow_selected_source_clips_even_for_empty_copy_folders() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path().join("TeslaCam");
        let copies = temp.path().join("copies");
        for group in ["RecentClips", "SentryClips", "#recycle/RecentClips"] {
            fs::create_dir_all(root.join(group)).unwrap();
            fs::write(root.join(group).join("2026-10-01_12-00-00-front.mp4"), b"clip").unwrap();
        }
        let recent = copies.join("RecentClips");
        fs::create_dir_all(&recent).unwrap();
        fs::create_dir_all(copies.join("#recycle/RecentClips")).unwrap();
        let share = crate::converter::testutil::RefusingShare::new(temp.path());
        let mut config = replace_config(&root);
        let excluded = root.join("SentryClips");
        share.refuse(&[&excluded]);
        assert!(try_write(&root, &excluded).is_err());
        share.tried();
        config["includedGroups"] = json!(["RecentClips"]);
        assess(&config);
        assert_eq!(share.tried().into_iter().collect::<BTreeSet<_>>(), names(&[&root, &root.join("RecentClips")]));
        config["outputMode"] = json!("separate");
        config["destinationRoot"] = json!(copies);
        share.refuse(&[&recent]);
        let report = assess(&config);
        assert_eq!(report.read_only_count, 1, "{report:?}");
        assert_eq!(report.roots[1].folders[0]["folder"], json!(recent));
        assert_eq!(share.tried().into_iter().collect::<BTreeSet<_>>(), names(&[&copies, &recent]));
        config["keepRecent"] = json!({"days":7, "zone":"UTC"});
        assert_eq!(assess(&config).read_only_count, 1);
        assert_eq!(share.tried().into_iter().collect::<BTreeSet<_>>(), names(&[&copies, &recent]));
    }

    #[test]
    fn share_probes_follow_links_at_and_above_the_selected_root() {
        use std::os::unix::fs::symlink;
        let temp = crate::converter::testutil::tempdir().unwrap();
        let disk = temp.path().join("disk");
        let real = disk.join("car");
        let (_, saved) = share_with_clips(&real);
        let footage = temp.path().join("footage");
        let car = temp.path().join("car");
        symlink(&disk, &footage).unwrap();
        symlink(&real, &car).unwrap();
        let share = crate::converter::testutil::RefusingShare::new(temp.path());
        for root in [car, footage.join("car")] {
            let config = replace_config(&root);
            let report = assess(&config);
            assert!(!report.root_blocked && report.storage.is_some_and(|s| !s.blocked));
            let event = root.join(saved[0].strip_prefix(&real).unwrap());
            assert!(share.tried().contains(&event));
            share.refuse(&[&event]);
            assert!(try_item(&config, &clip_in(&event)).unwrap_err().is("FOLDER_NOT_WRITABLE"));
            share.refuse(&[]);
            try_item(&config, &clip_in(&event)).unwrap();
        }
    }

    #[test]
    fn share_probes_refuse_linked_children_and_paths_outside_the_selected_root() {
        use std::os::unix::fs::symlink;
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path().join("TeslaCam");
        let copies = temp.path().join("copies");
        let outside = temp.path().join("outside");
        let rel = "SavedClips/2020-01-01_00-00-00";
        fs::create_dir_all(root.join(rel)).unwrap();
        fs::write(root.join(rel).join("2020-01-01_00-00-00-front.mp4"), b"clip").unwrap();
        fs::create_dir_all(outside.join("2020-01-01_00-00-00")).unwrap();
        let real = temp.path().join("real-copies");
        fs::create_dir(&real).unwrap();
        symlink(&real, &copies).unwrap();
        symlink(&outside, copies.join("SavedClips")).unwrap();
        let share = crate::converter::testutil::RefusingShare::new(temp.path());
        let mut config = replace_config(&root);
        config["outputMode"] = json!("separate");
        config["destinationRoot"] = json!(copies);
        config["keepRecent"] = json!({"days":7, "zone":"UTC"});
        let mut item = clip_in(&root.join(rel));
        item["relativePath"] = json!(format!("{rel}/2020-01-01_00-00-00-front.mp4"));
        assess(&config);
        let _ = try_item(&config, &item);
        let _ = FolderChecks::default().allows(&config, &item);
        item["relativePath"] = json!("../outside/clip.mp4");
        let _ = try_item(&config, &item);
        assert_eq!(share.tried().into_iter().collect::<BTreeSet<_>>(), names(&[&copies]));
        let linked = copies.join("SavedClips");
        assert!(super::super::replacement_storage::write_trial(&copies, &linked).is_err());
        config["destinationRoot"] = json!(temp.path().join("missing"));
        item["relativePath"] = json!(format!("{rel}/clip.mp4"));
        assess(&config);
        let _ = try_item(&config, &item);
        item["sourcePath"] = json!(outside.join("clip.mp4"));
        let _ = try_item(&replace_config(&root), &item);
        assert!(share.tried().is_empty());
    }

    #[test]
    fn a_share_that_refuses_its_main_folder_blocks_a_start_with_the_permission_to_check() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let nas = temp.path().join("nas");
        let root = nas.join("TeslaCam");
        share_with_clips(&root);
        let share = crate::converter::testutil::RefusingShare::new(&nas);
        share.refuse(&[&root]);
        let report = assess(&replace_config(&root));
        assert!(report.root_blocked && report.storage.is_none(), "{report:?}");
        assert!(report.refusal().detail.unwrap().ends_with(SHARE_HINT));
        assert!(automatic_check(&replace_config(&root)).root_blocked);
        share.refuse(&[]);
        assert!(!automatic_check(&replace_config(&root)).root_blocked, "an automatic check asks a refusing server again");
        share.tried();
        automatic_check(&replace_config(&root));
        assert!(share.tried().is_empty(), "and leaves one alone that refused nothing");

        let mut copies = replace_config(&root);
        copies["outputMode"] = json!("separate");
        copies["destinationRoot"] = json!(nas.join("copies"));
        share.refuse(&[&root, &nas]);
        assert!(assess(&replace_config(&root)).root_blocked && !refused_in(&copies), "a refused source does not matter to copies elsewhere");
        share.tried();
        assert!(!assess(&copies).root_blocked && !refused_in(&copies), "only check mount permissions above a missing copy root");
        assert!(share.tried().is_empty(), "never create probes above the selected copy root");
        assert!(refused_in(&replace_config(&root)), "what another setup was refused is still known");
        fs::create_dir(nas.join("copies")).unwrap();
        assert!(!refused_in(&copies));
    }

    #[test]
    fn a_write_trial_removes_its_file_and_asks_only_shares() {
        use super::super::{owned, replacement_storage::write_trial};
        let temp = crate::converter::testutil::tempdir().unwrap();
        let dir = temp.path().join("event");
        fs::create_dir_all(&dir).unwrap();
        let share = crate::converter::testutil::RefusingShare::new(&dir);
        write_trial(&dir, &dir).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        share.refuse(&[&dir]);
        assert!(denied(&write_trial(&dir, &dir).unwrap_err()));
        drop(share);
        let _serial = owned::TEST_HOOK_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        *owned::TEST_HOOK.write().unwrap() = Some(std::sync::Arc::new(|event: &str, _: &Path, _: &Path| {
            if event == "write-trial-remove" { Err(std::io::Error::from_raw_os_error(libc::EACCES)) } else { Ok(()) }
        }));
        let local = write_trial(&dir, &dir);
        let share = super::super::mount_place::TestShare::new(&dir);
        let kept = [write_trial(&dir, &dir), write_trial(&dir, &dir)];
        *owned::TEST_HOOK.write().unwrap() = None;
        assert!(local.is_ok() && kept.iter().all(|r| denied(r.as_ref().unwrap_err())), "{local:?} {kept:?}");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "an account that may not delete leaves one empty file, not one per trial");
        write_trial(&dir, &dir).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "a retry cleans its own old probe after permissions are repaired");
        drop(share);
    }

    #[test]
    fn parallel_permission_walk_matches_the_walk_in_order() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path().join("TeslaCam");
        for d in ["SavedClips/2026-12-01_10-00-00", "SavedClips/2026-12-02_10-00-00", "SentryClips/2026-11-30_09-00-00",
                  "RecentClips/2026-12-03", "RecentClips/2026-12-04/sub", ".hidden/2026-12-05", "Other/a/b/c"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["SavedClips/2026-12-01_10-00-00/event.json", "RecentClips/2026-12-03/front.mp4", "Other/a/b/c/x.mp4", "top.txt"] {
            fs::write(root.join(f), b"x").unwrap();
        }
        std::os::unix::fs::symlink(root.join("SavedClips"), root.join("link-to-saved")).unwrap();
        // read-only folders (a leaf and a parent), and one that cannot be listed at all
        for (d, mode) in [("SavedClips/2026-12-01_10-00-00", 0o555), ("RecentClips/2026-12-04", 0o555), ("SentryClips/2026-11-30_09-00-00", 0o000), (".hidden/2026-12-05", 0o555)] {
            fs::set_permissions(root.join(d), fs::Permissions::from_mode(mode)).unwrap();
        }
        for access in [FolderAccess::Write, FolderAccess::Read] {
            for limit in [500, 1] {
                let (par, seq) = walk_both(&root, access, limit);
                assert_eq!(par.read_only_count, seq.read_only_count);
                assert_eq!(par.unreadable.count, seq.unreadable.count);
                assert_eq!(sorted_issues(&par.unreadable), sorted_issues(&seq.unreadable));
                assert_eq!(sorted(&par.examples), sorted(&seq.examples));
                assert_eq!(par.folders.len(), seq.folders.len());
                if limit == 500 { assert_eq!(sorted(&par.folders), sorted(&seq.folders)); }
            }
        }
        let (par, _) = walk_both(&root, FolderAccess::Write, 500);
        assert!(par.read_only_count >= 2, "{par:?}");
        assert!(par.folders.iter().all(|f| !f["folder"].as_str().unwrap().contains(".hidden")));
        assert!(par.folders.iter().any(|f| f["folder"].as_str().unwrap().ends_with("2026-12-01_10-00-00") && f["leaf"] == true));
        assert!(par.folders.iter().any(|f| f["folder"].as_str().unwrap().ends_with("RecentClips/2026-12-04") && f["leaf"] == false));
        for d in ["SavedClips/2026-12-01_10-00-00", "RecentClips/2026-12-04", "SentryClips/2026-11-30_09-00-00", ".hidden/2026-12-05"] {
            fs::set_permissions(root.join(d), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn parallel_permission_walk_matches_on_a_missing_root() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let (par, seq) = walk_both(&temp.path().join("gone"), FolderAccess::Write, 500);
        assert_eq!((par.read_only_count, par.unreadable.count), (seq.read_only_count, seq.unreadable.count));
        assert_eq!(sorted_issues(&par.unreadable), sorted_issues(&seq.unreadable));
    }

    #[test]
    fn a_panic_during_the_permission_walk_is_raised_instead_of_hanging() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        for i in 0..40 { fs::create_dir_all(temp.path().join(format!("d{i}/e"))).unwrap(); }
        fs::create_dir_all(temp.path().join("d7/panic-while-listing")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let root = temp.path().to_path_buf();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(|| {
                let mut out = RootReport { root: root.to_string_lossy().into(), ..Default::default() };
                walk(&root, &mut out, &mut HashSet::new(), None, FolderAccess::Write, 500, None);
            });
            let _ = tx.send(r.is_err());
        });
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(20)), Ok(true), "the walk must raise the panic, not hang");
    }
    #[test]
    fn folder_scope_copy_assesses_the_destination_of_selected_older_sidecars() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let src = temp.path().join("source");
        let dst = temp.path().join("copy");
        let old = "SavedClips/2020-02-01_12-00-00";
        let young = "SavedClips/2099-12-01_12-00-00";
        for event in [old, young] {
            fs::create_dir_all(src.join(event)).unwrap();
            fs::write(src.join(event).join("event.json"), b"{}").unwrap();
        }
        // Both output event directories are missing. Only the parent needed
        // by an actual eligible source belongs in the destination report.
        let parent = dst.join("SavedClips");
        fs::create_dir_all(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
        let config = json!({"sourceRoot":src,"destinationRoot":dst,"includedGroups":["SavedClips"],
            "outputMode":"separate","keepRecent":{"days":30,"zone":"America/New_York"}});
        let denied = scan(&config);
        assert_eq!(denied.read_only_count, 1);
        assert_eq!(denied.roots[1].folders[0]["folder"], json!(parent));
        fs::remove_file(src.join(old).join("event.json")).unwrap();
        assert_eq!(scan(&config).read_only_count, 0);
        assert_eq!(job_report(&config, Ask::Nothing).read_only_count, 1, "Expert also copies the young sidecar");
        assert_eq!(cached(&config).unwrap().read_only_count, 0, "manual inventory cannot replace a guided report");
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[test]
    fn folder_inventory_retains_all_denied_paths_and_observed_fix_context() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        let root = temp.path();
        for day in 1..=7 {
            let dir = root.join(format!("SavedClips/2026-12-{day:02}"));
            fs::create_dir_all(&dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let report = json!(scan(&json!({"sourceRoot":root, "outputMode":"replace"})));
        assert_eq!(report["roots"][0]["examples"].as_array().unwrap().len(), EXAMPLES);
        assert_eq!(report["roots"][0]["folders"].as_array().map(Vec::len), Some(7));
        let legacy = json!({"roots":[{"root":root, "role":"Source", "readOnlyCount":1,
            "examples":[], "unreadable":{"count":0,"examples":[]}}], "readOnlyCount":1,
            "processUid":99, "processGid":100, "hint":"permissions"});
        assert!(serde_json::from_value::<Report>(legacy).is_ok());
        let folder = &report["roots"][0]["folders"][0];
        assert!(folder["filesystem"].as_str().is_some_and(|fs| !fs.is_empty()));
        assert_eq!(folder["mountReadOnly"], false);
        assert_eq!(folder["leaf"], true);
        assert!(folder["folder"].as_str().unwrap().contains("/SavedClips/"));
        assert!(report["fixHost"]["docker"].is_boolean());
        assert!(report["fixHost"]["platform"].is_string());
    }

    #[test]
    fn alpha50_folder_report_limits_details_and_keeps_the_exact_count() {
        let temp = crate::converter::testutil::tempdir().unwrap();
        for i in 0..600 {
            let dir = temp.path().join(i.to_string());
            fs::create_dir(&dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let mut report = scan(&json!({"sourceRoot":temp.path(), "outputMode":"replace"}));
        assert_eq!(report.read_only_count, 600);
        assert_eq!(report.roots[0].folders.len(), 500);
        // A separate source can be readable without being writable; the full
        // detail budget remains available to the output's denied folders.
        let source = crate::converter::testutil::tempdir().unwrap();
        let out = scan(&json!({"sourceRoot":source.path(),"destinationRoot":temp.path(),"outputMode":"separate"}));
        assert_eq!((out.read_only_count,out.roots.iter().map(|r|r.folders.len()).sum::<usize>()),(600,500));
        report.roots[0].folders.resize(600, json!({"folder":"/old"}));
        assert_eq!(serde_json::from_value::<Report>(json!(report)).unwrap().roots[0].folders.len(), 600);
    }

    #[test]
    fn folder_inventory_uses_only_docker_cgroup_ids() {
        let id = "a".repeat(64);
        for path in [format!("/docker/{id}"), format!("/system.slice/docker-{id}.scope")] {
            assert_eq!(cgroup_docker_id(&format!("0::{path}")), Some(id.as_str()));
        }
        assert_eq!(cgroup_docker_id(&format!("0::/podman/{id}")), None);
        assert_eq!(cgroup_docker_id("0::/docker/custom-hostname"), None);
    }

    #[test]
    fn readonly_effective_access_matches_real_create_and_preserves_mtime() {
        let temp=crate::converter::testutil::tempdir().unwrap();
        let root=std::env::var_os("LEAN_FOLDER_ACCESS_FIXTURE").map(PathBuf::from).unwrap_or_else(||temp.path().to_path_buf());
        if std::env::var_os("LEAN_FOLDER_ACCESS_FIXTURE").is_none() {
            for (name,mode) in [("denied",0o555),("allowed",0o755)] {let p=root.join(name);fs::create_dir(&p).unwrap();fs::set_permissions(p,fs::Permissions::from_mode(mode)).unwrap();}
        }
        for (name,expected) in [("denied",false),("allowed",true)] {
            let dir=root.join(name);let before=fs::metadata(&dir).unwrap();
            let result=writable(&dir);let after=fs::metadata(&dir).unwrap();
            assert_eq!((before.mtime(),before.mtime_nsec()),(after.mtime(),after.mtime_nsec()));
            assert_eq!(result.is_ok(),expected,"{} {result:?}",dir.display());
            let probe=dir.join("test-create");let create=fs::OpenOptions::new().write(true).create_new(true).open(&probe);
            assert_eq!(create.is_ok(),expected,"kernel access must agree with actual create");
            drop(create);if expected {fs::remove_file(probe).unwrap();}
            eprintln!("access agreed with actual create: {} expected={expected} {}",dir.display(),folder_detail(&dir));
        }
        if root==temp.path(){fs::set_permissions(root.join("denied"),fs::Permissions::from_mode(0o755)).unwrap();}
    }
}
