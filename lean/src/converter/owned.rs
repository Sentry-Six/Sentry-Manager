//! server/posixOwnedFs.js: the only ways the converter removes or renames a
//! file it does not create in that same step. A file is touched only after
//! its device, inode, size and SHA-256 (hashed with the file held open, and
//! unchanged while it was hashed) match what the converter recorded, or,
//! for a file whose content the converter has just proven, its device, inode,
//! size and modification time (`identity_only`).
//!
//! Removal renames the verified file to a private quarantine name first and
//! checks the inode again there before unlinking (it is put back on a
//! mismatch). Promotion calls renameat2(RENAME_NOREPLACE) directly (what
//! native/noreplace-rename.c does for Node); on SMB the CIFS client sends it
//! as a server-side rename that never replaces. Filesystems without it fall
//! back to link + unlink, where link never replaces either.

use crate::core::sha256::Sha256;
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

const HASH_CHUNK: usize = 4 * 1024 * 1024;

pub(super) mod fuse_links;
pub(crate) use fuse_links::{shfs_withdraw, ShfsRemoval};

#[derive(Clone, Copy)]
pub(super) enum MoveLinks<'a> {
    Strict,
    Original { linked: Option<&'a dyn Fn()>, withdrawn: Option<&'a dyn Fn(&File)> },
}

/// What the converter recorded of a file it owns.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Expected {
    pub device: String,
    pub inode: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ns: Option<String>,
}

/// The errno name of an io::Error, as Node's err.code.
pub fn errno_code(e: &io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(n) => errno_name(n),
        None => match e.kind() {
            io::ErrorKind::NotFound => "ENOENT",
            io::ErrorKind::AlreadyExists => "EEXIST",
            io::ErrorKind::PermissionDenied => "EACCES",
            io::ErrorKind::UnexpectedEof => "EIO",
            _ => "EIO",
        },
    }
}

pub fn errno_name(n: i32) -> &'static str {
    match n {
        libc::EEXIST => "EEXIST",
        libc::ENOENT => "ENOENT",
        libc::EINVAL => "EINVAL",
        libc::ENOSYS => "ENOSYS",
        libc::EXDEV => "EXDEV",
        libc::EACCES => "EACCES",
        libc::EPERM => "EPERM",
        libc::EBUSY => "EBUSY",
        libc::ETXTBSY => "ETXTBSY",
        libc::EIO => "EIO",
        libc::ENOTDIR => "ENOTDIR",
        libc::EISDIR => "EISDIR",
        libc::ENOTEMPTY => "ENOTEMPTY",
        libc::EROFS => "EROFS",
        libc::ENOSPC => "ENOSPC",
        libc::ETIMEDOUT => "ETIMEDOUT",
        libc::EHOSTDOWN => "EHOSTDOWN",
        libc::ESTALE => "ESTALE",
        libc::EAGAIN => "EAGAIN",
        libc::ENOTCONN => "ENOTCONN",
        libc::EOPNOTSUPP => "EOPNOTSUPP",
        libc::ELOOP => "ELOOP",
        libc::EMLINK => "EMLINK",
        libc::ENETDOWN => "ENETDOWN",
        libc::EHOSTUNREACH => "EHOSTUNREACH",
        libc::ECONNRESET => "ECONNRESET",
        libc::ECONNABORTED => "ECONNABORTED",
        libc::ENETUNREACH => "ENETUNREACH",
        libc::EBADF => "EBADF",
        _ => "EIO",
    }
}

fn code_err(code: &'static str, msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Other, OwnedError { code, msg: msg.into() })
}

#[derive(Debug)]
pub struct OwnedError {
    pub code: &'static str,
    pub msg: String,
}
impl std::fmt::Display for OwnedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.msg, self.code)
    }
}
impl std::error::Error for OwnedError {}

/// err.code of an error from this module (an errno name or one of ours).
pub fn code_of(e: &io::Error) -> &'static str {
    if let Some(o) = e.get_ref().and_then(|r| r.downcast_ref::<OwnedError>()) {
        return o.code;
    }
    errno_code(e)
}

fn cpath(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| code_err("EINVAL", "path holds a NUL byte"))
}

/// renameat2(from, to, RENAME_NOREPLACE): never replaces `to`.
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    if !from.is_absolute() || !to.is_absolute() {
        return Err(code_err("EINVAL", "noreplace rename needs absolute paths"));
    }
    let (f, t) = (cpath(from)?, cpath(to)?);
    test_hook("rename-noreplace", from, to)?;
    // SAFETY: two valid NUL-terminated paths; renameat2 reads them only.
    let r = unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), libc::RENAME_NOREPLACE) };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) fn exchange(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (cpath(from)?, cpath(to)?);
    // Both names must exist. The kernel preserves the displaced inode at the other name.
    if unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_EXCHANGE) } == 0 {
        Ok(())
    } else { Err(io::Error::last_os_error()) }
}

/// Move a file to `to` only if nothing exists there; falls back to link + unlink.
pub fn move_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    move_checked(from, to, None, None, MoveLinks::Strict, None)
}

/// A link-based move can invalidate the old name's O_PATH handle on 9p. Keep
/// the new alias pinned while both names still identify the same held file.
pub(crate) fn move_noreplace_with_landing(from: &Path, to: &Path, before: &fs::Metadata, landing: &mut Option<File>) -> io::Result<()> {
    move_checked(from, to, Some(before), None, MoveLinks::Strict, Some(landing))
}

pub(crate) fn pin_same_file(path: &Path, expected: &fs::Metadata) -> io::Result<File> {
    let pin = File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path)?;
    if !same_file_version(&pin.metadata()?, expected) { return Err(io::Error::from_raw_os_error(libc::ESTALE)); }
    Ok(pin)
}

fn move_checked(from: &Path, to: &Path, verified: Option<&fs::Metadata>, digest: Option<&Expected>, links: MoveLinks, landing: Option<&mut Option<File>>) -> io::Result<()> {
    match rename_noreplace(from, to) {
        Ok(()) => return Ok(()),
        Err(e) => {
            if !["EINVAL", "ENOSYS", "EOPNOTSUPP"].contains(&code_of(&e)) {
                return Err(e);
            }
        }
    }
    let held = fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(from)?;
    let before = held.metadata()?;
    if !before.is_file() || verified.is_some_and(|st| !same_file_version(&before, st) || before.nlink() != st.nlink()) {
        return Err(io::Error::from_raw_os_error(libc::ESTALE));
    }
    test_hook("noreplace-link", from, to).and_then(|_| fs::hard_link(from, to)).map_err(|error| {
        if matches!(links, MoveLinks::Original { .. }) && error.raw_os_error() == Some(libc::EPERM) {
            code_err("REPLACEMENT_OWNERSHIP", "This storage can't link the original for replacement.")
        } else { error }
    })?;
    if let MoveLinks::Original { linked: Some(record), .. } = links { record(); }
    test_hook("noreplace-linked", from, to)?;
    if let Some(landing) = landing {
        *landing = Some(pin_same_file(to, &before)?);
    }
    held.sync_all()?;
    let pin = fuse_links::pin_for_move(from, held, &before)?;
    let original = matches!(links, MoveLinks::Original { .. });
    force_sync_attributes(from);
    if matches!(links, MoveLinks::Original { withdrawn: Some(_), .. }) && fs::symlink_metadata(from)?.nlink() != 2 {
        return Err(io::Error::from_raw_os_error(libc::ESTALE));
    }
    unlink_move_source(from, to, &before, if original { 2 } else { before.nlink() + 1 }, original, digest)?;
    if let MoveLinks::Original { withdrawn: Some(record), .. } = links { record(&pin); }
    Ok(())
}

fn same_file_version(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.is_file() && a.dev() == b.dev() && a.ino() == b.ino() && a.size() == b.size()
        && (a.mtime(), a.mtime_nsec()) == (b.mtime(), b.mtime_nsec())
}

/// Some share clients cache a link count. On a nonzero answer refresh the
/// held inode itself: its former pathname has already been unlinked.
fn remaining_links(file: &File) -> io::Result<u64> {
    use std::os::fd::AsRawFd;
    let count = file.metadata()?.nlink();
    if count == 0 { return Ok(0); }
    let mut sx: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: AT_EMPTY_PATH names the held descriptor, and sx is writable.
    if unsafe { libc::statx(file.as_raw_fd(), c"".as_ptr(), libc::AT_EMPTY_PATH | libc::AT_STATX_FORCE_SYNC, libc::STATX_NLINK, &mut sx) } == 0
        && sx.stx_mask & libc::STATX_NLINK != 0 {
        return Ok(u64::from(sx.stx_nlink));
    }
    Ok(count)
}

/// The last syscall of a link-based move, including after restart. A path
/// substituted since link(2) must never be unlinked as the moved file.
pub(crate) fn unlink_move_source(from: &Path, to: &Path, held: &fs::Metadata, links: u64, original: bool, digest: Option<&Expected>) -> io::Result<()> {
    test_hook("withdrawing-name", from, to)?;
    if let Some(record) = digest {
        if !matches!(open_verified(to, record, false)?, Opened::Verified(_, _)) {
            return Err(io::Error::from_raw_os_error(libc::ESTALE));
        }
    }
    for name in [to, from] {
        force_sync_attributes(name);
        let st = fs::symlink_metadata(name)?;
        if !same_file_version(&st, held) || (st.nlink() != links && !(original && fuse_links::original_links(name, held, links)?)) {
            return Err(io::Error::from_raw_os_error(libc::ESTALE));
        }
    }
    fs::remove_file(from)?;
    // Some FUSE clients keep this name's old link count for one attribute
    // cache interval after our unlink. Before handing the name to another
    // ownership check, require the same inode and the actual new count.
    for delay_ms in [0, 25, 75, 200, 400, 500] {
        if delay_ms > 0 { std::thread::sleep(std::time::Duration::from_millis(delay_ms)); }
        force_sync_attributes(to);
        let st = fs::symlink_metadata(to)?;
        if !same_file_version(&st, held) { break; }
        if st.nlink() == links - 1 { return Ok(()); }
        if original && fuse_links::original_links(to, held, links - 1)? { return Ok(()); }
        if st.nlink() != links { break; }
    }
    Err(io::Error::from_raw_os_error(libc::ESTALE))
}

pub(super) fn force_sync_attributes(p: &Path) {
    let Ok(c) = cpath(p) else { return };
    let mut sx: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: statx fills a valid out-buffer and refreshes the kernel's
    // cached attributes without following the final component.
    unsafe {
        libc::statx(libc::AT_FDCWD, c.as_ptr(), libc::AT_SYMLINK_NOFOLLOW | libc::AT_STATX_FORCE_SYNC, libc::STATX_BASIC_STATS, &mut sx);
    }
}

fn valid_path(p: &Path) -> bool {
    p.is_absolute() && !p.as_os_str().as_bytes().contains(&0)
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn valid_expected(e: &Expected) -> bool {
    digits(&e.device)
        && digits(&e.inode)
        && e.size <= super::mp4w::MAX_SAFE
        && e.sha256.len() == 64
        && e.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn same_identity(m: &fs::Metadata, e: &Expected) -> bool {
    m.dev().to_string() == e.device && m.ino().to_string() == e.inode
}

pub fn mtime_ns(m: &fs::Metadata) -> String {
    (m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128).to_string()
}

fn identity_only_for(e: &Expected, requested: bool) -> bool {
    requested && e.mtime_ns.as_deref().is_some_and(digits)
}

pub enum Opened {
    Verified(File, fs::Metadata),
    Missing,
    /// which check refused, and the values that did not match (observed != recorded)
    Mismatch(String),
}

/// The fields of `st` that differ from the record, as "dev 1 != 2; ino 3 != 4; size 5 != 6"
/// (observed != recorded); empty when all match.
pub fn identity_diffs(st: &fs::Metadata, e: &Expected) -> String {
    let mut d = Vec::new();
    if st.dev().to_string() != e.device {
        d.push(format!("dev {} != {}", st.dev(), e.device));
    }
    if st.ino().to_string() != e.inode {
        d.push(format!("ino {} != {}", st.ino(), e.inode));
    }
    if st.size() != e.size {
        d.push(format!("size {} != {}", st.size(), e.size));
    }
    d.join("; ")
}

/// "dev:ino A != B" of two stats, or None when they are the same file.
fn dev_ino_diff(now: Option<&fs::Metadata>, want: &fs::Metadata) -> Option<String> {
    match now {
        None => Some("missing".into()),
        Some(m) if !m.is_file() => Some("not a regular file".into()),
        Some(m) if m.dev() != want.dev() || m.ino() != want.ino() => Some(format!("dev:ino {}:{} != {}:{}", m.dev(), m.ino(), want.dev(), want.ino())),
        Some(_) => None,
    }
}

/// SHA-256 of an open file from its start, and how many bytes were read.
pub fn hash_handle(f: &mut File, size: u64) -> io::Result<(String, u64)> {
    use std::io::{Seek, SeekFrom};
    f.seek(SeekFrom::Start(0))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; HASH_CHUNK.min(size.max(1) as usize)];
    let mut n = 0u64;
    loop {
        let r = f.read(&mut buf)?;
        if r == 0 {
            break;
        }
        h.update(&buf[..r]);
        n += r as u64;
    }
    Ok((super::tesla_sei::hex(&h.finalize()), n))
}

/// openVerified: open without following links and prove it is the expected
/// file. The handle stays open for the caller's next step.
pub fn open_verified(target: &Path, e: &Expected, identity_only: bool) -> io::Result<Opened> {
    let mut f = match fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(target) {
        Ok(f) => f,
        Err(err) => {
            return match code_of(&err) {
                "ENOENT" => Ok(Opened::Missing),
                "ELOOP" => Ok(Opened::Mismatch("open: symbolic link (ELOOP)".into())),
                _ => Err(err),
            }
        }
    };
    let st = f.metadata()?;
    if !st.is_file() || !same_identity(&st, e) || st.size() != e.size {
        let d = if st.is_file() { identity_diffs(&st, e) } else { "not a regular file".into() };
        return Ok(Opened::Mismatch(format!("fstat: {d}")));
    }
    if identity_only {
        if Some(mtime_ns(&st)) != e.mtime_ns {
            return Ok(Opened::Mismatch(format!("identity-only: mtime_ns {} != {}", mtime_ns(&st), e.mtime_ns.as_deref().unwrap_or("none"))));
        }
        return Ok(Opened::Verified(f, st));
    }
    let (digest, bytes) = hash_handle(&mut f, e.size)?;
    // written to while it was hashed: the hash proves nothing about it now
    let after = f.metadata()?;
    if bytes != e.size || digest != e.sha256 || mtime_ns(&after) != mtime_ns(&st) || after.size() != st.size() || !same_identity(&after, e) {
        let mut d = Vec::new();
        if bytes != e.size {
            d.push(format!("bytes read {} != size {}", bytes, e.size));
        }
        if digest != e.sha256 {
            d.push("sha256 differs from record".to_string());
        }
        if mtime_ns(&after) != mtime_ns(&st) {
            d.push(format!("mtime_ns changed while hashed {} -> {}", mtime_ns(&st), mtime_ns(&after)));
        }
        if after.size() != st.size() {
            d.push(format!("size changed while hashed {} -> {}", st.size(), after.size()));
        }
        if !same_identity(&after, e) {
            d.push(format!("identity after hash: {}", identity_diffs(&after, e)));
        }
        return Ok(Opened::Mismatch(format!("full hash: {}", d.join("; "))));
    }
    Ok(Opened::Verified(f, st))
}

fn lstat(p: &Path) -> Option<fs::Metadata> {
    fs::symlink_metadata(p).ok()
}

pub(super) fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    if let Ok(mut f) = File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    super::tesla_sei::hex(&b)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveResult {
    pub removed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ownership_mismatch: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub guard_mismatch: bool,
    /// on a mismatch: which check refused and what did not match
    #[serde(skip)]
    pub reason: String,
}

impl RemoveResult {
    fn mismatch(reason: String) -> Self {
        RemoveResult { ownership_mismatch: true, reason, ..Default::default() }
    }
    fn guard(reason: String) -> Self {
        RemoveResult { ownership_mismatch: true, guard_mismatch: true, reason, ..Default::default() }
    }
}

pub struct Guard<'a> {
    pub target: &'a Path,
    pub expected: &'a Expected,
    pub identity_only: bool,
    pub single_link: bool,
    /// The mount may assign the same timestamps to distinct writes.
    pub rehash_at_unlink: bool,
}

/// A journaled artifact has a nonce before its name is changed. This gives
/// recovery the exact quarantine name even on a share where a no-replace
/// move is two syscalls. Unrelated quarantine-looking names confer no right
/// to unlink a second link of a file that is still at its recorded name.
pub(super) fn recorded_quarantine(target: &Path, nonce: &str) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(nonce.as_bytes());
    hash.update([0]);
    hash.update(target.as_os_str().as_bytes());
    let suffix = super::tesla_sei::hex(&hash.finalize()[..8]);
    target.with_file_name(format!(".sentry-owned-remove-{suffix}"))
}

/// removeOwned.remove({ target, expected, guard, identityOnly })
pub fn remove(target: &Path, expected: &Expected, guard: Option<Guard>, identity_only: bool) -> io::Result<RemoveResult> {
    let quarantine = target.with_file_name(format!(".sentry-owned-remove-{}", random_hex(8)));
    remove_to(target, expected, guard, identity_only, &quarantine, false, None)
}

pub(super) fn remove_to(target: &Path, expected: &Expected, guard: Option<Guard>, identity_only: bool, quarantine: &Path, single_link: bool, history: Option<&dyn fuse_links::HiddenHistory>) -> io::Result<RemoveResult> {
    if !valid_path(target) || !valid_expected(expected) || guard.as_ref().is_some_and(|g| !valid_path(g.target) || !valid_expected(g.expected)) {
        return Ok(RemoveResult::mismatch("remove: invalid target, record or guard record".into()));
    }
    let mut guarded = None;
    if let Some(g) = &guard {
        match open_verified(g.target, g.expected, identity_only_for(g.expected, g.identity_only))? {
            Opened::Verified(f, st) => {
                if g.single_link && st.nlink() != 1 {
                    return Ok(RemoveResult::guard(format!("remove guard: nlink {} != 1", st.nlink())));
                }
                f.sync_all()?;
                guarded = Some((f, st));
            }
            Opened::Missing => return Ok(RemoveResult::guard("remove guard (kept file): missing".into())),
            Opened::Mismatch(r) => return Ok(RemoveResult::guard(format!("remove guard (kept file): {r}"))),
        }
    }
    let (file, proof) = match open_verified(target, expected, identity_only_for(expected, identity_only))? {
        Opened::Missing => return Ok(RemoveResult { missing: true, ..Default::default() }),
        Opened::Mismatch(r) => return Ok(RemoveResult::mismatch(format!("remove victim: {r}"))),
        Opened::Verified(f, st) => (f, st),
    };
    let guarded_original = single_link && guard.as_ref().is_some_and(|g| g.single_link);
    let reader_fs = guarded_original.then(|| fuse_links::ReaderFs::of(&file)).flatten();
    let file = if guarded_original { file } else { fuse_links::pin_for_move(target, file, &proof)? };
    let mut victim = (file, proof);
    let links_ok = |path: &Path, st: &fs::Metadata| -> io::Result<bool> {
        Ok(!single_link || st.nlink() == 1 || (reader_fs.is_some() && fuse_links::original_links(path, &victim.1, 1)?))
    };
    if !links_ok(target, &victim.1)? {
        return Ok(RemoveResult::mismatch(format!("remove victim: nlink {} != 1", victim.1.nlink())));
    }
    let witness = if let Some(kind) = reader_fs {
        match fuse_links::Release::quarantine(kind, target, quarantine, &victim.0, &victim.1, Some(expected), history) {
            Err(e) if code_of(&e) == "ESTALE" => return Ok(RemoveResult::mismatch("remove quarantine: could not account for the original's names".into())),
            result => result?,
        }
    } else { None };
    if witness.is_none() { move_checked(target, quarantine, Some(&victim.1), Some(expected), MoveLinks::Strict, None)?; }
    test_hook("quarantined", target, quarantine)?;
    let moved = lstat(quarantine);
    if !moved.as_ref().is_some_and(|m| m.is_file() && m.dev() == victim.1.dev() && m.ino() == victim.1.ino()) {
        // Something replaced the path between the check and the rename: put it back.
        let d = dev_ino_diff(moved.as_ref(), &victim.1).unwrap_or_default();
        let _ = move_noreplace(quarantine, target);
        return Ok(RemoveResult::mismatch(format!("remove quarantine lstat: {d}")));
    }
    if let Some(m) = moved {
        if !links_ok(quarantine, &m)? {
            let _ = move_noreplace(quarantine, target);
            return Ok(RemoveResult::mismatch(format!("remove quarantine: nlink {} != 1", m.nlink())));
        }
        if m.len() != victim.1.len() || mtime_ns(&m) != mtime_ns(&victim.1) {
            let _ = move_noreplace(quarantine, target);
            return Ok(RemoveResult::mismatch("remove quarantine: file changed since verification".into()));
        }
    }
    test_hook("unlinking", target, quarantine)?;
    if let (Some(g), Some((kept, _))) = (guard.as_ref().filter(|g| g.rehash_at_unlink), guarded.as_mut()) {
        let matches = |f: &mut File, expected: &Expected| -> io::Result<bool> {
            let (digest, bytes) = hash_handle(f, expected.size)?;
            Ok(bytes == expected.size && digest == expected.sha256)
        };
        if !matches(&mut victim.0, expected)? || !matches(kept, g.expected)? {
            // Keep both files. Rollback/recovery will require their recorded bytes.
            return Ok(RemoveResult::mismatch("remove quarantine: contents changed before unlink".into()));
        }
    }
    let recheck = guard.as_ref().is_some_and(|g| g.rehash_at_unlink);
    if recheck { force_sync_attributes(quarantine); }
    let Some(named) = lstat(quarantine).filter(|st| same_file_version(st, &victim.1)) else {
        return Ok(RemoveResult::mismatch("remove quarantine: name changed before unlink".into()));
    };
    if recheck {
        let accounted = match &witness {
            Some(w) => w.accounts_before_unlink(quarantine, &victim.0, &victim.1)?,
            None => named.nlink() == 1,
        };
        if !accounted {
            return Ok(RemoveResult::mismatch("remove quarantine: original has an unaccounted link before unlink".into()));
        }
    }
    if let (Some(g), Some((_, gst))) = (&guard, &guarded) {
        let now = lstat(g.target);
        if !now.as_ref().is_some_and(|m| m.dev() == gst.dev() && m.ino() == gst.ino()) {
            let d = match now.as_ref() {
                None => "missing".to_string(),
                Some(m) => format!("dev:ino {}:{} != {}:{}", m.dev(), m.ino(), gst.dev(), gst.ino()),
            };
            let _ = move_noreplace(quarantine, target);
            return Ok(RemoveResult::guard(format!("remove guard (kept file) lstat after quarantine: {d}")));
        }
        // Moving the victim changes its ctime. A distinct kept file must
        // retain the entire version we verified and synced before that move.
        let separate = gst.dev() != victim.1.dev() || gst.ino() != victim.1.ino();
        if now.is_some_and(|m| m.len() != gst.len() || mtime_ns(&m) != mtime_ns(gst) || (g.single_link && m.nlink() != 1)
            || (separate && (m.ctime(), m.ctime_nsec()) != (gst.ctime(), gst.ctime_nsec()))) {
            let _ = move_noreplace(quarantine, target);
            return Ok(RemoveResult::guard("remove guard (kept file) changed during quarantine".into()));
        }
    }
    fs::remove_file(quarantine)?;
    test_hook("unlinked-before-observation", target, quarantine)?;
    if guarded_original {
        let gone = |p: &Path| matches!(fs::symlink_metadata(p), Err(e) if e.kind() == io::ErrorKind::NotFound);
        if !gone(target) || !gone(quarantine) {
            return Ok(RemoveResult::mismatch("remove victim after unlink: backup or quarantine still present".into()));
        }
        if let Some(witness) = witness {
            if !witness.released(quarantine.parent().unwrap(), &victim.0, &victim.1, history)? {
                return Ok(RemoveResult::mismatch("remove victim after unlink: original has an unaccounted link".into()));
            }
        } else {
            let remaining = remaining_links(&victim.0)?;
            if remaining != 0 {
                return Ok(RemoveResult::mismatch(format!("remove victim after unlink: nlink {remaining} != 0")));
            }
        }
        if let (Some(g), Some((_, kept))) = (&guard, &guarded) {
            let now = fs::symlink_metadata(g.target)?;
            if !same_file_version(kept, &now) || now.nlink() != 1 || (kept.ctime(), kept.ctime_nsec()) != (now.ctime(), now.ctime_nsec()) {
                return Ok(RemoveResult::guard("remove guard (kept file) changed at unlink".into()));
            }
        }
    }
    drop(victim);
    drop(guarded);
    Ok(RemoveResult { removed: true, ..Default::default() })
}

/// path.resolve for an absolute path: lexical normalization.
pub fn resolve(p: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(n) => out.push(n),
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoteResult {
    pub atomic_no_replace: bool,
    pub source_removed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ownership_mismatch: bool,
    /// on a mismatch: which check refused and what did not match
    #[serde(skip)]
    pub reason: String,
}

/// renameExclusive.promote({ from, to, expectedSource, removeSource, identityOnly })

/// Kill points for the crash tests (crashPoints.js wraps renameExclusive and
/// the no-replace rename the same way): called around each move.
#[cfg(test)]
pub type TestHook = std::sync::Arc<dyn Fn(&str, &Path, &Path) -> io::Result<()> + Send + Sync>;
#[cfg(test)]
pub static TEST_HOOK: std::sync::RwLock<Option<TestHook>> = std::sync::RwLock::new(None);
/// Held by an in-process test for as long as it has a hook set (the hook is global, and
/// tests run in parallel).
#[cfg(test)]
pub static TEST_HOOK_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn test_hook(event: &str, from: &Path, to: &Path) -> io::Result<()> {
    let h = TEST_HOOK.read().unwrap().clone();
    match h {
        Some(h) => h(event, from, to),
        None => Ok(()),
    }
}

#[cfg(not(test))]
#[inline(always)]
pub(crate) fn test_hook(_event: &str, _from: &Path, _to: &Path) -> io::Result<()> {
    Ok(())
}

pub fn promote(from: &Path, to: &Path, expected: Option<&Expected>, remove_source: bool, identity_only: bool) -> io::Result<PromoteResult> {
    promote_with_links(from, to, expected, remove_source, identity_only, MoveLinks::Strict)
}

pub(super) fn promote_with_links(from: &Path, to: &Path, expected: Option<&Expected>, remove_source: bool, identity_only: bool, links: MoveLinks) -> io::Result<PromoteResult> {
    test_hook("promote-before", from, to)?;
    let r = promote_inner(from, to, expected, remove_source, identity_only, links)?;
    test_hook("promote-after", from, to)?;
    Ok(r)
}

fn promote_inner(from: &Path, to: &Path, expected: Option<&Expected>, remove_source: bool, identity_only: bool, links: MoveLinks) -> io::Result<PromoteResult> {
    if !valid_path(from) || !valid_path(to) || resolve(from) == resolve(to) {
        return Err(code_err("ENOTSUP", "Promotion requires two distinct absolute paths."));
    }
    let mismatch = |reason: String| PromoteResult { atomic_no_replace: true, source_removed: false, ownership_mismatch: true, reason };
    if !remove_source {
        // Keep the source: publish a hard link.
        let st = fs::symlink_metadata(from)?;
        match expected {
            Some(e) if st.is_file() && same_identity(&st, e) && st.size() == e.size => {}
            Some(e) if st.is_file() => return Ok(mismatch(format!("promote (keep source) lstat: {}", identity_diffs(&st, e)))),
            Some(_) => return Ok(mismatch("promote (keep source) lstat: not a regular file".into())),
            None => return Ok(mismatch("promote (keep source): no record".into())),
        }
        fs::hard_link(from, to)?;
        return Ok(PromoteResult { atomic_no_replace: true, source_removed: false, ownership_mismatch: false, reason: String::new() });
    }
    let Some(e) = expected.filter(|e| valid_expected(e)) else { return Ok(mismatch("promote: no valid record".into())) };
    let (file, st) = match open_verified(from, e, identity_only_for(e, identity_only))? {
        Opened::Missing => return Err(code_err("ENOENT", "Source is missing.")),
        Opened::Mismatch(r) => return Ok(mismatch(format!("promote source: {r}"))),
        Opened::Verified(f, st) => (f, st),
    };
    let _pin = fuse_links::pin_for_move(from, file, &st)?;
    move_checked(from, to, Some(&st), Some(e), links, None)?;
    let landed = fs::symlink_metadata(to)?;
    if landed.dev() != st.dev() || landed.ino() != st.ino() {
        let d = format!("promote landed lstat: dev:ino {}:{} != {}:{}", landed.dev(), landed.ino(), st.dev(), st.ino());
        let _ = move_noreplace(to, from);
        return Ok(mismatch(d));
    }
    Ok(PromoteResult { atomic_no_replace: true, source_removed: true, ownership_mismatch: false, reason: String::new() })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkResult {
    Linked,
    /// no hard links here: the caller moves the original aside instead
    Unsupported,
    /// not the expected file, or the link did not land on it: which check
    /// refused and what did not match
    OwnershipMismatch(String),
}

/// renameExclusive.linkBackup({ from, to, expectedSource, identityOnly })
pub fn link_backup(from: &Path, to: &Path, expected: &Expected, identity_only: bool) -> io::Result<LinkResult> {
    link_backup_recording(from, to, expected, identity_only, None)
}

pub(super) fn link_backup_recording(from: &Path, to: &Path, expected: &Expected, identity_only: bool, after_link: Option<&dyn Fn()>) -> io::Result<LinkResult> {
    match test_hook("link-before", from, to) {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => return Ok(LinkResult::Unsupported),
        Err(e) => return Err(e),
        Ok(()) => {}
    }
    let r = link_backup_inner(from, to, expected, identity_only)?;
    if r == LinkResult::Linked {
        if let Some(record) = after_link { record(); }
    }
    test_hook("link-after", from, to)?;
    Ok(r)
}

fn link_backup_inner(from: &Path, to: &Path, expected: &Expected, identity_only: bool) -> io::Result<LinkResult> {
    if !valid_path(from) || !valid_path(to) || resolve(from) == resolve(to) {
        return Err(code_err("ENOTSUP", "Linking requires two distinct absolute paths."));
    }
    if !valid_expected(expected) {
        return Ok(LinkResult::OwnershipMismatch("no valid record of the expected file".into()));
    }
    let (_f, st) = match open_verified(from, expected, identity_only_for(expected, identity_only))? {
        Opened::Missing => return Err(code_err("ENOENT", "Source is missing.")),
        Opened::Mismatch(why) => return Ok(LinkResult::OwnershipMismatch(why)),
        Opened::Verified(f, st) => (f, st),
    };
    if let Err(err) = fs::hard_link(from, to) {
        if ["EPERM", "ENOTSUP", "EOPNOTSUPP", "ENOSYS", "EXDEV", "EMLINK", "EINVAL"].contains(&code_of(&err)) {
            return Ok(LinkResult::Unsupported);
        }
        return Err(err);
    }
    let linked = lstat(to);
    let named = lstat(from);
    let same = |m: &Option<fs::Metadata>| m.as_ref().is_some_and(|m| m.is_file() && m.dev() == st.dev() && m.ino() == st.ino());
    if !same(&linked) || !same(&named) {
        let at = |m: &Option<fs::Metadata>| m.as_ref().map_or_else(|| "missing".to_string(), |m| format!("{}:{}", m.dev(), m.ino()));
        return Ok(LinkResult::OwnershipMismatch(format!("after link: dev:ino original {} / backup {} != {}:{}", at(&named), at(&linked), st.dev(), st.ino())));
    }
    Ok(LinkResult::Linked)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceResult {
    pub replaced: bool,
    pub ownership_mismatch: bool,
    /// on a mismatch: which check refused and what did not match
    pub reason: String,
}

/// renameExclusive.replaceOver({ from, to, keep, expectedSource, expectedTarget, identityOnly }):
/// rename(2) the verified `from` over `to`, which must still be the file
/// `expected_target` names (device, inode) with that same file at `keep`.
pub(super) fn replace_over_recording(from: &Path, to: &Path, keep: &Path, expected: &Expected, original: &Expected, identity_only: bool, use_exchange: bool, withdrawn: Option<&dyn Fn()>) -> io::Result<ReplaceResult> {
    test_hook("replace-before", from, to)?;
    let r = replace_over_inner(from, to, keep, expected, original, identity_only, use_exchange)?;
    if r.replaced && !r.ownership_mismatch {
        if let Some(record) = withdrawn { record(); }
    }
    test_hook("replace-after", from, to)?;
    Ok(r)
}

fn replace_over_inner(from: &Path, to: &Path, keep: &Path, expected: &Expected, original: &Expected, identity_only: bool, use_exchange: bool) -> io::Result<ReplaceResult> {
    let (target_dev, target_ino) = (original.device.as_str(), original.inode.as_str());
    let distinct = {
        let (a, b, c) = (resolve(from), resolve(to), resolve(keep));
        a != b && b != c && a != c
    };
    if !valid_path(from) || !valid_path(to) || !valid_path(keep) || !distinct {
        return Err(code_err("ENOTSUP", "Replacing requires three distinct absolute paths."));
    }
    let no = |reason: String| ReplaceResult { replaced: false, ownership_mismatch: true, reason };
    if !valid_expected(expected) || !digits(target_dev) || !digits(target_ino) {
        return Ok(no("replace-over: invalid candidate record or original dev/ino".into()));
    }
    let (_f, st) = match open_verified(from, expected, identity_only_for(expected, identity_only))? {
        Opened::Missing => return Err(code_err("ENOENT", "Source is missing.")),
        Opened::Mismatch(r) => return Ok(no(format!("replace-over candidate: {r}"))),
        Opened::Verified(f, st) => (f, st),
    };
    let target_diff = |m: &Option<fs::Metadata>| match m {
        None => Some("missing".to_string()),
        Some(m) if !m.is_file() => Some("not a regular file".to_string()),
        Some(m) if m.dev().to_string() != target_dev || m.ino().to_string() != target_ino => Some(format!("dev:ino {}:{} != {}:{}", m.dev(), m.ino(), target_dev, target_ino)),
        Some(_) => None,
    };
    let (named, backed) = (lstat(to), lstat(keep));
    let (at_to, at_keep) = (target_diff(&named), target_diff(&backed));
    if at_to.is_some() || at_keep.is_some() {
        let mut d = Vec::new();
        if let Some(x) = at_to {
            d.push(format!("original name lstat: {x}"));
        }
        if let Some(x) = at_keep {
            d.push(format!("backup name lstat: {x}"));
        }
        return Ok(no(format!("replace-over before rename: {}", d.join("; "))));
    }
    if [named, backed].iter().any(|st| !st.as_ref().is_some_and(|m| m.nlink() == 2)) {
        return Ok(no("replace-over before rename: clip and backup are not the only links".into()));
    }
    if use_exchange {
        exchange(from, to)?;
        // The syscall preserved the displaced file even if another writer changed
        // the ordinary name. Only release it after proving all three placements.
        let verify = || -> io::Result<()> {
            if !matches!(open_verified(to, expected, false)?, Opened::Verified(_, _)) {
                return Err(io::Error::other("ordinary name differs from the verified output"));
            }
            let Opened::Verified(_, displaced) = open_verified(from, original, false)? else {
                return Err(io::Error::other("candidate name differs from the recorded original"));
            };
            unlink_move_source(from, keep, &displaced, 2, true, Some(original))
        };
        if let Err(error) = verify() {
            return Ok(ReplaceResult { replaced: true, ownership_mismatch: true, reason: format!("exchange verification: {error}") });
        }
    } else {
        if !matches!(open_verified(to, original, false)?, Opened::Verified(_, _)) {
            return Ok(no("original content changed before rename".into()));
        }
        fs::rename(from, to)?;
    }
    let landed = match fs::symlink_metadata(to) {
        Ok(st) => st,
        Err(error) => return Ok(ReplaceResult { replaced: true, ownership_mismatch: true, reason: format!("cannot identify ordinary name after swap: {error}") }),
    };
    if landed.dev() != st.dev() || landed.ino() != st.ino() {
        return Ok(ReplaceResult { replaced: true, ownership_mismatch: true, reason: format!("replace-over landed lstat: dev:ino {}:{} != {}:{}", landed.dev(), landed.ino(), st.dev(), st.ino()) });
    }
    Ok(ReplaceResult { replaced: true, ownership_mismatch: false, reason: String::new() })
}

/// The identity record of a file as it is now (tests, and files the
/// converter has just written and read back).
pub fn identity(p: &Path) -> io::Result<Expected> {
    let mut f = fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p)?;
    let st = f.metadata()?;
    if !st.is_file() { return Err(io::Error::from_raw_os_error(libc::EINVAL)); }
    let (sha256, _) = hash_handle(&mut f, st.size())?;
    Ok(Expected { device: st.dev().to_string(), inode: st.ino().to_string(), size: st.size(), sha256, mtime_ns: Some(mtime_ns(&st)) })
}

#[cfg(test)]
mod tests {
    //! test/posixOwnedFs.test.js
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("posix-owned-{tag}-{}-{}", std::process::id(), random_hex(4)));
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn id(p: &Path) -> Expected {
        let mut e = identity(p).unwrap();
        e.mtime_ns = None;
        e
    }
    fn is_mismatch(r: &RemoveResult) -> bool {
        r.ownership_mismatch && !r.guard_mismatch && !r.removed && !r.missing && !r.reason.is_empty()
    }
    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn remove_deletes_only_the_exact_recorded_file() {
        let dir = tmp("rm");
        let f = dir.join("clip.mp4");
        fs::write(&f, "original").unwrap();
        let expected = id(&f);
        fs::write(&f, "replaced").unwrap();
        let r = remove(&f, &expected, None, false).unwrap();
        assert!(is_mismatch(&r));
        assert!(r.reason.starts_with("remove victim: full hash: ") && r.reason.contains("sha256 differs from record"), "{}", r.reason);
        assert_eq!(fs::read_to_string(&f).unwrap(), "replaced", "a mismatching file is never deleted");
        let now = id(&f);
        assert!(remove(&f, &now, None, false).unwrap().removed);
        assert!(!f.exists());
        assert!(remove(&f, &now, None, false).unwrap().missing);
        assert!(names(&dir).is_empty(), "no quarantine file left behind");
        let r = remove(Path::new("relative.mp4"), &now, None, false).unwrap();
        assert!(is_mismatch(&r) && r.reason.contains("invalid target, record"), "{}", r.reason);
        let bad = Expected { sha256: "x".into(), ..now };
        assert!(is_mismatch(&remove(&f, &bad, None, false).unwrap()));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_refuses_symlinks_and_honours_the_guard() {
        let dir = tmp("guard");
        let real = dir.join("real.mp4");
        let link = dir.join("link.mp4");
        fs::write(&real, "data").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let e = id(&real);
        let r = remove(&link, &e, None, false).unwrap();
        assert!(is_mismatch(&r) && r.reason == "remove victim: open: symbolic link (ELOOP)", "{}", r.reason);
        assert!(real.exists());

        let backup = dir.join("BACKUP-clip.mp4");
        let fin = dir.join("clip.mp4");
        fs::write(&backup, "old").unwrap();
        fs::write(&fin, "new").unwrap();
        let b = id(&backup);
        let good = id(&fin);
        fs::write(&fin, "tampered").unwrap();
        let r = remove(&backup, &b, Some(Guard { target: &fin, expected: &good, identity_only: false, single_link: true, rehash_at_unlink: false }), false).unwrap();
        assert!(r.ownership_mismatch && r.guard_mismatch && !r.removed, "backup kept when the final is not the verified one");
        assert!(r.reason.starts_with("remove guard (kept file): fstat: ") && r.reason.contains("size 8 != 3"), "{}", r.reason);
        assert!(backup.exists());
        let fixed = id(&fin);
        assert!(remove(&backup, &b, Some(Guard { target: &fin, expected: &fixed, identity_only: false, single_link: true, rehash_at_unlink: false }), false).unwrap().removed);
        assert!(!backup.exists());
        assert_eq!(fs::read_to_string(&fin).unwrap(), "tampered");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn promote_never_replaces_and_only_moves_the_verified_source() {
        let dir = tmp("promote");
        let from = dir.join("TEMP-H265-clip.mp4");
        let to = dir.join("clip.mp4");
        fs::write(&from, "candidate").unwrap();
        fs::write(&to, "someone else").unwrap();
        let e = id(&from);
        let err = promote(&from, &to, Some(&e), true, false).unwrap_err();
        assert_eq!(code_of(&err), "EEXIST");
        assert_eq!(fs::read_to_string(&to).unwrap(), "someone else");
        fs::remove_file(&to).unwrap();
        let r = promote(&from, &to, Some(&e), true, false).unwrap();
        assert!(r.source_removed && r.atomic_no_replace && !r.ownership_mismatch);
        assert_eq!(fs::read_to_string(&to).unwrap(), "candidate");
        assert!(!from.exists());
        let err = promote(&from, &dir.join("x.mp4"), Some(&e), true, false).unwrap_err();
        assert_eq!(code_of(&err), "ENOENT");

        // keep-source promotion is a hard link
        let src = dir.join("out.partial");
        fs::write(&src, "output").unwrap();
        let i = id(&src);
        let r = promote(&src, &dir.join("out.mp4"), Some(&i), false, false).unwrap();
        assert!(!r.source_removed && !r.ownership_mismatch);
        assert_eq!(fs::metadata(&src).unwrap().nlink(), 2);
        fs::write(&src, "changed!").unwrap();
        let r = promote(&src, &dir.join("out2.mp4"), Some(&i), true, false).unwrap();
        assert!(r.ownership_mismatch);
        assert_eq!(r.reason, "promote source: fstat: size 8 != 6");
        assert!(promote(&src, &src, Some(&i), true, false).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn identity_only_needs_the_recorded_time() {
        let dir = tmp("ident");
        let f = dir.join("a.mp4");
        fs::write(&f, "abc").unwrap();
        let mut e = identity(&f).unwrap();
        e.sha256 = "0".repeat(64); // wrong hash: only the identity check can pass
        assert!(matches!(open_verified(&f, &e, true).unwrap(), Opened::Verified(..)));
        assert!(matches!(open_verified(&f, &e, false).unwrap(), Opened::Mismatch(r) if r == "full hash: sha256 differs from record"));
        let stale = Expected { mtime_ns: Some("123".into()), ..e.clone() };
        let real = mtime_ns(&fs::metadata(&f).unwrap());
        assert!(matches!(open_verified(&f, &stale, true).unwrap(), Opened::Mismatch(r) if r == format!("identity-only: mtime_ns {real} != 123")));
        let moved = Expected { inode: "1".into(), size: 9, ..e.clone() };
        let ino = fs::metadata(&f).unwrap().ino();
        assert!(matches!(open_verified(&f, &moved, true).unwrap(), Opened::Mismatch(r) if r == format!("fstat: ino {ino} != 1; size 3 != 9")));
        // without a time the full check runs
        let no_time = Expected { mtime_ns: None, ..e.clone() };
        assert!(is_mismatch(&remove(&f, &no_time, None, true).unwrap()));
        assert!(remove(&f, &e, None, true).unwrap().removed);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn link_backup_then_replace_over_keeps_the_name() {
        let dir = tmp("replace");
        let orig = dir.join("clip.mp4");
        let backup = dir.join(".clip.backup");
        let cand = dir.join(".clip.candidate");
        fs::write(&orig, "original").unwrap();
        fs::write(&cand, "converted").unwrap();
        let eo = id(&orig);
        let ec = id(&cand);
        assert_eq!(link_backup(&orig, &backup, &eo, false).unwrap(), LinkResult::Linked);
        assert!(link_backup(&orig, &backup, &eo, false).is_err(), "never replaces the backup name");
        // the target must still be the original (same inode at both names)
        let wrong = replace_over_recording(&cand, &orig, &backup, &ec, &Expected { inode: "1".into(), ..eo.clone() }, false, true, None).unwrap();
        assert!(!wrong.replaced && wrong.ownership_mismatch);
        let want = format!("dev:ino {}:{} != {}:1", eo.device, eo.inode, eo.device);
        assert_eq!(wrong.reason, format!("replace-over before rename: original name lstat: {want}; backup name lstat: {want}"));
        let mut stale = ec.clone();
        stale.mtime_ns = Some("5".into());
        let r = replace_over_recording(&cand, &orig, &backup, &stale, &eo, true, true, None).unwrap();
        assert!(!r.replaced && r.reason.starts_with("replace-over candidate: identity-only: mtime_ns ") && r.reason.ends_with(" != 5"), "{}", r.reason);
        let r = replace_over_recording(&cand, &orig, &backup, &ec, &eo, false, true, None).unwrap();
        assert!(r.replaced && !r.ownership_mismatch);
        assert_eq!(fs::read_to_string(&orig).unwrap(), "converted");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "original");
        assert!(!cand.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rb51b_link_fallback_pins_the_landed_file_before_withdrawing_the_source() {
        let dir = tmp("landing-pin");
        let source = dir.join("source");
        let target = dir.join("bin-member");
        fs::write(&source, b"generated").unwrap();
        let original = fs::metadata(&source).unwrap();
        let only = source.clone();
        let _guard = TEST_HOOK_SERIAL.lock().unwrap();
        *TEST_HOOK.write().unwrap() = Some(std::sync::Arc::new(move |event, from, _| {
            if event == "rename-noreplace" && from == only.as_path() { Err(io::Error::from_raw_os_error(libc::EINVAL)) } else { Ok(()) }
        }));
        let mut landing = None;
        let result = move_noreplace_with_landing(&source, &target, &original, &mut landing);
        *TEST_HOOK.write().unwrap() = None;
        result.unwrap();
        let landing = landing.unwrap();
        assert!(!source.exists());
        assert!(same_file_version(&landing.metadata().unwrap(), &fs::metadata(&target).unwrap()));
        fs::rename(&target, dir.join("elsewhere")).unwrap();
        fs::write(&target, b"generated").unwrap();
        assert!(same_file_version(&landing.metadata().unwrap(), &original));
        assert!(!same_file_version(&landing.metadata().unwrap(), &fs::metadata(&target).unwrap()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn noreplace_rename_refuses_an_existing_name() {
        let dir = tmp("nr");
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let e = rename_noreplace(&a, &b).unwrap_err();
        assert_eq!(code_of(&e), "EEXIST");
        assert_eq!(code_of(&rename_noreplace(Path::new("a"), &b).unwrap_err()), "EINVAL");
        fs::remove_file(&b).unwrap();
        move_noreplace(&a, &b).unwrap();
        assert_eq!(fs::read_to_string(&b).unwrap(), "a");
        fs::remove_dir_all(&dir).unwrap();
    }
}
