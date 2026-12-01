//! libfuse can keep a reader's inode under a temporary name. Only a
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
    Displaced,
    Quarantined { discount: u64, mtime: &'a str },
}

impl Observation<'_> {
    pub(in crate::converter) fn key(&self, name: &OsStr) -> io::Result<CString> {
        let phase = match self {
            Self::Displaced => "displaced".into(),
            Self::Quarantined { discount, mtime } => format!("quarantined.{discount}.{mtime}"),
        };
        CString::new(format!("user.sentry-six.{phase}.{}", name.to_string_lossy())).map_err(|_| stale())
    }
}

type HiddenLinks = BTreeMap<OsString, fs::Metadata>;

pub(super) fn on_fuse(file: &File) -> bool {
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fstatfs initializes the entire result on success.
    unsafe { libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()) == 0 && info.assume_init().f_type == libc::FUSE_SUPER_MAGIC }
}

fn stale() -> io::Error { io::Error::from_raw_os_error(libc::ESTALE) }

/// Pin the verified identity across a no-replace move without registering
/// a FUSE reader on the name about to be withdrawn by the link fallback.
pub(super) fn pin_for_move(path: &Path, file: File, proof: &fs::Metadata) -> io::Result<File> {
    if !on_fuse(&file) { return Ok(file); }
    let pin = File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path)?;
    if !same_file_version(&pin.metadata()?, proof) { return Err(stale()); }
    Ok(pin)
}

// The kernel and FUSE may cache attributes. A reader may also close
// between readdir, lstat and fstat. Re-sample the same identity throughout.
fn sample<T>(mut read: impl FnMut() -> io::Result<Option<T>>) -> io::Result<Option<T>> {
    for ms in [0, 25, 75, 200, 400, 500] {
        if ms != 0 { std::thread::sleep(std::time::Duration::from_millis(ms)); }
        if let Some(value) = read()? { return Ok(Some(value)); }
    }
    Ok(None)
}

fn hidden_links(dir: &Path, matches: impl Fn(&fs::Metadata) -> bool) -> io::Result<HiddenLinks> {
    let mut names = HiddenLinks::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(hex) = name.as_bytes().strip_prefix(b".fuse_hidden") else { continue };
        if hex.len() != 16 || !hex.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c)) { continue; }
        let path = entry.path();
        test_hook("fuse-hidden-entry", &path, dir)?;
        force_sync_attributes(&path);
        let st = match fs::symlink_metadata(path) {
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
fn named_snapshot(path: &Path, proof: &fs::Metadata, ordinary: u64) -> io::Result<Option<(fs::Metadata, HiddenLinks)>> {
    force_sync_attributes(path);
    let before = fs::symlink_metadata(path)?;
    if !same_file_version(&before, proof) { return Err(stale()); }
    if before.nlink() == ordinary { return Ok(Some((before, HiddenLinks::new()))); }
    let hidden = hidden_links(path.parent().ok_or_else(stale)?, |st| same_file_version(st, proof))?;
    force_sync_attributes(path);
    let after = fs::symlink_metadata(path)?;
    Ok((stable(&before, &after) && after.nlink() == ordinary + hidden.len() as u64).then_some((after, hidden)))
}

pub(in crate::converter) fn original_links(path: &Path, proof: &fs::Metadata, ordinary: u64) -> io::Result<bool> {
    let pin = File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path)?;
    if !on_fuse(&pin) { return Ok(false); }
    Ok(sample(|| named_snapshot(path, proof, ordinary))?.is_some())
}

/// Called just after withdrawing the original clip name. Before that
/// syscall its only links were the clip and our backup. If the mount
/// reports raw counts, bind the one newly exposed alias to this transaction.
pub(in crate::converter) fn displaced_raw_name(path: &Path, expected: &Expected) -> Option<OsString> {
    let st = fs::symlink_metadata(path).ok()?;
    if st.nlink() != 2 || !st.is_file() || !same_identity(&st, expected) || st.size() != expected.size { return None; }
    let pin = File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(path).ok()?;
    if !on_fuse(&pin) { return None; }
    let (anchor, hidden) = named_snapshot(path, &st, 1).ok()??;
    if hidden.len() != 1 { return None; }
    let (name, alias) = hidden.into_iter().next()?;
    (alias.nlink() == anchor.nlink()).then_some(name)
}

/// A high-level FUSE getattr may subtract one link when the queried name
/// (or descriptor) is hidden. Calibrate that exact open descriptor against
/// the still-visible quarantine, *after* withdrawing its own backup name.
/// It cannot change from an ordinary to a hidden handle at the last unlink.
pub(super) struct Release {
    descriptor_discount: u64,
    hidden_discount: Option<u64>,
    names: Vec<OsString>,
}

impl Release {
    pub(super) fn quarantine(backup: &Path, quarantine: &Path, file: &File, proof: &fs::Metadata, history: Option<&dyn HiddenHistory>) -> io::Result<Option<Self>> {
        let (before, previous) = sample(|| named_snapshot(backup, proof, 1))?.ok_or_else(stale)?;
        // Some libfuse versions discount the hidden node in getattr. On a
        // raw-count mount an ordinary hard link can have exactly the same
        // spelling and stats: require a receipt from the namespace change.
        let version = mtime_ns(proof);
        for (name, alias) in &previous {
            let recorded = || history.is_some_and(|h| h.observed(name, Observation::Displaced)
                || h.observed(name, Observation::Quarantined { discount: 0, mtime: &version }));
            if alias.nlink() != before.nlink() - 1 && !(alias.nlink() == before.nlink() && recorded()) {
                return Err(stale());
            }
        }
        match fs::hard_link(backup, quarantine) {
            Ok(()) => {}
            Err(e) if matches!(e.raw_os_error(), Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS | libc::EXDEV | libc::EMLINK)) => return Ok(None),
            Err(e) => return Err(e),
        }
        test_hook("noreplace-linked", backup, quarantine)?;
        file.sync_all()?;
        let (_, linked) = sample(|| named_snapshot(quarantine, proof, 2))?.ok_or_else(stale)?;
        if linked.keys().any(|name| !previous.contains_key(name)) { return Err(stale()); }
        unlink_move_source(backup, quarantine, proof, 2, true)?;
        let witness = sample(|| {
            let Some((anchor, hidden)) = named_snapshot(quarantine, proof, 1)? else { return Ok(None) };
            let held = file.metadata()?;
            if !same_file_version(&held, proof) { return Err(stale()); }
            let Some(discount) = anchor.nlink().checked_sub(remaining_links(file)?) else { return Ok(None) };
            let hidden_discount = hidden.values().next().and_then(|alias| anchor.nlink().checked_sub(alias.nlink()));
            if discount > 1 || hidden.values().any(|alias| anchor.nlink().checked_sub(alias.nlink()) != hidden_discount)
                || (!hidden.is_empty() && !matches!(hidden_discount, Some(0 | 1))) { return Ok(None); }
            force_sync_attributes(quarantine);
            let new = hidden.keys().filter(|name| !linked.contains_key(*name)).count();
            if new > 1 { return Ok(None); } // one backup name was withdrawn
            let names = hidden.into_keys().collect();
            Ok(stable(&anchor, &fs::symlink_metadata(quarantine)?).then_some(Self { descriptor_discount: discount, hidden_discount, names }))
        })?.ok_or_else(stale)?;
        if let (Some(h), Some(discount)) = (history, witness.hidden_discount) {
            for name in &witness.names {
                h.remember(name, Observation::Quarantined { discount, mtime: &version });
            }
        }
        Ok(Some(witness))
    }

    pub(super) fn released(&self, dir: &Path, file: &File, proof: &fs::Metadata) -> io::Result<bool> {
        Ok(sample(|| {
            let before = file.metadata()?;
            let hidden = hidden_links(dir, |st| same_file_version(st, proof))?;
            let actual = hidden.len() as u64;
            let reported = remaining_links(file)?;
            let after = file.metadata()?;
            Ok((same_file_version(&after, proof) && stable(&before, &after)
                && reported.checked_add(self.descriptor_discount) == Some(actual)
                && hidden.iter().all(|(name, alias)| self.hidden_discount.is_some_and(|d| alias.nlink().checked_add(d) == Some(actual)
                    && (d != 0 || self.names.contains(name)))))
                .then_some(()))
        })?.is_some())
    }
}

/// In the gap before the completed-unlink receipt, a surviving reader
/// can still prove where *all* the original's links are. No observed
/// name means no evidence; an outside move and an unlink then look alike.
pub(in crate::converter) fn released_after_stop(dir: &Path, expected: &Expected, history: &dyn HiddenHistory) -> io::Result<bool> {
    if !on_fuse(&File::open(dir)?) { return Ok(false); }
    Ok(sample(|| {
        let entries = hidden_links(dir, |st| st.is_file() && same_identity(st, expected) && st.size() == expected.size)?;
        if entries.is_empty() { return Ok(Some(false)); }
        let count = entries.len() as u64;
        for (name, st) in entries {
            let Some(discount @ (0 | 1)) = count.checked_sub(st.nlink()) else { return Ok(None) };
            let proof = Observation::Quarantined { discount, mtime: &mtime_ns(&st) };
            if !history.observed(&name, proof) { return Ok(None); }
            let path = dir.join(name);
            force_sync_attributes(&path);
            match fs::symlink_metadata(path) {
                Ok(now) if stable(&st, &now) => {}
                Ok(_) => return Ok(None),
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        Ok(Some(true))
    })?.unwrap_or(false))
}
