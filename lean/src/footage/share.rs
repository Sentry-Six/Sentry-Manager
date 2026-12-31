//! Keeps a vehicle's footage share available (a port of server/share.js).
//! An SMB vehicle is mounted through the supervisor's mounter
//! (ctx::Mounter), watched every 30 s and remounted when the NAS drops; a
//! folder vehicle is only health-checked. The write check proves the share
//! takes every step a save needs, on two files of its own; a share mounted
//! read-only (the mount table says so, or EROFS) is not written at all.

use super::ctx::{Ctx, Level, MountResult, Mounter};
use super::js::now;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const CHECK_INTERVAL_MS: f64 = 30.0 * 1000.0;
const WRITE_CHECK_INTERVAL_MS: f64 = 10.0 * 60.0 * 1000.0;
pub const FS_TIMEOUT: Duration = Duration::from_secs(15);
const NETWORK_FS: [&str; 6] = ["cifs", "smb3", "smbfs", "nfs", "nfs4", "fuse.sshfs"];

/// Run `f` on a thread of its own, giving up after `ms` (share.js withTimeout): the
/// answer, or the time-out error ("<what> timed out after 15s (share not responding)").
/// (A thread the system will not start is an error here, never a panic.)
pub fn with_timeout<T: Send + 'static>(limit: Duration, what: &str, f: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> std::io::Result<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("share-probe".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| std::io::Error::other(format!("{what} could not start: {e}")))?;
    match rx.recv_timeout(limit) {
        Ok(r) => r,
        Err(_) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{what} timed out after {}s (share not responding)", limit.as_secs()))),
    }
}

/// Clears a probe's busy flag when the probe ends (or never started).
struct ProbeDone(Arc<AtomicBool>);

impl Drop for ProbeDone {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// with_timeout, one at a time on `busy`: while an earlier probe is still stuck on a hung
/// mount, the answer is the time-out at once, and no other thread is left waiting behind it.
pub fn with_timeout_one<T: Send + 'static>(busy: &Arc<AtomicBool>, limit: Duration, what: &str, f: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> std::io::Result<T> {
    if busy.swap(true, Ordering::SeqCst) {
        return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{what} timed out: an earlier check has not answered yet (share not responding)")));
    }
    let done = ProbeDone(busy.clone());
    with_timeout(limit, what, move || {
        let _done = done;
        f()
    })
}

use std::collections::HashSet;

fn unescape_mount_path(p: &str) -> String {
    let b = p.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() + 0 && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push(((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0')) as u8);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    pub mount_point: String,
    pub fs_type: String,
    pub source: String,
    pub options: String,
    pub mount_options: String,
}

fn fields(line: &str) -> Option<(Vec<&str>, Vec<&str>)> {
    let sep = line.find(" - ")?;
    Some((line[..sep].split(' ').collect(), line[sep + 3..].split(' ').collect()))
}

/// findMount: the topmost mount at exactly `mount_point`, from /proc/self/mountinfo text.
pub fn find_mount(mountinfo: &str, mount_point: &str) -> Option<Mount> {
    let mut found = None;
    for line in mountinfo.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Some((left, right)) = fields(line) else { continue };
        if unescape_mount_path(left.get(4).unwrap_or(&"")) != mount_point {
            continue;
        }
        found = Some(Mount {
            mount_point: mount_point.to_string(),
            fs_type: right.first().unwrap_or(&"").to_string(),
            source: unescape_mount_path(right.get(1).unwrap_or(&"")),
            options: right.get(2).unwrap_or(&"").to_string(),
            mount_options: left.get(5).unwrap_or(&"").to_string(),
        });
    }
    found
}

/// onReadOnlyMount: whether `p` lies on a read-only mount (the topmost mount holding it,
/// read-only in its own options or its file system's).
pub fn on_read_only_mount(mountinfo: &str, p: &str) -> bool {
    let mut best: Option<(String, String, String)> = None;
    for line in mountinfo.split('\n') {
        let Some((left, right)) = fields(line) else { continue };
        let point = unescape_mount_path(left.get(4).unwrap_or(&""));
        let prefix = if point.ends_with('/') { point.clone() } else { format!("{point}/") };
        if point.is_empty() || !(p == point || p.starts_with(&prefix)) {
            continue;
        }
        if best.as_ref().map_or(true, |b| point.len() >= b.0.len()) {
            best = Some((point, left.get(5).unwrap_or(&"").to_string(), right.get(2).unwrap_or(&"").to_string()));
        }
    }
    let ro = |o: &str| o.split(',').any(|x| x == "ro");
    best.is_some_and(|(_, own, sup)| ro(&own) || ro(&sup))
}

/// The mounts of /proc/self/mountinfo: (id, parent id, point, "fs-type source root"), the last
/// being what a mount is: the file system, where it comes from and its folder mounted there.
fn mount_lines(mountinfo: &str) -> Vec<(String, String, String, String)> {
    mountinfo
        .split('\n')
        .filter_map(|line| {
            let (left, right) = fields(line)?;
            let point = unescape_mount_path(left.get(4)?);
            let what = format!("{} {} {}", right.first().unwrap_or(&""), unescape_mount_path(right.get(1).unwrap_or(&"")), unescape_mount_path(left.get(3).unwrap_or(&"")));
            Some((left.first()?.to_string(), left.get(1)?.to_string(), point, what))
        })
        .collect()
}

/// The root of a mount table this reads: its one top (a mount whose parent is itself or not in
/// the table), at "/", with no mount over "/" on it: a process rooted at a mount's root (a
/// container, a host). In any other table (several tops, none at "/", a mount over "/") which
/// mount a path reaches depends on where the reader's root is in a way the table does not show
/// (a chroot below a mount, a mount over the root folder: the root is not crossed), so it is not
/// read: None.
fn root_of(lines: &[(String, String, String, String)]) -> Option<usize> {
    let ids: HashSet<&str> = lines.iter().map(|l| l.0.as_str()).collect();
    let tops: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.1 == l.0 || !ids.contains(l.1.as_str())).map(|(i, _)| i).collect();
    let [top] = tops.as_slice() else { return None };
    let over = lines.iter().enumerate().any(|(i, l)| i != *top && l.1 == lines[*top].0 && l.2 == "/");
    (lines[*top].2 == "/" && !over).then_some(*top)
}

/// The mount `p` is on, in a table root_of reads: from its root down the tree of mounts, at each
/// step the child mount nearest above `p` (of those at one point, the last listed). A mount below
/// which another was mounted at a folder above it is reached by no path: hidden. None for a path
/// not from "/" or a table root_of does not read.
fn holder(lines: &[(String, String, String, String)], p: &str) -> Option<usize> {
    if !p.starts_with('/') {
        return None;
    }
    let holds = |point: &str| !point.is_empty() && point != "/" && (p == point || p.starts_with(&format!("{point}/")));
    let nearest = |(i, a): &(usize, &(String, String, String, String)), (j, b): &(usize, &(String, String, String, String))| a.2.len().cmp(&b.2.len()).then(j.cmp(i));
    let mut cur = root_of(lines)?;
    // (a step per line at most: a mount table has no loops)
    for _ in 0..lines.len() {
        let next = lines.iter().enumerate().filter(|(i, l)| *i != cur && l.1 == lines[cur].0 && holds(&l.2)).min_by(nearest);
        match next {
            Some((i, _)) => cur = i,
            None => break,
        }
    }
    Some(cur)
}

/// The mount `p` is on (whether or not `p` exists) as "fs-type source root": the file system, where
/// it comes from and its folder mounted there. A share mounted again is the same; a drive not
/// mounted leaves the file system under its mount point, and a mount over a folder above hides
/// what was mounted below it.
pub fn mount_holding(mountinfo: &str, p: &str) -> Option<String> {
    let lines = mount_lines(mountinfo);
    holder(&lines, p).map(|i| lines[i].3.clone())
}

/// The mounts footage below `root` can be on: the one holding `root` (with `root` as its point),
/// then each mount whose point lies below it that a path reaches (not hidden; the topmost at a
/// point), as (point, mount_holding's description). None: a table root_of does not read.
pub fn mounts_at_and_below(mountinfo: &str, root: &str) -> Option<Vec<(String, String)>> {
    let lines = mount_lines(mountinfo);
    let h = holder(&lines, root)?;
    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let mut out = vec![(root.to_string(), lines[h].3.clone())];
    for (i, l) in lines.iter().enumerate() {
        if l.2.starts_with(&prefix) && holder(&lines, &l.2) == Some(i) && !out.iter().any(|(p, _)| *p == l.2) {
            out.push((l.2.clone(), l.3.clone()));
        }
    }
    Some(out)
}

fn mount_code(s: &str) -> Option<i64> {
    let at = s.find("mount error(")? + "mount error(".len();
    let end = s[at..].find(')')?;
    let d = &s[at..at + end];
    (!d.is_empty() && d.bytes().all(|c| c.is_ascii_digit())).then(|| d.parse().ok()).flatten()
}

fn has_ci(s: &str, words: &[&str]) -> bool {
    let l = s.to_lowercase();
    words.iter().any(|w| l.contains(&w.to_lowercase()))
}

/// explainMountError: mount.cifs output in words a person can act on.
pub fn explain_mount_error(output: &str) -> Option<&'static str> {
    let code = mount_code(output);
    let c = |n: i64| code == Some(n);
    if has_ci(output, &["unknown filesystem type", "No such device", "cifs filesystem not supported"]) || c(19) {
        return Some("The Docker host kernel has no CIFS support. On the host run: sudo modprobe cifs (and install cifs-utils).");
    }
    if c(1) || has_ci(output, &["Operation not permitted", "only root", "Unable to apply new capability set"]) {
        return Some("The container is not allowed to mount. Add cap_add: [SYS_ADMIN, DAC_READ_SEARCH] (see docker-compose.yml).");
    }
    if c(13) || has_ci(output, &["Permission denied"]) {
        return Some("Permission denied: the server rejected the user name or password (check them and the Domain field), or on AppArmor hosts (Ubuntu) the container needs security_opt: apparmor:unconfined.");
    }
    if c(2) {
        return Some("The share was not found on the server. It must look like //server/share (optionally //server/share/folder).");
    }
    if c(112) {
        return Some("Server unreachable, or it does not speak SMB 3. Check the address; on the NAS, set the minimum SMB version to SMB 3 (SMB 1/2 are not allowed here).");
    }
    if c(95) || c(5) {
        return Some("The server refused an encrypted SMB 3 session. On the NAS turn on SMB 3 encryption (Synology: Control Panel > File Services > SMB > Advanced; Samba: server smb encrypt = desired), or pick SMB 3.0 if it does not offer 3.1.1. Turning encryption off for this vehicle keeps signing, but lets others on the network see the footage.");
    }
    if c(22) {
        return Some("The server rejected a mount option. If the NAS does not support SMB 3.1.1, choose SMB 3.0 for this vehicle.");
    }
    if c(113) || c(111) || c(110) || has_ci(output, &["timed out", "No route", "refused"]) {
        return Some("Could not reach the SMB server. Check the IP/hostname and that port 445 is open from the Docker host.");
    }
    if has_ci(output, &["resolve", "bad UNC", "could not resolve"]) {
        return Some("Could not resolve the server name. Use the NAS's IP address in the Share field, like //192.168.1.10/TeslaCam.");
    }
    if c(16) {
        return Some("Mount point is busy (something is already mounted there).");
    }
    None
}

/// What to do when no footage is mounted at a vehicle's folder. (Not SMB_SHARE: it only makes the
/// vehicle of the very first start.)
fn add_the_folder(root: &Path) -> String {
    format!("Add the folder as a volume in docker-compose.yml (- /path/to/TeslaCam:{}), or edit the vehicle in Settings and choose SMB share.", root.display())
}

/// proc.js tail: the last meaningful lines, joined with " | ".
pub fn tail(text: &str, lines: usize) -> String {
    let clean: Vec<String> = text
        .split('\n')
        .map(|l| {
            // drop "[name @ 0x55bc...]" prefixes
            let mut s = l.to_string();
            while let (Some(a), Some(z)) = (s.find('['), s.find(']')) {
                if z > a && s[a..z].contains(" @ 0x") {
                    s = format!("{}{}", &s[..a], s[z + 1..].trim_start());
                } else {
                    break;
                }
            }
            s.trim().to_string()
        })
        .filter(|l| !l.is_empty())
        .collect();
    clean[clean.len().saturating_sub(lines)..].join(" | ")
}

const WRITE_STEPS: [(&str, &str); 6] = [
    ("write", "writing a file"),
    ("sync", "saving a file to disk"),
    ("rename", "replacing a file by renaming another over it"),
    ("utime", "setting a file's date"),
    ("read", "reading a file back"),
    ("remove", "deleting a file"),
];

fn write_hint(step: &str) -> Option<&'static str> {
    match step {
        "write" => Some("The NAS account has read-only access to this share: give it write access (and check PUID/PGID)."),
        "rename" => Some("The NAS refuses to rename a file over another. On a Mac sharing the folder, or with Samba's \"vfs objects\" such as fruit or recycle, renames over a file can be refused."),
        "utime" => Some("The NAS does not let this account change file dates, which keeps an original's date when it is replaced. Give the account full control of the share (on Windows/NTFS: Modify, or \"Write attributes\")."),
        "remove" => Some("The NAS account can create files but not delete them: give it delete rights on the share."),
        _ => None,
    }
}

/// The hint when a folder vehicle's own folder refuses a new file: whose it is, and who the app is.
/// (The write test, like the Recycle Bin, writes in that folder itself, not only in TeslaCam.)
fn folder_hint(root: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let owner = std::fs::metadata(root).map(|m| format!(" belongs to {}:{} and", m.uid(), m.gid())).unwrap_or_default();
    format!("The vehicle's top folder{owner} does not let the app ({uid}:{gid}) write in it, whoever owns the folders inside. On the server, change the owner of that folder itself (sudo chown {uid}:{gid} and the folder's path there), or mount the TeslaCam folder inside it instead.")
}

fn step_words(step: &str) -> &'static str {
    WRITE_STEPS.iter().find(|(k, _)| *k == step).map_or("", |(_, w)| w)
}

#[derive(Debug, Clone, PartialEq)]
pub struct WriteCheck {
    pub ok: bool,
    /// the words of the step that failed
    pub step: Option<String>,
    pub error: Option<String>,
    pub hint: Option<String>,
    pub rename_overwrite: Option<bool>,
}

/// Node's error message for a failed file call: "<CODE>: <text>, <call> '<path>'".
fn node_message(e: &std::io::Error, call: &str, path: &Path) -> String {
    match e.raw_os_error() {
        Some(n) => {
            let code = errno_name(n);
            let text = std::io::Error::from_raw_os_error(n).to_string();
            let text = text.split(" (os error").next().unwrap_or(&text).to_lowercase();
            format!("{code}: {text}, {call} '{}'", path.display())
        }
        None => e.to_string(),
    }
}

pub fn errno_name(n: i32) -> &'static str {
    match n {
        libc::EACCES => "EACCES",
        libc::EPERM => "EPERM",
        libc::EROFS => "EROFS",
        libc::ENOENT => "ENOENT",
        libc::ENOTDIR => "ENOTDIR",
        libc::EEXIST => "EEXIST",
        libc::ENOSPC | libc::EDQUOT => "ENOSPC",
        libc::EIO => "EIO",
        libc::EBUSY => "EBUSY",
        libc::ETXTBSY => "ETXTBSY",
        libc::ESTALE => "ESTALE",
        libc::EXDEV => "EXDEV",
        libc::ENOTEMPTY => "ENOTEMPTY",
        libc::EISDIR => "EISDIR",
        libc::ELOOP => "ELOOP",
        libc::EINVAL => "EINVAL",
        libc::ETIMEDOUT => "ETIMEDOUT",
        libc::EHOSTDOWN => "EHOSTDOWN",
        _ => "EIO",
    }
}

/// How old a probe file left in a share's root by an earlier write test must be before it is removed
/// (one still being written by a test on another thread is newer than this).
const OLD_PROBE: Duration = Duration::from_secs(600);

/// The tag of a write test's probe name: `.sentry-six-manager-check-<12 hex>-a` or `-b`, nothing else.
fn probe_tag(name: &std::ffi::OsStr) -> Option<&str> {
    let rest = name.to_str()?.strip_prefix(".sentry-six-manager-check-")?;
    let tag = rest.strip_suffix("-a").or_else(|| rest.strip_suffix("-b"))?;
    (tag.len() == 12 && tag.bytes().all(|c| c.is_ascii_hexdigit())).then_some(tag)
}

/// The tags of the write tests this process is running now, on any mount: their probes are never
/// taken for left-over ones, whatever the share's clock says.
static PROBES_IN_FLIGHT: Mutex<std::collections::BTreeSet<String>> = Mutex::new(std::collections::BTreeSet::new());

/// Holds a tag in PROBES_IN_FLIGHT until the test is done with its probes.
struct InFlight(String);

impl InFlight {
    fn new(tag: &str) -> Self {
        PROBES_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).insert(tag.to_string());
        InFlight(tag.to_string())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        PROBES_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// A file's status-change time, the one time no one can set back.
fn changed_time(m: &std::fs::Metadata) -> Option<std::time::SystemTime> {
    use std::os::unix::fs::MetadataExt;
    (m.ctime() >= 0).then(|| std::time::UNIX_EPOCH + Duration::new(m.ctime() as u64, m.ctime_nsec().clamp(0, 999_999_999) as u32))
}

/// Removes the probe files earlier write tests left in `root` when the share stopped answering
/// mid-test: only entries named as a probe, only a file or a link (a link is unlinked, never
/// followed), and only ones not changed for OLD_PROBE. (A test sets its probe's modified time
/// back to 2020, so the status-change time, which no one can set back, must be old as well: a
/// probe another test on the same folder is still using is never taken for a left-over one.)
/// `now` is the share's own clock (the status-change time of a probe made just now), never this
/// machine's: a share whose clock runs behind would make a probe in use look old. Probes of tests
/// this process is running are skipped whatever their times.
fn remove_old_probes(root: &Path, now: std::time::SystemTime) {
    let Ok(dir) = std::fs::read_dir(root) else { return };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let Some(tag) = probe_tag(&name) else { continue };
        if PROBES_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).contains(tag) {
            continue;
        }
        let p = entry.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        let changed = changed_time(&m);
        let old_since = |t: Option<std::time::SystemTime>| t.and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age >= OLD_PROBE);
        let old = old_since(m.modified().ok()) && old_since(changed);
        if old && (m.is_file() || m.file_type().is_symlink()) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// checkWritable: every step of a real save in `root`, on two files that are removed again.
pub fn check_writable(root: &Path) -> WriteCheck {
    check_writable_one(root, &Arc::new(AtomicBool::new(false)))
}

/// check_writable, one probe at a time on `busy` (with_timeout_one).
fn check_writable_one(root: &Path, busy: &Arc<AtomicBool>) -> WriteCheck {
    let root = root.to_path_buf();
    let state = Arc::new(Mutex::new(("write", None::<bool>)));
    let s2 = state.clone();
    let r2 = root.clone();
    let res = with_timeout_one(busy, FS_TIMEOUT, "Write test", move || {
        use std::io::{Read, Write};
        use std::os::unix::fs::OpenOptionsExt;
        // (names no one can guess, made new and opened without following a link: the share is
        // not trusted, a link planted under a probe's name never has its target written)
        let tag = super::random_hex(6);
        let _in_flight = InFlight::new(&tag);
        let a = r2.join(format!(".sentry-six-manager-check-{tag}-a"));
        let b = r2.join(format!(".sentry-six-manager-check-{tag}-b"));
        let create = |p: &Path| std::fs::OpenOptions::new().write(true).create_new(true).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC).open(p);
        let open = |p: &Path, write: bool| std::fs::OpenOptions::new().read(!write).write(write).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC).open(p);
        // (the fixed names older versions used: a file left behind goes, a link is only unlinked)
        for old in [".sentry-six-manager-check-a", ".sentry-six-manager-check-b"] {
            let p = r2.join(old);
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() || m.file_type().is_symlink()) {
                let _ = std::fs::remove_file(&p);
            }
        }
        // (a failed test removes its files here, on this thread: when the share stopped
        // answering, that waits here too, never on the share's own thread)
        let steps = || -> std::io::Result<()> {
        let set = |step: &'static str| s2.lock().unwrap().0 = step;
        let fail = |e: std::io::Error, call: &str, p: &Path| std::io::Error::new(e.kind(), node_message(&e, call, p));
        let fa = create(&a).and_then(|mut f| f.write_all(b"old").map(|()| f)).map_err(|e| fail(e, "open", &a))?;
        // (left-overs are judged by the share's clock: the probe just made says what "now" is there)
        if let Some(now) = fa.metadata().ok().as_ref().and_then(changed_time) {
            remove_old_probes(&r2, now);
        }
        drop(fa);
        let mut fh = create(&b).map_err(|e| fail(e, "open", &b))?;
        fh.write_all(b"new")?;
        set("sync");
        fh.sync_all()?;
        drop(fh);
        set("rename");
        if std::fs::rename(&b, &a).is_ok() {
            s2.lock().unwrap().1 = Some(true);
        } else {
            s2.lock().unwrap().1 = Some(false);
            set("remove");
            std::fs::remove_file(&a).map_err(|e| fail(e, "unlink", &a))?;
            set("rename");
            std::fs::rename(&b, &a).map_err(|e| fail(e, "rename", &b))?;
        }
        set("utime");
        let when = std::time::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
        open(&a, true).and_then(|f| f.set_times(std::fs::FileTimes::new().set_accessed(when).set_modified(when))).map_err(|e| fail(e, "utime", &a))?;
        set("read");
        let mut back = String::new();
        open(&a, false).and_then(|mut f| f.read_to_string(&mut back)).map_err(|e| fail(e, "open", &a))?;
        if back != "new" {
            return Err(std::io::Error::other("what was read back differs from what was written"));
        }
        set("remove");
        std::fs::remove_file(&a).map_err(|e| fail(e, "unlink", &a))?;
        Ok(())
        };
        let r = steps();
        if r.is_err() {
            let _ = std::fs::remove_file(&a);
            let _ = std::fs::remove_file(&b);
        }
        r
    });
    let (step, rename_overwrite) = *state.lock().unwrap();
    match res {
        Ok(()) => WriteCheck { ok: true, step: None, error: None, hint: None, rename_overwrite },
        Err(e) => {
            let msg = e.to_string();
            let denied = msg.starts_with("EACCES") || msg.starts_with("EPERM") || msg.starts_with("EROFS");
            WriteCheck {
                ok: false,
                step: Some(step_words(step).to_string()),
                error: Some(msg),
                hint: if denied || step != "write" { write_hint(step).map(String::from) } else { None },
                rename_overwrite,
            }
        }
    }
}

/// (free, total) bytes of the file system holding p (fsSpace.js diskSpace).
pub fn disk_space(p: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((s.f_bavail as u64 * s.f_frsize as u64, s.f_blocks as u64 * s.f_frsize as u64))
}

#[derive(Debug, Clone, Default)]
pub struct ShareState {
    pub healthy: bool,
    pub mounted: bool,
    pub fs_type: Option<String>,
    pub source: Option<String>,
    pub readable: bool,
    pub writable: Option<bool>,
    pub read_only: bool,
    /// not writable only because the disk or share is full: deleting still works
    pub full: bool,
    pub rename_overwrite: Option<bool>,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    /// the device number of the file system (two folders on one have the same)
    pub dev: Option<u64>,
    pub last_error: Option<String>,
    pub hint: Option<String>,
    pub warning: Option<String>,
    pub checked_at: Option<f64>,
    pub write_checked_at: Option<f64>,
    pub mounted_at: Option<f64>,
}

struct Inner {
    st: ShareState,
    mounted_by_us: bool,
    failures: u32,
    next_mount_at: f64,
    backoff_ms: f64,
    read_only_now: bool,
}

pub enum ShareEvent {
    Status,
    Health(bool),
}

pub type Events = Box<dyn Fn(&str, ShareEvent) + Send + Sync>;

fn is_smb_mount(m: &Mount) -> bool {
    m.fs_type == "cifs" || m.fs_type == "smb3"
}

/// Whether two share names are the same one (the kernel may write the slashes and the case differently).
fn same_share(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.to_lowercase().split(['/', '\\']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/");
    plain(a) == plain(b)
}

/// Whether a failed write step says the disk is full (or the account's quota used up).
fn says_full(error: &str) -> bool {
    error.starts_with("ENOSPC") || [libc::ENOSPC, libc::EDQUOT].iter().any(|n| error.contains(&format!("(os error {n})")))
}

pub struct Share {
    pub id: String,
    pub root: PathBuf,
    /// the normalized SMB source; None for a folder vehicle
    pub smb: Option<Value>,
    mountinfo: PathBuf,
    mounter: Option<Arc<dyn Mounter>>,
    ctx: Arc<dyn Ctx>,
    inner: Mutex<Inner>,
    /// one mount or check at a time (share.js queue)
    work: Mutex<()>,
    initial_check: std::sync::Once,
    /// a probe of the share (listing, free space, write test) still running: one at a time,
    /// so a hung mount leaves at most one thread stuck on it (a new mount starts afresh: a
    /// probe stuck on the old one does not hold it up)
    probe: Mutex<Arc<AtomicBool>>,
    stopped: AtomicBool,
    events: Events,
}

fn ms_or_null(x: Option<f64>) -> Value {
    x.map_or(Value::Null, |t| json!(t as i64))
}

impl Share {
    pub fn new(id: &str, root: PathBuf, smb: Option<Value>, ctx: Arc<dyn Ctx>, mountinfo: PathBuf, events: Events) -> Arc<Share> {
        let mounter = ctx.mounter();
        Arc::new(Share {
            id: id.to_string(),
            root,
            smb,
            mountinfo,
            mounter,
            ctx,
            inner: Mutex::new(Inner { st: ShareState::default(), mounted_by_us: false, failures: 0, next_mount_at: 0.0, backoff_ms: CHECK_INTERVAL_MS, read_only_now: false }),
            work: Mutex::new(()),
            initial_check: std::sync::Once::new(),
            probe: Mutex::new(Arc::new(AtomicBool::new(false))),
            stopped: AtomicBool::new(false),
            events,
        })
    }

    fn probe(&self) -> Arc<AtomicBool> {
        self.probe.lock().unwrap().clone()
    }

    fn smb_mode(&self) -> bool {
        self.smb.is_some()
    }

    fn log(&self, level: Level, line: &str) {
        self.ctx.log(&format!("share:{}", self.id), level, line);
    }

    /// The first check (with a write check), then one every 30 s on a thread of its own.
    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            me.ensure_initial();
            loop {
                for _ in 0..(CHECK_INTERVAL_MS as u64 / 250) {
                    if me.stopped.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                me.ensure(false);
            }
        });
    }

    fn ensure_initial(&self) {
        self.initial_check.call_once(|| { self.ensure(true); });
    }

    pub fn ready_for_scan(&self) -> bool {
        self.ensure_initial();
        self.is_healthy()
    }

    fn current_mount(&self) -> Option<Mount> {
        match std::fs::read_to_string(&self.mountinfo) {
            Ok(info) => {
                let root = self.root.to_string_lossy();
                self.inner.lock().unwrap().read_only_now = on_read_only_mount(&info, &root);
                find_mount(&info, &root)
            }
            Err(_) => {
                self.inner.lock().unwrap().read_only_now = false;
                None
            }
        }
    }

    pub fn ensure(&self, force_write_check: bool) -> Value {
        let _w = self.work.lock().unwrap();
        if self.stopped.load(Ordering::SeqCst) {
            return self.status();
        }
        let mut force = force_write_check;
        let mount = self.current_mount();
        if self.smb_mode() {
            let other = self.another_share(mount.as_ref());
            if let Some(source) = &other {
                // (left from before the vehicle's share was changed: never taken for this one)
                self.log(Level::Warn, &format!("{source} is still mounted at {}, which is not this vehicle's share; unmounting it.", self.root.display()));
                self.unmount(true);
            }
            let is_smb = other.is_none() && mount.as_ref().is_some_and(is_smb_mount);
            if !is_smb && now() >= self.inner.lock().unwrap().next_mount_at {
                let ok = self.mount();
                force = force || ok;
            }
        }
        self.check_health(force);
        if self.smb_mode() {
            let (mounted, readable) = {
                let i = self.inner.lock().unwrap();
                (i.st.mounted, i.st.readable)
            };
            if mounted && !readable {
                let again = {
                    let mut i = self.inner.lock().unwrap();
                    i.failures += 1;
                    i.failures >= 2 && now() >= i.next_mount_at
                };
                if again {
                    self.log(Level::Warn, "Share stopped responding; remounting.");
                    self.unmount(true);
                    if self.mount() {
                        self.check_health(true);
                    }
                }
                return self.status();
            }
        }
        if self.inner.lock().unwrap().st.readable {
            self.inner.lock().unwrap().failures = 0;
        }
        self.status()
    }

    /// What is mounted at the folder when it is an SMB share, not this vehicle's and not mounted
    /// by this server process (what it mounted itself is its own, however the kernel names it).
    fn another_share(&self, mount: Option<&Mount>) -> Option<String> {
        let m = mount.filter(|m| is_smb_mount(m))?;
        let mine = self.smb.as_ref()?.get("share")?.as_str()?;
        (!self.inner.lock().unwrap().mounted_by_us && !same_share(&m.source, mine)).then(|| m.source.clone())
    }

    pub fn reconnect(&self) -> Value {
        let _w = self.work.lock().unwrap();
        if self.stopped.load(Ordering::SeqCst) {
            return self.status();
        }
        {
            let mut i = self.inner.lock().unwrap();
            i.next_mount_at = 0.0;
            i.backoff_ms = CHECK_INTERVAL_MS;
        }
        if self.smb_mode() {
            self.unmount(true);
            self.mount();
        }
        self.check_health(true);
        self.status()
    }

    fn mount(&self) -> bool {
        if self.stopped.load(Ordering::SeqCst) {
            return false;
        }
        let smb = self.smb.clone().unwrap_or(Value::Null);
        let s = |k: &str| smb.get(k).map(super::js::string).unwrap_or_else(|| "undefined".into());
        self.log(Level::Info, &format!("Mounting {} at {} (SMB {}, {}, user {})", s("share"), self.root.display(), s("version"),
            if smb.get("encrypt") == Some(&Value::Bool(false)) { "signed" } else { "encrypted" }, s("username")));
        let res = match &self.mounter {
            Some(m) => m.mount(&self.id, &smb),
            None => MountResult { code: -1, output: "An SMB vehicle needs a mounter.".into(), ..Default::default() },
        };
        if res.code == 0 {
            *self.probe.lock().unwrap() = Arc::new(AtomicBool::new(false));
            let mut i = self.inner.lock().unwrap();
            i.mounted_by_us = true;
            i.backoff_ms = CHECK_INTERVAL_MS;
            i.next_mount_at = 0.0;
            i.st.mounted_at = Some(now());
            i.st.last_error = None;
            i.st.hint = None;
            drop(i);
            self.log(Level::Info, &format!("Mounted {}", s("share")));
            return true;
        }
        let message = if res.not_found {
            "mount command not found (cifs-utils is missing from the image).".to_string()
        } else if res.timed_out {
            "mount timed out (server not answering on port 445?)".to_string()
        } else {
            let t = tail(&res.output, 3);
            if t.is_empty() { format!("mount exited with {}", res.code) } else { t }
        };
        self.fail(&format!("Mount failed: {message}"), explain_mount_error(&res.output).map(String::from));
        let mut i = self.inner.lock().unwrap();
        i.next_mount_at = now() + i.backoff_ms;
        i.backoff_ms = (i.backoff_ms * 2.0).min(10.0 * 60.0 * 1000.0);
        false
    }

    fn unmount(&self, lazy: bool) {
        if !self.smb_mode() || self.current_mount().is_none() {
            return;
        }
        if let Some(m) = &self.mounter {
            let res = m.unmount(&self.id, lazy);
            if res.code != 0 {
                self.log(Level::Warn, &format!("umount failed: {}", if res.output.is_empty() { res.code.to_string() } else { res.output }));
            }
        }
        self.inner.lock().unwrap().mounted_by_us = false;
    }

    fn fail(&self, message: &str, hint: Option<String>) {
        let mut i = self.inner.lock().unwrap();
        if i.st.last_error.as_deref() != Some(message) {
            self.log(Level::Error, &format!("{message}{}", hint.as_ref().map_or(String::new(), |h| format!(" Hint: {h}"))));
        }
        i.st.last_error = Some(message.to_string());
        i.st.hint = hint;
    }

    fn check_health(&self, force_write_check: bool) {
        let mount = self.current_mount();
        {
            let mut i = self.inner.lock().unwrap();
            i.st.mounted = mount.is_some();
            i.st.fs_type = mount.as_ref().map(|m| m.fs_type.clone()).filter(|t| !t.is_empty());
            i.st.source = mount.as_ref().map(|m| m.source.clone()).filter(|t| !t.is_empty());
            i.st.checked_at = Some(now());
            i.st.warning = None;
        }
        if let Some(source) = self.another_share(mount.as_ref()) {
            // (it could not be unmounted: nothing is read, moved or deleted on it)
            {
                let mut i = self.inner.lock().unwrap();
                i.st.readable = false;
                i.st.writable = None;
            }
            self.fail(&format!("{source} is still mounted at {}, not this vehicle's share.", self.root.display()), Some("It is tried again by itself. If this stays, restart the container.".into()));
            self.update_healthy();
            return;
        }
        let root = self.root.clone();
        let listed = with_timeout_one(&self.probe(), FS_TIMEOUT, "Listing the share", move || std::fs::read_dir(&root).map(drop));
        let local = !self.smb_mode();
        if let Err(e) = listed {
            let mounted = {
                let mut i = self.inner.lock().unwrap();
                i.st.readable = false;
                i.st.writable = None;
                i.st.mounted
            };
            if local && e.kind() == std::io::ErrorKind::NotFound {
                self.fail(&format!("{} does not exist.", self.root.display()), Some(add_the_folder(&self.root)));
            } else if local || mounted {
                let msg = if e.kind() == std::io::ErrorKind::TimedOut { e.to_string() } else { node_message(&e, "scandir", &self.root) };
                self.fail(&format!("Cannot read {}: {msg}", self.root.display()), None);
            }
            self.update_healthy();
            return;
        }
        let mounted = {
            let mut i = self.inner.lock().unwrap();
            i.st.readable = true;
            if local && !i.st.mounted {
                i.st.warning = Some(format!("Nothing is mounted at {0}, so the manager is looking at the container's own disk. {1}", self.root.display(), add_the_folder(&self.root)));
            }
            i.st.mounted
        };
        if !local && !mounted {
            // readable but our mount is gone: the container's empty folder is not the share
            self.inner.lock().unwrap().st.readable = false;
            self.update_healthy();
            return;
        }
        let root = self.root.clone();
        let space = with_timeout_one(&self.probe(), FS_TIMEOUT, "Reading free space", move || {
            use std::os::unix::fs::MetadataExt;
            let space = disk_space(&root)?;
            Ok((space, std::fs::metadata(&root).ok().map(|m| m.dev())))
        });
        let due = {
            let mut i = self.inner.lock().unwrap();
            match space {
                Ok(((free, total), dev)) => {
                    i.st.total_bytes = Some(total);
                    i.st.free_bytes = Some(free);
                    i.st.dev = dev;
                }
                Err(_) => {
                    i.st.total_bytes = None;
                    i.st.free_bytes = None;
                    i.st.dev = None;
                }
            }
            // (a full one is tried at every check: writable again soon after something was deleted)
            force_write_check || i.st.full || i.st.writable.is_none() || now() - i.st.write_checked_at.unwrap_or(0.0) > WRITE_CHECK_INTERVAL_MS
        };
        if due {
            self.write_check();
        }
        {
            let mut i = self.inner.lock().unwrap();
            if i.st.writable != Some(false) || i.st.read_only {
                i.st.last_error = None;
                i.st.hint = None;
            }
        }
        self.update_healthy();
    }

    fn write_check(&self) {
        let ro_now = {
            let mut i = self.inner.lock().unwrap();
            i.st.write_checked_at = Some(now());
            i.read_only_now
        };
        if ro_now {
            self.read_only(&format!("{} is mounted read-only", self.root.display()));
            return;
        }
        let r = check_writable_one(&self.root, &self.probe());
        if r.ok {
            let was = {
                let mut i = self.inner.lock().unwrap();
                if r.rename_overwrite.is_some() {
                    i.st.rename_overwrite = r.rename_overwrite;
                }
                let was = i.st.writable;
                i.st.writable = Some(true);
                i.st.read_only = false;
                i.st.full = false;
                was
            };
            if was == Some(false) {
                self.log(Level::Info, "Share is writable again.");
            }
            return;
        }
        if r.rename_overwrite.is_some() {
            self.inner.lock().unwrap().st.rename_overwrite = r.rename_overwrite;
        }
        // a read-only file system the mount table did not show (an NFS export, say): the same
        if r.step.as_deref() == Some(step_words("write")) && r.error.as_deref().unwrap_or("").contains("EROFS") {
            self.read_only(&format!("{} is on a read-only file system", self.root.display()));
            return;
        }
        let full = says_full(r.error.as_deref().unwrap_or(""));
        {
            let mut i = self.inner.lock().unwrap();
            i.st.writable = Some(false);
            i.st.read_only = false;
            i.st.full = full;
        }
        if full {
            // (always the same words, so a check every 30 s logs it once)
            self.fail("Share is not writable: the disk or share is full", Some("Empty the Recycle Bin, or free some space on it.".into()));
            return;
        }
        // (a folder vehicle: no NAS account to speak of)
        let hint = if self.smb.is_none() && r.hint.is_some() && r.step.as_deref() == Some(step_words("write")) { Some(folder_hint(&self.root)) } else { r.hint };
        self.fail(&format!("Share is not writable: {} failed ({})", r.step.unwrap_or_default(), r.error.unwrap_or_default()), hint);
    }

    fn read_only(&self, why: &str) {
        let was = {
            let mut i = self.inner.lock().unwrap();
            let was = i.st.read_only;
            i.st.read_only = true;
            i.st.full = false;
            i.st.writable = Some(false);
            i.st.last_error = None;
            i.st.hint = None;
            was
        };
        if !was {
            self.log(Level::Info, &format!("{why}: footage is only read (the Recycle Bin, Protect, cleanup and replacing originals are off)."));
        }
    }

    fn update_healthy(&self) {
        let changed = {
            let mut i = self.inner.lock().unwrap();
            let prev = i.st.healthy;
            i.st.healthy = i.st.readable && (!self.smb.is_some() || i.st.mounted);
            (prev != i.st.healthy).then_some(i.st.healthy)
        };
        if let Some(h) = changed {
            (self.events)(&self.id, ShareEvent::Health(h));
        }
        (self.events)(&self.id, ShareEvent::Status);
    }

    pub fn state(&self) -> ShareState {
        self.inner.lock().unwrap().st.clone()
    }

    pub fn is_healthy(&self) -> bool {
        self.inner.lock().unwrap().st.healthy
    }

    pub fn is_writable(&self) -> bool {
        let i = self.inner.lock().unwrap();
        i.st.healthy && i.st.writable == Some(true)
    }

    /// Whether files can be deleted here: writable, or not writable only because it is full
    /// (deleting needs no free space, and is what makes some).
    pub fn can_delete(&self) -> bool {
        let i = self.inner.lock().unwrap();
        i.st.healthy && (i.st.writable == Some(true) || (i.st.full && !i.st.read_only))
    }

    /// (tests) The state as a check would leave it.
    #[cfg(test)]
    pub(crate) fn set_state(&self, f: impl FnOnce(&mut ShareState)) {
        f(&mut self.inner.lock().unwrap().st);
    }

    /// share.status(): the state with `network`.
    pub fn status(&self) -> Value {
        let st = self.state();
        let mut out = json!({
            "mode": if self.smb_mode() { "smb" } else { "local" },
            "share": self.smb.as_ref().and_then(|s| s.get("share")).filter(|s| s.as_str().is_some_and(|x| !x.is_empty())),
            "path": self.root.to_string_lossy(), "healthy": st.healthy, "mounted": st.mounted, "fsType": st.fs_type, "source": st.source,
            "readable": st.readable, "writable": st.writable, "readOnly": st.read_only, "renameOverwrite": st.rename_overwrite,
            "totalBytes": st.total_bytes, "freeBytes": st.free_bytes, "lastError": st.last_error, "hint": st.hint, "warning": st.warning,
            "checkedAt": ms_or_null(st.checked_at), "writeCheckedAt": ms_or_null(st.write_checked_at), "mountedAt": ms_or_null(st.mounted_at),
            "network": st.fs_type.as_deref().is_some_and(|t| NETWORK_FS.contains(&t))
        });
        // (not writable only because it is full: no matter of permissions)
        if st.full {
            out["full"] = json!(true);
        }
        out
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if self.smb_mode() {
            // (a mount or check under way ends first, for a few seconds at most; none starts now)
            let mut held = None;
            for _ in 0..100 {
                match self.work.try_lock() {
                    Ok(g) => held = Some(g),
                    Err(std::sync::TryLockError::Poisoned(e)) => held = Some(e.into_inner()),
                    Err(std::sync::TryLockError::WouldBlock) => {}
                }
                if held.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // whatever share is mounted there goes, also one mounted before this process started,
            // and one with files open (lazily): the vehicle's next share is never taken for it
            for lazy in [false, true] {
                if !self.current_mount().as_ref().is_some_and(is_smb_mount) {
                    break;
                }
                self.unmount(lazy);
            }
            if let Some(m) = &self.mounter {
                m.forget(&self.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "22 1 0:21 / / rw,relatime - overlay overlay rw\n\
        30 22 8:1 /footage /footage ro,relatime - ext4 /dev/sda1 rw\n\
        31 22 0:50 / /mnt/nas\\040share rw - cifs //nas/cam rw,vers=3.1.1\n";

    #[test]
    fn the_mount_holding_a_path() {
        let t = "1 0 259:2 / / rw - ext4 /dev/nvme0n1p2 rw\n36 1 8:17 / /footage/car/TeslaCam rw - ext4 /dev/sdb1 rw\n37 1 0:52 / /footage/nas rw shared:5 - cifs //nas/cam rw\n";
        assert_eq!(mount_holding(t, "/footage/car/TeslaCam/RecentClips").as_deref(), Some("ext4 /dev/sdb1 /"));
        assert_eq!(mount_holding(t, "/footage/car/TeslaCamX").as_deref(), Some("ext4 /dev/nvme0n1p2 /"), "a mount point is a whole name");
        assert_eq!(mount_holding(t, "/footage/nas/x").as_deref(), Some("cifs //nas/cam /"));
        assert_eq!(mount_holding(&t.replace("0:52", "0:58"), "/footage/nas/x"), mount_holding(t, "/footage/nas/x"), "a share mounted again is the same");
        assert_eq!(mount_holding("", "/x"), None);
        // a mount point with a space (\\040), two mounts stacked at one point, a folder bound
        let more = format!("{t}40 1 8:33 / /footage/my\\040car rw - ext4 /dev/sdc1 rw\n41 1 0:53 / /footage/nas rw - cifs //nas2/cam rw\n42 1 259:2 /mnt/usb /footage/bound rw - ext4 /dev/nvme0n1p2 rw\n");
        assert_eq!(mount_holding(&more, "/footage/my car/TeslaCam").as_deref(), Some("ext4 /dev/sdc1 /"));
        assert_eq!(mount_holding(&more, "/footage/nas/x").as_deref(), Some("cifs //nas2/cam /"), "the topmost of two at one point");
        assert_eq!(mount_holding(&more, "/footage/bound/TeslaCam").as_deref(), Some("ext4 /dev/nvme0n1p2 /mnt/usb"), "a bound folder is told by its folder");
        let at = mounts_at_and_below(&more, "/footage").unwrap();
        assert_eq!(at[0].0, "/footage", "the one holding the folder first");
        let mut points: Vec<&str> = at.iter().map(|(p, _)| p.as_str()).collect();
        points.sort();
        assert_eq!(points, ["/footage", "/footage/bound", "/footage/car/TeslaCam", "/footage/my car", "/footage/nas"], "each point once");
        assert_eq!(at.iter().find(|(p, _)| p == "/footage/nas").map(|(_, w)| w.as_str()), Some("cifs //nas2/cam /"), "the topmost at a point");
        assert_eq!(mounts_at_and_below(&more, "/footage/car").unwrap(), vec![("/footage/car".to_string(), "ext4 /dev/nvme0n1p2 /".to_string()), ("/footage/car/TeslaCam".to_string(), "ext4 /dev/sdb1 /".to_string())]);
        // a file system mounted over /footage after them: what was mounted below it is hidden
        let over = format!("{more}50 1 0:60 / /footage rw - tmpfs tmpfs rw\n");
        assert_eq!(mount_holding(&over, "/footage/car/TeslaCam/x").as_deref(), Some("tmpfs tmpfs /"));
        assert_eq!(mounts_at_and_below(&over, "/footage").unwrap(), vec![("/footage".to_string(), "tmpfs tmpfs /".to_string())]);
        // one mounted on it afterwards is reached
        let on = format!("{over}51 50 8:49 / /footage/car rw - ext4 /dev/sdd1 rw\n");
        assert_eq!(mount_holding(&on, "/footage/car/x").as_deref(), Some("ext4 /dev/sdd1 /"));
        // a root mount that is its own parent with a namespace root on it: one top, read
        let own = "1 1 0:1 / / rw - ext4 /dev/nvme0n1p2 rw\n36 1 8:17 / /footage/car/TeslaCam rw - ext4 /dev/sdb1 rw\n";
        assert_eq!(mount_holding(own, "/footage/car/TeslaCam/x").as_deref(), Some("ext4 /dev/sdb1 /"));
        // tables where the mount a path reaches depends on the reader's root, which they do not
        // show, are not read: a mount over "/" (rootfs with the real root on it), a chroot's table
        // without "/", several tops (a chroot below a mount with one put over its folder after)
        let over_root = "1 1 0:1 / / rw - rootfs rootfs rw\n25 1 259:2 / / rw - ext4 /dev/nvme0n1p2 rw\n";
        let chroot = "36 20 8:17 / /footage rw - ext4 /dev/sdb1 rw\n37 36 8:33 / /footage/car rw - ext4 /dev/sdc1 rw\n";
        let two = "50 20 8:33 / /footage rw - ext4 /dev/sdc1 rw\n51 20 259:2 / / rw - ext4 /dev/nvme0n1p2 rw\n";
        for t in [over_root, chroot, two] {
            assert_eq!((mount_holding(t, "/footage/x"), mounts_at_and_below(t, "/footage")), (None, None), "{t}");
        }
        assert_eq!(mount_holding(&on, "relative/x"), None);
    }

    /// A NAS mounter that keeps its mounts in a mount table file; `busy`: a plain umount fails
    /// (files open), a lazy one works; `stuck`: both fail.
    struct FakeNas {
        dir: PathBuf,
        busy: AtomicBool,
        stuck: AtomicBool,
        calls: Mutex<Vec<String>>,
    }

    impl FakeNas {
        fn new(name: &str) -> Arc<FakeNas> {
            let dir = std::env::temp_dir().join(format!("lean-share-nas-{name}-{}-{}", std::process::id(), crate::footage::random_hex(3)));
            std::fs::create_dir_all(dir.join("footage")).unwrap();
            std::fs::write(dir.join("mountinfo"), "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n").unwrap();
            Arc::new(FakeNas { dir, busy: AtomicBool::new(false), stuck: AtomicBool::new(false), calls: Mutex::new(Vec::new()) })
        }
        fn put(&self, id: &str, source: &str) {
            let at = self.target(id);
            std::fs::create_dir_all(&at).unwrap();
            let t = std::fs::read_to_string(self.dir.join("mountinfo")).unwrap();
            std::fs::write(self.dir.join("mountinfo"), format!("{t}40 1 0:50 / {} rw - cifs {source} rw\n", at.display())).unwrap();
        }
        fn core(self: &Arc<Self>) -> Arc<dyn Ctx> {
            let core = super::super::ctx::LocalCore::memory();
            core.set_mounter(self.clone());
            Arc::new(core)
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Mounter for FakeNas {
        fn mount(&self, id: &str, smb: &Value) -> MountResult {
            let share = smb["share"].as_str().unwrap();
            self.calls.lock().unwrap().push(format!("mount {share}"));
            if self.stuck.load(Ordering::SeqCst) {
                return MountResult { code: 32, output: "mount error(16): Device or resource busy".into(), ..Default::default() };
            }
            self.put(id, share);
            MountResult::default()
        }
        fn unmount(&self, id: &str, lazy: bool) -> MountResult {
            self.calls.lock().unwrap().push(if lazy { "umount -l".into() } else { "umount".into() });
            if self.stuck.load(Ordering::SeqCst) || (self.busy.load(Ordering::SeqCst) && !lazy) {
                return MountResult { code: 32, output: "target is busy.".into(), ..Default::default() };
            }
            let at = format!(" {} rw ", self.target(id).display());
            let t = std::fs::read_to_string(self.dir.join("mountinfo")).unwrap();
            let mut lines: Vec<&str> = t.lines().collect();
            if let Some(i) = lines.iter().rposition(|l| l.contains(&at)) {
                lines.remove(i);
            }
            std::fs::write(self.dir.join("mountinfo"), format!("{}\n", lines.join("\n"))).unwrap();
            MountResult::default()
        }
        fn forget(&self, _id: &str) {}
        fn target(&self, id: &str) -> PathBuf {
            self.dir.join("footage").join(id)
        }
    }

    fn nas_share(nas: &Arc<FakeNas>, share: &str) -> Arc<Share> {
        Share::new("car", nas.target("car"), Some(json!({ "type": "smb", "share": share, "username": "u", "version": "3.1.1" })), nas.core(), nas.dir.join("mountinfo"), Box::new(|_, _| {}))
    }

    #[test]
    fn an_edited_share_is_never_read_on_the_nas_mounted_before() {
        use crate::footage::vehicles::{Options, Vehicles};
        let nas = FakeNas::new("edit");
        let footage = nas.dir.join("footage");
        let v = Vehicles::new(nas.core(), Options { footage_root: footage.clone(), folder_roots: vec![footage], protected_dirs: vec![], mountinfo: nas.dir.join("mountinfo"), default_tz: None });
        let healthy = || {
            for _ in 0..400 {
                if let Some(st) = v.share("car").map(|s| s.state()).filter(|s| s.healthy) {
                    return st.source.unwrap();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("not healthy: {:?}", v.share("car").map(|s| s.state()));
        };
        let source = |share: &str, password: &str| json!({ "source": { "type": "smb", "share": share, "username": "u", "password": password } });
        let mut car = source("//nasA/TeslaCam", "one");
        car["name"] = json!("Car");
        v.add(&car).unwrap();
        assert_eq!(healthy(), "//nasA/TeslaCam");
        // a clip plays: the plain umount is refused
        nas.busy.store(true, Ordering::SeqCst);
        v.update("car", &source("//nasB/TeslaCam", "one")).unwrap();
        assert_eq!(healthy(), "//nasB/TeslaCam", "the first share read after the edit is the new one");
        assert_eq!(nas.calls(), ["mount //nasA/TeslaCam", "umount", "umount -l", "mount //nasB/TeslaCam"]);
        // another password alone: mounted again with it
        v.update("car", &source("//nasB/TeslaCam", "two")).unwrap();
        assert_eq!(healthy(), "//nasB/TeslaCam");
        assert_eq!(nas.calls()[4..], ["umount", "umount -l", "mount //nasB/TeslaCam"]);
        v.stop_all();
        let _ = std::fs::remove_dir_all(&nas.dir);
    }

    #[test]
    fn a_share_found_mounted_is_kept_when_it_is_this_vehicle_s_and_unmounted_when_it_is_not() {
        // (the server process restarted: the mounts stayed)
        let nas = FakeNas::new("found");
        nas.put("car", "//nasA/TeslaCam");
        let own = nas_share(&nas, "//NASA/TeslaCam").ensure(true);
        assert_eq!((own["healthy"].as_bool(), nas.calls().len()), (Some(true), 0), "the same share: not mounted again");
        let other = nas_share(&nas, "//nasB/TeslaCam").ensure(true);
        assert_eq!((other["healthy"].as_bool(), other["source"].as_str()), (Some(true), Some("//nasB/TeslaCam")));
        assert_eq!(nas.calls(), ["umount -l", "mount //nasB/TeslaCam"]);
        // one that cannot be unmounted is never healthy, and nothing is deleted on it
        nas.stuck.store(true, Ordering::SeqCst);
        let s = nas_share(&nas, "//nasC/TeslaCam");
        let st = s.ensure(true);
        assert_eq!((st["healthy"].as_bool(), s.is_writable(), s.can_delete()), (Some(false), false, false));
        assert!(st["lastError"].as_str().is_some_and(|e| e.contains("//nasB/TeslaCam is still mounted")), "{st}");
        // stopping unmounts it although this process did not mount it
        nas.stuck.store(false, Ordering::SeqCst);
        s.stop();
        assert!(!std::fs::read_to_string(nas.dir.join("mountinfo")).unwrap().contains("cifs"));
        let _ = std::fs::remove_dir_all(&nas.dir);
    }

    #[test]
    fn a_full_disk_is_told_from_a_share_that_cannot_be_written() {
        assert!(says_full("ENOSPC: no space left on device, open '/x'"));
        assert!(says_full(&std::io::Error::from_raw_os_error(libc::ENOSPC).to_string()));
        assert!(says_full(&std::io::Error::from_raw_os_error(libc::EDQUOT).to_string()));
        assert!(!says_full("EACCES: permission denied, open '/x'"));
        let nas = FakeNas::new("full");
        let s = Share::new("car", nas.dir.clone(), None, nas.core(), nas.dir.join("mountinfo"), Box::new(|_, _| {}));
        let set = |read_only: bool, full: bool, healthy: bool| {
            s.set_state(|st| (st.healthy, st.writable, st.read_only, st.full) = (healthy, Some(false), read_only, full));
            (s.is_writable(), s.can_delete())
        };
        assert_eq!(set(false, true, true), (false, true), "full: deleting works");
        assert_eq!(s.status()["full"], true);
        assert_eq!(set(false, false, true), (false, false));
        assert_eq!(set(true, true, true), (false, false));
        assert_eq!(set(false, true, false), (false, false));
        assert_eq!(s.ensure(false)["writable"], true, "a full share is tried again at the next check");
        assert!(s.status().get("full").is_none(), "only said while it is full");
        let _ = std::fs::remove_dir_all(&nas.dir);
    }

    #[test]
    fn mount_table() {
        let m = find_mount(INFO, "/mnt/nas share").unwrap();
        assert_eq!((m.fs_type.as_str(), m.source.as_str()), ("cifs", "//nas/cam"));
        assert!(find_mount(INFO, "/mnt").is_none());
        assert!(on_read_only_mount(INFO, "/footage/car"));
        assert!(!on_read_only_mount(INFO, "/footagex"));
        assert!(!on_read_only_mount(INFO, "/mnt/nas share/x"));
    }

    #[test]
    fn mount_errors_and_tail() {
        assert_eq!(explain_mount_error("mount error(13): Permission denied").unwrap().split(':').next(), Some("Permission denied"));
        assert!(explain_mount_error("mount error(112): Host is down").unwrap().starts_with("Server unreachable"));
        assert!(explain_mount_error("whatever").is_none());
        // (a name that is not found: the form's own field, never a line of .env that does nothing by then)
        let hint = explain_mount_error("mount error: could not resolve address for nas: Unknown error").unwrap();
        assert!(hint.starts_with("Could not resolve the server name.") && hint.contains("the Share field") && !hint.contains("SMB_SHARE"), "{hint}");
        let hint = add_the_folder(Path::new("/footage"));
        assert!(hint.contains("(- /path/to/TeslaCam:/footage)") && !hint.contains("SMB_SHARE"), "{hint}");
        assert_eq!(tail("a\n\n[h264 @ 0x55aa] b\n c \n", 2), "b | c");
    }

    #[test]
    fn write_check_on_a_folder() {
        let d = std::env::temp_dir().join(format!("lean-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let r = check_writable(&d);
        assert!(r.ok, "{r:?}");
        assert_eq!(r.rename_overwrite, Some(true));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        let r = check_writable(&d.join("missing"));
        assert!(!r.ok);
        assert_eq!(r.step.as_deref(), Some("writing a file"));
        assert!(r.error.unwrap().starts_with("ENOENT: no such file or directory, open"));
        assert_eq!(r.hint, None);
    }

    #[test]
    fn a_folder_vehicle_whose_top_folder_is_not_the_app_s_says_so() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let d = std::env::temp_dir().join(format!("lean-share-top-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let root = d.join("car");
        std::fs::create_dir_all(root.join("TeslaCam")).unwrap();
        std::fs::write(d.join("mountinfo"), "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n").unwrap();
        let m = std::fs::metadata(&root).unwrap();
        assert!(folder_hint(&root).contains(&format!("belongs to {}:{} and", m.uid(), m.gid())));
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
        // (permissions do not stop root)
        if unsafe { libc::geteuid() } != 0 {
            let share = Share::new("car", root.clone(), None, Arc::new(crate::footage::ctx::LocalCore::memory()), d.join("mountinfo"), Box::new(|_, _| {}));
            share.ensure(true);
            let st = share.state();
            assert_eq!(st.writable, Some(false));
            let hint = st.hint.unwrap_or_default();
            assert!(hint.contains("top folder") && !hint.contains("NAS"), "{hint}");
        }
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn probes_an_earlier_test_left_behind_are_removed_and_nothing_else() {
        let d = std::env::temp_dir().join(format!("lean-share-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("share")).unwrap();
        std::fs::write(d.join("manager.db"), b"precious").unwrap();
        let s = d.join("share");
        let left = [".sentry-six-manager-check-0123456789ab-a", ".sentry-six-manager-check-0123456789ab-b"];
        for n in left {
            std::fs::write(s.join(n), b"old").unwrap();
        }
        std::os::unix::fs::symlink(d.join("manager.db"), s.join(".sentry-six-manager-check-abcdefabcdef-a")).unwrap();
        let kept = [".sentry-six-manager-check-0123-a", ".sentry-six-manager-check-0123456789ab-c", ".sentry-six-manager-check-0123456789xz-a", "clip.mp4"];
        for n in kept {
            std::fs::write(s.join(n), b"keep").unwrap();
        }
        std::fs::create_dir(s.join(".sentry-six-manager-check-fedcba987654-b")).unwrap();
        remove_old_probes(&s, std::time::SystemTime::now());
        assert_eq!(std::fs::read_dir(&s).unwrap().count(), 8, "a probe changed just now may be another test's");
        // (a probe another test is using, past the step that sets its modified time back to 2020)
        let live = s.join(".sentry-six-manager-check-00000000000a-a");
        std::fs::write(&live, b"new").unwrap();
        let when = std::time::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
        std::fs::File::options().write(true).open(&live).unwrap().set_times(std::fs::FileTimes::new().set_accessed(when).set_modified(when)).unwrap();
        remove_old_probes(&s, std::time::SystemTime::now());
        assert!(live.exists(), "a probe in use is kept though its modified time is old");
        // (the share's clock runs far behind: by its times the probe looks old, but this process
        // is still using it)
        let held = InFlight::new("00000000000a");
        remove_old_probes(&s, std::time::SystemTime::now() + OLD_PROBE * 3);
        assert!(live.exists(), "a probe of a test in flight is kept whatever the clock says");
        drop(held);
        std::fs::remove_file(&live).unwrap();
        remove_old_probes(&s, std::time::SystemTime::now() + OLD_PROBE);
        for n in left {
            assert!(!s.join(n).exists(), "{n}");
        }
        assert!(std::fs::symlink_metadata(s.join(".sentry-six-manager-check-abcdefabcdef-a")).is_err(), "the link is unlinked");
        assert_eq!(std::fs::read(d.join("manager.db")).unwrap(), b"precious");
        for n in kept {
            assert!(s.join(n).exists(), "{n}");
        }
        assert!(s.join(".sentry-six-manager-check-fedcba987654-b").is_dir(), "a folder is never removed");
        let r = check_writable(&s);
        assert!(r.ok, "{r:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_link_planted_under_a_probe_name_never_has_its_target_written() {
        let d = std::env::temp_dir().join(format!("lean-share-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("share")).unwrap();
        std::fs::write(d.join("manager.db"), b"precious").unwrap();
        for n in ["a", "b"] {
            std::os::unix::fs::symlink(d.join("manager.db"), d.join(format!("share/.sentry-six-manager-check-{n}"))).unwrap();
        }
        let r = check_writable(&d.join("share"));
        assert!(r.ok, "{r:?}");
        assert_eq!(std::fs::read(d.join("manager.db")).unwrap(), b"precious");
        assert_eq!(std::fs::read_dir(d.join("share")).unwrap().count(), 0, "the links are unlinked, the probes removed");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_stuck_probe_leaves_one_thread_waiting_and_answers_at_once_until_it_ends() {
        let busy = Arc::new(AtomicBool::new(false));
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let started = std::time::Instant::now();
        let first = with_timeout_one(&busy, Duration::from_millis(50), "Listing the share", move || {
            let _ = wait.recv();
            Ok(())
        });
        assert_eq!(first.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(busy.load(Ordering::SeqCst), "the stuck probe still runs");
        let ran = Arc::new(AtomicBool::new(false));
        let r2 = ran.clone();
        let second = with_timeout_one(&busy, Duration::from_secs(5), "Listing the share", move || {
            r2.store(true, Ordering::SeqCst);
            Ok(())
        });
        assert_eq!(second.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(!ran.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(2), "no second thread, no waiting");
        release.send(()).unwrap();
        for _ in 0..200 {
            if !busy.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(with_timeout_one(&busy, Duration::from_secs(5), "Listing the share", || Ok(7)).unwrap() == 7, "free again once it ended");
        assert!(!busy.load(Ordering::SeqCst));
    }
}
