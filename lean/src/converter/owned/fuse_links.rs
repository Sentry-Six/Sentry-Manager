//! NFS and libfuse can keep a reader's inode under a temporary name. Only a
//! recorded original is eligible for this proof. Hidden entries are
//! observed with lstat; none is opened, renamed or unlinked.
use super::*;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::fd::AsRawFd;

pub(in crate::converter) trait HiddenHistory {
    fn observed(&self, name: &OsStr, when: Observation) -> bool;
    fn remember(&self, name: &OsStr, when: Observation);
}

pub(in crate::converter) enum Observation<'a> {
    Displaced(Option<&'a str>),
    Quarantined { discount: u64, mtime: &'a str },
}

impl Observation<'_> {
    pub(in crate::converter) fn key(&self, name: &OsStr) -> io::Result<CString> {
        let phase = match self {
            Self::Displaced(None) => "displaced".into(),
            Self::Displaced(Some(mtime)) => format!("displaced.{mtime}"),
            Self::Quarantined { discount, mtime } => format!("quarantined.{discount}.{mtime}"),
        };
        CString::new(format!("user.sentry-six.{phase}.{}", name.to_string_lossy())).map_err(|_| stale())
    }
}

#[cfg(test)]
thread_local! {
    pub(in crate::converter) static EMULATE_NFS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

type HiddenLinks = BTreeMap<OsString, fs::Metadata>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReaderFs { Fuse, Nfs }

impl ReaderFs {
    pub(super) fn of(file: &File) -> Option<Self> {
        #[cfg(test)]
        if EMULATE_NFS.with(|n| n.get()) { return Some(Self::Nfs); }
        let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: fstatfs initializes the result on success.
        let magic = unsafe {
            if libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()) != 0 { return None; }
            info.assume_init().f_type
        };
        match magic {
            libc::FUSE_SUPER_MAGIC => Some(Self::Fuse),
            libc::NFS_SUPER_MAGIC => Some(Self::Nfs),
            _ => None,
        }
    }

    fn hidden(self, name: &OsStr) -> bool {
        let bytes = name.as_bytes();
        match self {
            Self::Fuse => bytes.strip_prefix(b".fuse_hidden").is_some_and(|hex| hex.len() == 16
                && hex.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))),
            Self::Nfs => bytes.strip_prefix(b".nfs").is_some_and(|hex| !hex.is_empty()
                && hex.iter().all(u8::is_ascii_hexdigit)),
        }
    }

    fn stat(self, path: &Path) -> io::Result<fs::Metadata> {
        if self == Self::Nfs {
            synced_metadata(libc::AT_FDCWD, &cpath(path)?, libc::AT_SYMLINK_NOFOLLOW, || fs::symlink_metadata(path))
        } else {
            force_sync_attributes(path);
            fs::symlink_metadata(path)
        }
    }

    fn held(self, file: &File) -> io::Result<fs::Metadata> {
        if self == Self::Nfs {
            synced_metadata(file.as_raw_fd(), c"", libc::AT_EMPTY_PATH, || file.metadata())
        } else { file.metadata() }
    }
}

// Require the fresh server attributes to agree with the sample used for
// the proof. A stale handle, a closing reader or a changing count retries
// the whole observation. Failure to refresh confers no unlink authority.
fn synced_metadata(fd: i32, path: &std::ffi::CStr, flags: i32, read: impl FnOnce() -> io::Result<fs::Metadata>) -> io::Result<fs::Metadata> {
    let mask = libc::STATX_TYPE | libc::STATX_INO | libc::STATX_NLINK | libc::STATX_SIZE | libc::STATX_MTIME | libc::STATX_CTIME;
    let mut sx: libc::statx = unsafe { std::mem::zeroed() };
    // SAFETY: the path and the statx output buffer are live throughout.
    if unsafe { libc::statx(fd, path.as_ptr(), flags | libc::AT_STATX_FORCE_SYNC, mask, &mut sx) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let st = read()?;
    if sx.stx_mask & mask != mask || st.dev() != libc::makedev(sx.stx_dev_major, sx.stx_dev_minor)
        || st.ino() != sx.stx_ino || st.size() != sx.stx_size || st.nlink() != u64::from(sx.stx_nlink)
        || st.mode() & libc::S_IFMT != u32::from(sx.stx_mode) & libc::S_IFMT
        || (st.mtime(), st.mtime_nsec()) != (sx.stx_mtime.tv_sec, i64::from(sx.stx_mtime.tv_nsec))
        || (st.ctime(), st.ctime_nsec()) != (sx.stx_ctime.tv_sec, i64::from(sx.stx_ctime.tv_nsec)) { return Err(stale()); }
    Ok(st)
}

fn held_at(file: &File, path: &Path) -> bool {
    // procfs identifies the actual dentry of our already-open file. An ordinary
    // extra hard link with the right spelling and bytes cannot move that dentry.
    let Some((parent, name)) = path.parent().zip(path.file_name()) else { return false };
    let Ok(dir) = fs::canonicalize(parent) else { return false };
    fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).is_ok_and(|held| held == dir.join(name))
}

fn stale() -> io::Error { io::Error::from_raw_os_error(libc::ESTALE) }

/// Pin the verified identity across a no-replace move without registering
/// a FUSE reader on the name about to be withdrawn by the link fallback.
pub(super) fn pin_for_move(path: &Path, file: File, proof: &fs::Metadata) -> io::Result<File> {
    if ReaderFs::of(&file).is_none() { return Ok(file); }
    let pin = File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path)?;
    if !same_file_version(&pin.metadata()?, proof) { return Err(stale()); }
    Ok(pin)
}

// The kernel and FUSE may cache attributes. A reader may also close
// between readdir, lstat and fstat. Re-sample the same identity throughout.
fn sample<T>(mut read: impl FnMut() -> io::Result<Option<T>>) -> io::Result<Option<T>> {
    for ms in [0, 25, 75, 200, 400, 500] {
        if ms != 0 { std::thread::sleep(std::time::Duration::from_millis(ms)); }
        match read() {
            Ok(Some(value)) => return Ok(Some(value)),
            Ok(None) => {}
            Err(e) if e.raw_os_error() == Some(libc::ESTALE) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

fn hidden_links(kind: ReaderFs, dir: &Path, matches: impl Fn(&fs::Metadata) -> bool) -> io::Result<HiddenLinks> {
    let mut names = HiddenLinks::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if !kind.hidden(&name) { continue; }
        let path = entry.path();
        test_hook("fuse-hidden-entry", &path, dir)?;
        let st = match kind.stat(&path) {
            Ok(st) => st,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if matches(&st) {
            names.insert(name, st);
        }
    }
    Ok(names)
}

fn stable(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    same_file_version(a, b) && a.nlink() == b.nlink() && (a.ctime(), a.ctime_nsec()) == (b.ctime(), b.ctime_nsec())
}

/// A non-hidden name supplies the filesystem's full link count. Each
/// additional link, including one outside this folder, must be accounted for.
fn named_snapshot(kind: ReaderFs, path: &Path, proof: &fs::Metadata, ordinary: u64) -> io::Result<Option<(fs::Metadata, HiddenLinks)>> {
    let before = kind.stat(path)?;
    if !same_file_version(&before, proof) { return Err(stale()); }
    if before.nlink() == ordinary { return Ok(Some((before, HiddenLinks::new()))); }
    let hidden = hidden_links(kind, path.parent().ok_or_else(stale)?, |st| same_file_version(st, proof))?;
    let after = kind.stat(path)?;
    Ok((stable(&before, &after) && after.nlink() == ordinary + hidden.len() as u64).then_some((after, hidden)))
}

pub(in crate::converter) fn original_links(path: &Path, proof: &fs::Metadata, ordinary: u64) -> io::Result<bool> {
    let pin = File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path)?;
    let Some(kind) = ReaderFs::of(&pin) else { return Ok(false) };
    Ok(sample(|| named_snapshot(kind, path, proof, ordinary))?.is_some())
}

/// Called just after withdrawing the original clip name. Before that
/// syscall its only links were the clip and our backup. If the mount
/// reports raw counts, bind the one newly exposed alias to this transaction.
pub(in crate::converter) fn displaced_raw_name(path: &Path, expected: &Expected, withdrawn: Option<&File>) -> Option<(OsString, Option<String>)> {
    let pin = File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path).ok()?;
    let kind = ReaderFs::of(&pin)?;
    let st = sample(|| kind.stat(path).map(Some)).ok()??;
    if st.nlink() != 2 || !st.is_file() || !same_identity(&st, expected) || st.size() != expected.size { return None; }
    let (anchor, hidden) = sample(|| named_snapshot(kind, path, &st, 1)).ok()??;
    if hidden.len() != 1 { return None; }
    let (name, alias) = hidden.into_iter().next()?;
    let witnessed = kind == ReaderFs::Fuse || withdrawn.is_some_and(|file| held_at(file, &path.with_file_name(&name)));
    (witnessed && alias.nlink() == anchor.nlink()).then(|| (name, (kind == ReaderFs::Nfs).then(|| mtime_ns(&anchor))))
}

/// A high-level FUSE getattr may subtract one link when the queried name
/// (or descriptor) is hidden. Calibrate that exact open descriptor against
/// the still-visible quarantine, *after* withdrawing its own backup name.
/// It cannot change from an ordinary to a hidden handle at the last unlink.
pub(super) struct Release {
    kind: ReaderFs,
    descriptor_discount: u64,
    hidden_discount: Option<u64>,
    names: Vec<OsString>,
}

impl Release {
    pub(super) fn quarantine(kind: ReaderFs, backup: &Path, quarantine: &Path, file: &File, proof: &fs::Metadata, expected: Option<&super::Expected>, history: Option<&dyn HiddenHistory>) -> io::Result<Option<Self>> {
        let (before, previous) = sample(|| named_snapshot(kind, backup, proof, 1))?.ok_or_else(stale)?;
        // Some libfuse versions discount the hidden node in getattr. On a
        // raw-count mount an ordinary hard link can have exactly the same
        // spelling and stats: require a receipt from the namespace change.
        let version = mtime_ns(proof);
        for (name, alias) in &previous {
            let recorded = || history.is_some_and(|h| h.observed(name, Observation::Displaced((kind == ReaderFs::Nfs).then_some(&version)))
                || h.observed(name, Observation::Quarantined { discount: 0, mtime: &version }));
            if !(kind == ReaderFs::Fuse && alias.nlink() == before.nlink() - 1) && !(alias.nlink() == before.nlink() && recorded()) {
                return Err(stale());
            }
        }
        if kind == ReaderFs::Nfs {
            // A native move keeps the held backup dentry attached to the quarantine.
            // If its last unlink silly-renames it, procfs can identify that exact name.
            match rename_noreplace(backup, quarantine) {
                Ok(()) => return Ok(Some(Self { kind, descriptor_discount: 0, hidden_discount: Some(0), names: previous.into_keys().collect() })),
                Err(e) if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::EOPNOTSUPP | libc::ENOSYS)) => {}
                Err(e) => return Err(e),
            }
        }
        match fs::hard_link(backup, quarantine) {
            Ok(()) => {}
            Err(e) if expected.is_some() && matches!(e.raw_os_error(), Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS | libc::EXDEV | libc::EMLINK)) => return Ok(None),
            Err(e) => return Err(e),
        }
        test_hook("noreplace-linked", backup, quarantine)?;
        file.sync_all()?;
        let (_, linked) = sample(|| named_snapshot(kind, quarantine, proof, 2))?.ok_or_else(stale)?;
        if linked.keys().any(|name| !previous.contains_key(name)) { return Err(stale()); }
        unlink_move_source(backup, quarantine, proof, 2, true, expected)?;
        let witness = sample(|| {
            let Some((anchor, hidden)) = named_snapshot(kind, quarantine, proof, 1)? else { return Ok(None) };
            let held = kind.held(file)?;
            if !same_file_version(&held, proof) { return Err(stale()); }
            let count = if kind == ReaderFs::Nfs { held.nlink() } else { remaining_links(file)? };
            let Some(discount) = anchor.nlink().checked_sub(count) else { return Ok(None) };
            let hidden_discount = hidden.values().next().and_then(|alias| anchor.nlink().checked_sub(alias.nlink()));
            if kind == ReaderFs::Nfs && (discount != 0 || hidden_discount.is_some_and(|d| d != 0)
                || hidden.keys().any(|name| !linked.contains_key(name) && !held_at(file, &quarantine.with_file_name(name)))) { return Ok(None); }
            if discount > 1 || hidden.values().any(|alias| anchor.nlink().checked_sub(alias.nlink()) != hidden_discount)
                || (!hidden.is_empty() && !matches!(hidden_discount, Some(0 | 1))) { return Ok(None); }
            let end = kind.stat(quarantine)?;
            let new = hidden.keys().filter(|name| !linked.contains_key(*name)).count();
            if new > 1 { return Ok(None); } // one backup name was withdrawn
            let names = hidden.into_keys().collect();
            Ok(stable(&anchor, &end).then_some(Self { kind, descriptor_discount: discount, hidden_discount, names }))
        })?.ok_or_else(stale)?;
        if let (Some(h), Some(discount)) = (history, witness.hidden_discount) {
            for name in &witness.names {
                h.remember(name, Observation::Quarantined { discount, mtime: &version });
            }
        }
        Ok(Some(witness))
    }

    /// An alias can appear while the held files are being hashed. Keep the
    /// quarantine name until every observed link is explained at this boundary.
    pub(super) fn accounts_before_unlink(&self, path: &Path, file: &File, proof: &fs::Metadata) -> io::Result<bool> {
        if self.kind == ReaderFs::Fuse { return original_links(path, proof, 1); }
        Ok(sample(|| {
            let Some((anchor, names)) = named_snapshot(self.kind, path, proof, 1)? else { return Ok(None) };
            let held = self.kind.held(file)?;
            let accounted = names.iter().all(|(name, st)| st.nlink() == anchor.nlink()
                && (self.names.contains(name) || held_at(file, &path.with_file_name(name))));
            Ok((stable(&anchor, &held) && accounted).then_some(()))
        })?.is_some())
    }

    pub(super) fn released(&self, dir: &Path, file: &File, proof: &fs::Metadata, history: Option<&dyn HiddenHistory>) -> io::Result<bool> {
        Ok(self.released_names(dir, file, proof, history)?.is_some())
    }

    fn released_names(&self, dir: &Path, file: &File, proof: &fs::Metadata, history: Option<&dyn HiddenHistory>) -> io::Result<Option<HiddenLinks>> {
        let observed = sample(|| {
            let before = self.kind.held(file)?;
            let hidden = hidden_links(self.kind, dir, |st| same_file_version(st, proof))?;
            let actual = hidden.len() as u64;
            let after = self.kind.held(file)?;
            let reported = if self.kind == ReaderFs::Nfs { after.nlink() } else { remaining_links(file)? };
            let known = |name: &OsString| self.names.contains(name) || (self.kind == ReaderFs::Nfs && held_at(file, &dir.join(name)));
            Ok((same_file_version(&after, proof) && stable(&before, &after)
                && reported.checked_add(self.descriptor_discount) == Some(actual)
                && hidden.iter().all(|(name, alias)| {
                    let discount = if self.kind == ReaderFs::Nfs { Some(0) } else { self.hidden_discount };
                    discount.is_some_and(|d| alias.nlink().checked_add(d) == Some(actual) && (d != 0 || known(name)))
                })).then_some(hidden))
        })?;
        let Some(observed) = observed else { return Ok(None) };
        if self.kind == ReaderFs::Nfs {
            if let Some(h) = history {
                for name in observed.keys() { h.remember(name, Observation::Quarantined { discount: 0, mtime: &mtime_ns(proof) }); }
            }
        }
        Ok(Some(observed))
    }
}

// High-level libfuse keeps the withdrawn open name's kernel node at its
// hidden alias. Ordinary hard links can report the same backing st_ino, but
// have separate FUSE nodes. Inotify assigns one watch per kernel inode. Also
// check a known ordinary link as a control before trusting raw link counts.
fn hidden_node(source: &File, hidden: &Path, ordinary: &Path) -> io::Result<bool> {
    use std::os::fd::FromRawFd;
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
    if fd < 0 { return Err(io::Error::last_os_error()); }
    let notify = unsafe { File::from_raw_fd(fd) };
    let watch = |p: &Path, flags| {
        let path = cpath(p)?;
        let wd = unsafe { libc::inotify_add_watch(notify.as_raw_fd(), path.as_ptr(), libc::IN_ATTRIB | flags) };
        if wd < 0 { Err(io::Error::last_os_error()) } else { Ok(wd) }
    };
    let original = watch(&PathBuf::from(format!("/proc/self/fd/{}", source.as_raw_fd())), 0)?;
    Ok(watch(ordinary, libc::IN_DONT_FOLLOW)? != original && watch(hidden, libc::IN_DONT_FOLLOW)? == original)
}

/// Finish an exact two-name move. The remaining ordinary name supplies the
/// undiscounted count, even when its directory differs from the reader's.
pub(crate) fn shfs_withdraw(from: &Path, to: &Path, source: &File, proof: &fs::Metadata) -> io::Result<bool> {
    let kind = ReaderFs::Fuse;
    test_hook("withdrawing-name", from, to)?;
    for name in [from, to] {
        let st = kind.stat(name)?;
        if st.nlink() != 2 || !same_file_version(&st, proof) { return Err(stale()); }
    }
    fs::remove_file(from)?;
    let witnessed = sample(|| {
        match fs::symlink_metadata(from) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => return Err(stale()),
            Err(e) => return Err(e),
        }
        let anchor = kind.stat(to)?;
        if !same_file_version(&anchor, proof) { return Err(stale()); }
        if anchor.nlink() == 1 { return Ok(Some(false)); }
        if anchor.nlink() != 2 { return Ok(None); }
        let dir = from.parent().ok_or_else(stale)?;
        let hidden = hidden_links(kind, dir, |st| same_file_version(st, proof))?;
        if hidden.len() != 1 { return Ok(None); }
        let (name, st) = hidden.into_iter().next().unwrap();
        let witnessed = st.nlink() == 1 || (st.nlink() == 2 && match hidden_node(source, &dir.join(name), to) {
            Ok(same) => same,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        });
        Ok((witnessed && stable(&anchor, &kind.stat(to)?)).then_some(true))
    })?;
    witnessed.ok_or_else(stale)
}

/// Keep the original open across its private claim to calibrate libfuse's
/// descriptor and hidden-name link counts, just as for an Encoder original.
pub(crate) struct ShfsRemoval {
    original: File,
    proof: fs::Metadata,
    release: Release,
}

impl ShfsRemoval {
    pub(crate) fn claim(from: &Path, to: &Path, original: File, proof: fs::Metadata) -> io::Result<Self> {
        if proof.nlink() != 1 || !stable(&proof, &ReaderFs::Fuse.stat(from)?) { return Err(stale()); }
        let release = Release::quarantine(ReaderFs::Fuse, from, to, &original, &proof, None, None)?
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EOPNOTSUPP))?;
        Ok(Self { original, proof, release })
    }

    pub(crate) fn unlink(self, from: &Path, claim: &Path) -> io::Result<bool> {
        let dir = claim.parent().ok_or_else(stale)?;
        let absent = |path| matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound);
        let (anchor, hidden) = sample(|| named_snapshot(ReaderFs::Fuse, claim, &self.proof, 1))?.ok_or_else(stale)?;
        if !absent(from) || hidden.len() != self.release.names.len() { return Err(stale()); }
        for (name, alias) in hidden {
            if !self.release.names.contains(&name) || anchor.nlink().checked_sub(alias.nlink()) != self.release.hidden_discount {
                return Err(stale());
            }
            if self.release.hidden_discount == Some(0) && !hidden_node(&self.original, &dir.join(name), claim)? {
                return Err(stale());
            }
        }
        let st = ReaderFs::Fuse.stat(claim)?;
        if !stable(&anchor, &st) { return Err(stale()); }
        fs::remove_file(claim)?;
        if !absent(claim) || !absent(from) { return Err(stale()); }
        let observed = self.release.released_names(dir, &self.original, &self.proof, None)?.ok_or_else(stale)?;
        drop(self.original);
        let remaining = hidden_links(ReaderFs::Fuse, dir, |st| same_file_version(st, &self.proof))?;
        if remaining.keys().any(|name| !observed.contains_key(name)) { return Err(stale()); }
        Ok(!remaining.is_empty())
    }
}

/// In the gap before the completed-unlink receipt, a surviving reader
/// can still prove where *all* the original's links are. No observed
/// name means no evidence; an outside move and an unlink then look alike.
pub(in crate::converter) fn released_after_stop(dir: &Path, expected: &Expected, history: &dyn HiddenHistory) -> io::Result<bool> {
    let Some(kind) = ReaderFs::of(&File::open(dir)?) else { return Ok(false) };
    Ok(sample(|| {
        let entries = hidden_links(kind, dir, |st| st.is_file() && same_identity(st, expected) && st.size() == expected.size)?;
        if entries.is_empty() { return Ok(Some(false)); }
        let count = entries.len() as u64;
        for (name, st) in entries {
            let Some(discount @ (0 | 1)) = count.checked_sub(st.nlink()) else { return Ok(None) };
            if kind == ReaderFs::Nfs && discount != 0 { return Ok(None); }
            let proof = Observation::Quarantined { discount, mtime: &mtime_ns(&st) };
            if !history.observed(&name, proof) { return Ok(None); }
            let path = dir.join(name);
            match kind.stat(&path) {
                Ok(now) if stable(&st, &now) => {}
                Ok(_) => return Ok(None),
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        Ok(Some(true))
    })?.unwrap_or(false))
}
