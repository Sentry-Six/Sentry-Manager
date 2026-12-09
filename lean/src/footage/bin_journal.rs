//! Evidence persisted with each bin member. A missing name and a name we cannot
//! inspect are different observations. Only the former can settle a recorded unlink.
use super::{bin::BIN_DIR, safe_fs};
use crate::converter::owned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Content {
    digest: String,
    /// A witnessed shfs reader will change the landed inode's ctime on close.
    /// Keep its stable inode identity as well as the bytes across that change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stable_inode: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Proof {
    dev: u64,
    ino: u64,
    pub size: u64,
    sec: i64,
    ns: i64,
    // Older bin journals have no ctime. Their original inode or SHA remains authoritative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ctime: Option<(i64, i64)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unstable: bool,
    content: Option<Box<Content>>,
}

fn changed() -> io::Error {
    io::Error::from_raw_os_error(libc::ESTALE)
}

fn vacant(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(io::Error::from_raw_os_error(libc::EEXIST)),
        Err(e) => Err(e),
    }
}

pub(super) fn on_shfs(dir: &Path) -> bool {
    crate::converter::mount_place::Table::read()
        .and_then(|table| table.permission_mount(dir).map(|(fs, _)| fs == "fuse.shfs"))
        .unwrap_or(false)
}

/// After a stop there is no descriptor for the withdrawn name. A second link
/// on shfs now needs a lost witness, even if its spelling resembles libfuse's.
pub(super) fn sole_landing(root: &Path, rel: &str) -> io::Result<bool> {
    let path = safe_fs::pinned(root, &safe_fs::safe_join(root, rel)?)?;
    Ok(!on_shfs(path.path.parent().unwrap()) || std::fs::symlink_metadata(&path.path)?.nlink() == 1)
}

#[derive(Debug)]
struct Unconfirmed(io::Error);
impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Manager couldn't confirm the file names after the move ({}). The item stays in the Recycle Bin untouched.", self.0)
    }
}
impl std::error::Error for Unconfirmed {}

pub(super) fn unconfirmed(e: io::Error) -> io::Error { io::Error::new(e.kind(), Unconfirmed(e)) }
pub(super) fn is_unconfirmed(e: &io::Error) -> bool { e.get_ref().is_some_and(|e| e.is::<Unconfirmed>()) }

fn regular(path: &Path) -> io::Result<File> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !f.metadata()?.is_file() {
        return Err(changed());
    }
    Ok(f)
}

/// Unknown mounts have no durable inode guarantee. In particular mergerfs can use path-based inodes.
pub(super) fn unstable_inodes(mounts: Option<&crate::converter::mount_place::Table>, dir: &Path) -> bool {
    !mounts.and_then(|t| t.permission_mount(dir)).is_some_and(|(fs, _)| {
        matches!(fs, "ext2" | "ext3" | "ext4" | "btrfs" | "xfs" | "zfs" | "tmpfs" | "fuse.shfs")
    })
}

fn change_time(m: &Metadata) -> (i64, i64) {
    (m.ctime(), m.ctime_nsec())
}

impl Proof {
    /// The scan's existing lstat supplies the complete identity on every filesystem.
    pub(super) fn from_stat(m: &Metadata, unstable: bool) -> io::Result<Self> {
        if !m.is_file() {
            return Err(changed());
        }
        Ok(Self {
            dev: if unstable { 0 } else { m.dev() },
            ino: if unstable { 0 } else { m.ino() },
            size: m.len(),
            sec: m.mtime(),
            ns: m.mtime_nsec(),
            ctime: Some(change_time(m)),
            unstable,
            content: None,
        })
    }

    pub(super) fn scan_identity(&self) -> bool {
        self.ctime.is_some() && self.content.is_none()
    }

    pub(super) fn reusable_on(&self, unstable: bool, dir_dev: Option<u64>) -> bool {
        self.scan_identity() && self.unstable == unstable && (unstable || dir_dev == Some(self.dev))
    }

    pub(super) fn has_digest(&self) -> bool {
        self.content.is_some()
    }

    pub(super) fn ready_for_expiry(&self) -> bool {
        !self.unstable_inode() || self.has_digest()
    }

    fn unstable_inode(&self) -> bool {
        // Earlier journals used the presence of a content baseline to select this mode.
        self.unstable || self.content.as_ref().is_some_and(|c| !c.stable_inode)
    }

    fn same_version(&self, m: &Metadata) -> bool {
        m.is_file() && (m.len(), m.mtime(), m.mtime_nsec()) == (self.size, self.sec, self.ns)
            && (self.unstable_inode() || (m.dev(), m.ino()) == (self.dev, self.ino))
    }

    fn matches_stat(&self, m: &Metadata) -> bool {
        self.same_version(m) && self.ctime.is_none_or(|t| t == change_time(m))
    }

    /// A previously journaled rename or link may change ctime. Only an independent
    /// inode identity or a saved full digest can bridge a lost post-move checkpoint.
    pub(super) fn interrupted_move(&self) -> Self {
        let mut proof = self.clone();
        if !self.unstable_inode() || self.has_digest() {
            proof.ctime = None;
        }
        proof
    }

    /// Rebind an interrupted operation to its current name only with its surviving
    /// evidence. An unstable, as-yet-unproven file still requires the saved ctime.
    pub(super) fn at_moved_name(&self, root: &Path, rel: &str) -> io::Result<Self> {
        let pinned = safe_fs::pinned(root, &safe_fs::safe_join(root, rel)?)?;
        let m = std::fs::symlink_metadata(&pinned.path)?;
        if !self.interrupted_move().matches_stat(&m) { return Err(changed()); }
        let mut proof = self.clone();
        proof.ctime = Some(change_time(&m));
        if !proof.matches(&pinned.path, true)? { return Err(changed()); }
        Ok(proof)
    }

    /// Bound both memory and bytes (a growing file cannot extend this job). Check the
    /// held descriptor and the name on both sides of the read, including change time.
    fn digest(&self, path: &Path, mut file: File) -> io::Result<String> {
        let before = file.metadata()?;
        if !self.matches_stat(&before) {
            return Err(changed());
        }
        let mut input = (&mut file).take(self.size.saturating_add(1));
        let mut hash = Sha256::new();
        let mut buf = vec![0; (1024 * 1024).min(self.size.saturating_add(1)) as usize];
        let mut bytes = 0u64;
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 { break; }
            hash.update(&buf[..n]);
            bytes += n as u64;
        }
        let observed = Self::from_stat(&before, self.unstable_inode())?;
        if bytes != self.size || !observed.matches_stat(&file.metadata()?) || !observed.matches_stat(&std::fs::symlink_metadata(path)?) {
            return Err(changed());
        }
        Ok(format!("{:x}", hash.finalize()))
    }

    pub(super) fn open_landed(&self, root: &Path, rel: &str) -> io::Result<(safe_fs::Pinned, File)> {
        let pinned = safe_fs::pinned(root, &safe_fs::safe_join(root, rel)?)?;
        let file = regular(&pinned.path)?;
        if !self.matches_stat(&file.metadata()?) { return Err(changed()); }
        Ok((pinned, file))
    }

    pub(super) fn prove_landed(&self, (pinned, file): (safe_fs::Pinned, File)) -> io::Result<Self> {
        let before = file.metadata()?;
        if !self.matches_stat(&before) { return Err(changed()); }
        let mut proven = self.clone();
        proven.ctime = Some(change_time(&before));
        let digest = proven.digest(&pinned.path, file)?;
        if self.content.as_ref().is_some_and(|prior| prior.digest != digest) {
            return Err(changed());
        }
        proven.content = Some(Box::new(Content { digest, stable_inode: false }));
        Ok(proven)
    }

    /// Rename and link/unlink can advance ctime. Carry the source descriptor or a
    /// verified pin on its new hard link across withdrawal, then require the landed
    /// name to agree with the held file before persisting its new ctime.
    pub(super) fn move_to(&mut self, root: &Path, from: &str, to: &str) -> io::Result<()> {
        let to = safe_fs::pinned(root, &safe_fs::safe_join(root, to)?)?;
        self.move_pinned(root, from, &to, false)
    }

    pub(super) fn move_into(&mut self, root: &Path, from: &str, private: &safe_fs::Pinned) -> io::Result<()> {
        self.move_pinned(root, from, private, true)
    }

    fn move_pinned(&mut self, root: &Path, from: &str, to: &safe_fs::Pinned, private: bool) -> io::Result<()> {
        let from = safe_fs::pinned(root, &safe_fs::safe_join(root, from)?)?;
        let held = File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(&from.path)?;
        let before = held.metadata()?;
        if !self.matches_stat(&before) || !self.matches(&from.path, true)? {
            return Err(changed());
        }
        if !self.unstable_inode() && on_shfs(from.path.parent().unwrap()) && on_shfs(to.path.parent().unwrap()) {
            let mut reader = false;
            let anchor = match owned::rename_noreplace(&from.path, &to.path) {
                Ok(()) => held,
                Err(e) if private && e.raw_os_error() == Some(libc::EINVAL) => {
                    self.require_pinned(&from.path)?;
                    owned::test_hook("shfs-renaming", &from.path, &to.path)?;
                    vacant(&to.path).map_err(unconfirmed)?;
                    from.rename_to(to)?;
                    held
                }
                Err(e) if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::EOPNOTSUPP | libc::ENOSYS)) => {
                    self.require_pinned(&from.path)?;
                    if before.nlink() != 1 {
                        // Preserve EEXIST so an authorized retry can verify a split pair.
                        vacant(&to.path)?;
                        return Err(changed());
                    }
                    std::fs::hard_link(&from.path, &to.path)?;
                    let landing = owned::pin_same_file(&to.path, &before).map_err(unconfirmed)?;
                    reader = owned::shfs_withdraw(&from.path, &to.path, &held, &before).map_err(unconfirmed)?;
                    landing
                }
                Err(e) if private && e.kind() == io::ErrorKind::AlreadyExists => return Err(unconfirmed(e)),
                Err(e) => return Err(e),
            };
            // A link-based move can retire the source dentry. Its surviving anchor was
            // checked against the held inode by shfs_withdraw. For rename the original
            // O_PATH descriptor still names the moved object.
            return self.bind_landing(&anchor, &to.path, reader).map_err(unconfirmed);
        }
        let mut landing = None;
        let moved = owned::move_noreplace_with_landing(&from.path, &to.path, &before, &mut landing);
        let after = landing.as_ref().unwrap_or(&held).metadata()?;
        // A Windows reader may refuse the withdrawal after the new link succeeded.
        // Keep its actual ctime for identifying the split, without adopting a conflicting name.
        if moved.is_ok() || (after.nlink() == 2 && std::fs::symlink_metadata(&to.path).is_ok_and(|m|
            (m.dev(), m.ino()) == (after.dev(), after.ino()))) {
            let mut landed = self.clone();
            landed.ctime = Some(change_time(&after));
            if !self.same_version(&after) || !landed.matches(&to.path, false)? {
                return Err(changed());
            }
            *self = landed;
        }
        moved
    }

    fn bind_landing(&mut self, anchor: &File, path: &Path, reader: bool) -> io::Result<()> {
        let landed = std::fs::symlink_metadata(path)?;
        let after = anchor.metadata()?;
        if !self.same_version(&landed) || !self.same_version(&after) || change_time(&landed) != change_time(&after) {
            return Err(changed());
        }
        let mut next = self.clone();
        next.ctime = Some(change_time(&after));
        next.require_pinned(path)?;
        if reader && after.nlink() == 2 {
            let digest = next.digest(path, regular(path)?)?;
            next.content = Some(Box::new(Content { digest, stable_inode: true }));
            // Only this inode, version and full SHA can survive the delayed unlink.
            next.ctime = None;
        }
        *self = next;
        Ok(())
    }

    /// A filesystem can forbid both no-replace rename and linking a foreign-owned file.
    /// Only an explicitly requested alternate copy uses this path. The bin member remains held.
    pub fn copy_new(&self, root: &Path, from: &str, to: &str) -> io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        let from = safe_fs::pinned(root, &root.join(from))?;
        let to = safe_fs::pinned(root, &root.join(to))?;
        if !self.matches(&from.path, true)? {
            return Err(changed());
        }
        let mut source = regular(&from.path)?;
        let source_id = Self::from_stat(&source.metadata()?, false)?;
        let (digest, bytes) = owned::hash_handle(&mut source, self.size)?;
        if bytes != self.size {
            return Err(changed());
        }
        source.seek(SeekFrom::Start(0))?;
        let mut dest = File::options()
            .create_new(true)
            .write(true)
            .read(true)
            .mode(0o600)
            .open(&to.path)?;
        if io::copy(&mut (&mut source).take(self.size), &mut dest)? != self.size {
            return Err(changed());
        }
        dest.sync_all()?;
        if owned::hash_handle(&mut dest, self.size)? != (digest, self.size)
            || !source_id.matches_stat(&source.metadata()?)
            || !source_id.matches_stat(&std::fs::symlink_metadata(&from.path)?)
            || !Self::from_stat(&dest.metadata()?, false)?.matches_stat(&std::fs::symlink_metadata(&to.path)?)
            || !self.matches(&from.path, true)?
        {
            return Err(changed());
        }
        Ok(())
    }

    fn matches(&self, path: &Path, full: bool) -> io::Result<bool> {
        if !self.matches_stat(&std::fs::symlink_metadata(path)?) {
            return Ok(false);
        }
        if let Some(content) = self.content.as_ref().filter(|_| full) {
            return Ok(self.digest(path, regular(path)?)? == content.digest);
        }
        Ok(true)
    }

    pub fn inspect(&self, root: &Path, rel: &str, full: bool) -> io::Result<Seen> {
        let check = || self.matches(&safe_fs::pinned(root, &safe_fs::safe_join(root, rel)?)?.path, full);
        match check() {
            Ok(true) => Ok(Seen::Match),
            Ok(false) => Ok(Seen::Other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Seen::Absent),
            Err(e) => Err(e),
        }
    }

    /// Finish the journaled direction only when these are the held inode's only two links.
    pub fn withdraw_bin_link(&mut self, root: &Path, from: &str, to: &str) -> io::Result<()> {
        let source = safe_fs::pinned(root, &root.join(from))?;
        let destination = safe_fs::pinned(root, &root.join(to))?;
        let shfs = !self.unstable_inode() && on_shfs(source.path.parent().unwrap());
        let held = if shfs {
            File::options().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(&source.path)?
        } else { regular(&source.path)? };
        let before = held.metadata()?;
        if before.nlink() != 2 {
            return Err(changed());
        }
        self.require_pinned(&source.path)?;
        self.require_pinned(&destination.path)?;
        let landing = owned::pin_same_file(&destination.path, &before)?;
        if shfs {
            let reader = owned::shfs_withdraw(&source.path, &destination.path, &held, &before).map_err(unconfirmed)?;
            return self.bind_landing(&landing, &destination.path, reader).map_err(unconfirmed);
        }
        owned::unlink_move_source(&source.path, &destination.path, &before, 2, false, None)?;
        drop(held);
        self.ctime = Some(change_time(&landing.metadata()?));
        self.require_pinned(&destination.path)
    }

    pub(super) fn stable_on(&self, dir: &Path) -> bool {
        !self.unstable_inode() && !unstable_inodes(crate::converter::mount_place::Table::read().as_ref(), dir)
    }

    pub(super) fn claim_shfs(&mut self, from: &Path, claim: &Path) -> io::Result<owned::ShfsRemoval> {
        if !on_shfs(from.parent().ok_or_else(changed)?) { return Err(changed()); }
        let file = regular(from)?;
        let before = file.metadata()?;
        if !self.matches_stat(&before) { return Err(changed()); }
        self.require_pinned(from)?;
        let removal = owned::ShfsRemoval::claim(from, claim, file, before)?;
        let landed = std::fs::symlink_metadata(claim)?;
        if !self.same_version(&landed) { return Err(changed()); }
        self.ctime = Some(change_time(&landed));
        Ok(removal)
    }

    pub fn require_pinned(&self, path: &Path) -> io::Result<()> {
        if self.matches(path, true)? {
            Ok(())
        } else {
            Err(changed())
        }
    }

    pub fn require(&self, root: &Path, rel: &str, full: bool) -> io::Result<()> {
        match self.inspect(root, rel, full)? {
            Seen::Match => Ok(()),
            Seen::Absent => Err(io::Error::from_raw_os_error(libc::ENOENT)),
            Seen::Other => Err(changed()),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum Seen {
    Match,
    Other,
    Absent,
}

/// The configured source and the actual mounted root must both agree. A remount
/// that changes device or inode deliberately requires intervention.
pub struct Root {
    _fd: File,
    pub path: std::path::PathBuf,
    pub store: String,
}

impl Root {
    pub fn open(vehicle: &crate::app::Vehicle) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        let fd = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(&vehicle.root)?;
        let m = fd.metadata()?;
        let store = format!(
            "{:x}:{}:{}",
            Sha256::digest(vehicle.source_key().as_bytes()),
            m.dev(),
            m.ino()
        );
        let path = std::path::PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
        Ok(Self { _fd: fd, path, store })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Location {
    Footage,
    Bin,
    Both,
    Unknown,
    Deleted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Intent {
    Idle,
    /// The result of a namespace change could not be proven. Replay must not
    /// turn a later matching name into a successful receipt for that operation.
    Inspect,
    Trash,
    Restore { to: String },
    Claim { name: String },
    Unlink { name: String, #[serde(default, skip_serializing_if = "std::ops::Not::not")] witness: bool },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub storage: String,
    pub proof: Proof,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion: Option<Proof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_parent: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_to: Option<String>,
    /// BACKUP- name for an Encoder adoption. Restore uses the public clip name.
    pub origin: String,
    pub location: Location,
    pub intent: Intent,
    pub verified: bool,
    #[serde(default)]
    pub hold: bool,
}

impl Member {
    pub(super) fn hold_unconfirmed(&mut self) {
        self.intent = Intent::Inspect;
        self.location = Location::Unknown;
        self.hold = true;
    }

    pub fn planned(storage: &str, origin: &str, proof: Proof) -> Self {
        Self {
            storage: storage.into(),
            companion: None,
            claim_parent: None,
            copy_to: None,
            verified: !proof.unstable_inode(),
            proof,
            origin: origin.into(),
            location: Location::Footage,
            intent: Intent::Trash,
            hold: false,
        }
    }
}

pub fn relative(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\0')
        && rel.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
        && Path::new(rel).components().all(|c| matches!(c, Component::Normal(_)))
}

pub fn footage_name(rel: &str) -> bool {
    relative(rel) && !rel.split('/').any(|s| s.eq_ignore_ascii_case(BIN_DIR) || managed(s))
}

pub fn managed(name: &str) -> bool {
    name.starts_with(".fuse_hidden") || name.starts_with(".nfs")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, FileTimes};
    use std::io::Write;

    #[test]
    fn rb51_background_digest_distinguishes_equal_size_time_and_samples() {
        let root = std::env::temp_dir().join(format!("bin-hash-{}", crate::footage::random_hex(12)));
        fs::create_dir(&root).unwrap();
        let path = root.join("clip.mp4");
        let bytes = vec![4u8; 8192];
        fs::write(&path, &bytes).unwrap();
        let before = fs::metadata(&path).unwrap();
        // Read the prior journal format. The replacement matches its size, mtime and
        // three sampled regions, but differs from the independently saved full hash.
        let proof: Proof = serde_json::from_value(serde_json::json!({
            "dev":before.dev(), "ino":before.ino(), "size":8192,
            "sec":before.mtime(), "ns":before.mtime_nsec(),
            "content":{"samples":format!("{:x}", Sha256::digest([4u8; 768])),
                       "digest":format!("{:x}", Sha256::digest(&bytes))}
        })).unwrap();
        let other = root.join("different");
        let mut f = File::create(&other).unwrap();
        let mut changed = bytes;
        changed[32] ^= 1;
        f.write_all(&changed).unwrap();
        f.set_times(FileTimes::new().set_modified(before.modified().unwrap()))
            .unwrap();
        drop(f);
        fs::rename(other, &path).unwrap();
        assert_eq!(proof.inspect(&root, "clip.mp4", false).unwrap(), Seen::Match);
        assert_eq!(proof.inspect(&root, "clip.mp4", true).unwrap(), Seen::Other);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rb51_alternate_copy_is_exclusive_and_keeps_the_verified_bin_source() {
        let root = std::env::temp_dir().join(format!("bin-copy-{}", crate::footage::random_hex(12)));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("source"), b"generated clip").unwrap();
        let proof = Proof::from_stat(&fs::metadata(root.join("source")).unwrap(), true).unwrap();
        fs::write(root.join("taken"), b"uploader").unwrap();
        assert_eq!(
            proof.copy_new(&root, "source", "taken").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(root.join("taken")).unwrap(), b"uploader");
        proof.copy_new(&root, "source", "alternate").unwrap();
        assert_eq!(
            fs::read(root.join("alternate")).unwrap(),
            fs::read(root.join("source")).unwrap()
        );
        fs::remove_dir_all(root).unwrap();
    }
}
