//! Evidence persisted with each bin member. A missing name and a name we cannot
//! inspect are different observations. Only the former can settle a recorded unlink.
use super::{bin::BIN_DIR, safe_fs};
use crate::converter::owned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Content {
    samples: String,
    digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Proof {
    dev: u64,
    ino: u64,
    pub size: u64,
    sec: i64,
    ns: i64,
    content: Option<Box<Content>>,
}

fn changed() -> io::Error {
    io::Error::from_raw_os_error(libc::ESTALE)
}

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

fn samples(file: &File, size: u64) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut buf = [0; 256];
    for quarter in [1, 2, 3] {
        let at = (size / 4 * quarter).min(size.saturating_sub(256));
        let len = (size - at).min(256) as usize;
        file.read_exact_at(&mut buf[..len], at)?;
        hash.update(&buf[..len]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

impl Proof {
    fn metadata(m: &Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            sec: m.mtime(),
            ns: m.mtime_nsec(),
            content: None,
        }
    }

    /// The slower baseline is taken during the inventory walk, from one open of
    /// the file. Files on a local filesystem need only the walk's existing stat.
    pub fn capture(root: &Path, rel: &str, m: &Metadata, unstable: bool) -> io::Result<Self> {
        if !m.is_file() {
            return Err(changed());
        }
        let mut proof = Self::metadata(m);
        if unstable {
            let pinned = safe_fs::pinned(root, &root.join(rel))?;
            let mut f = regular(&pinned.path)?;
            let before = f.metadata()?;
            if Self::metadata(&before) != proof {
                return Err(changed());
            }
            let samples = samples(&f, proof.size)?;
            let (digest, read) = owned::hash_handle(&mut f, proof.size)?;
            let after = f.metadata()?;
            if read != proof.size
                || Self::metadata(&after) != proof
                || (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec())
            {
                return Err(changed());
            }
            proof.content = Some(Box::new(Content { samples, digest }));
        }
        Ok(proof)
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
        let source_id = Self::metadata(&source.metadata()?);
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
            || Self::metadata(&source.metadata()?) != source_id
            || Self::metadata(&std::fs::symlink_metadata(&from.path)?) != source_id
            || Self::metadata(&std::fs::symlink_metadata(&to.path)?) != Self::metadata(&dest.metadata()?)
            || !self.matches(&from.path, true)?
        {
            return Err(changed());
        }
        Ok(())
    }

    pub fn needs_hash(&self) -> bool {
        self.content.is_some()
    }

    fn matches(&self, path: &Path, full: bool) -> io::Result<bool> {
        let m = std::fs::symlink_metadata(path)?;
        if !m.is_file() || (m.len(), m.mtime(), m.mtime_nsec()) != (self.size, self.sec, self.ns) {
            return Ok(false);
        }
        let Some(content) = &self.content else {
            return Ok((m.dev(), m.ino()) == (self.dev, self.ino));
        };
        let mut f = regular(path)?;
        let before = f.metadata()?;
        if Self::metadata(&before) != Self::metadata(&m) || samples(&f, self.size)? != content.samples {
            return Ok(false);
        }
        if full {
            let (digest, bytes) = owned::hash_handle(&mut f, self.size)?;
            if digest != content.digest || bytes != self.size {
                return Ok(false);
            }
        }
        let named = std::fs::symlink_metadata(path)?;
        Ok(Self::metadata(&named) == Self::metadata(&before)
            && (named.ctime(), named.ctime_nsec()) == (before.ctime(), before.ctime_nsec()))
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

    /// Finish an interrupted two-name restore only when both names are the same
    /// held inode and the bin member and destination are its only two links.
    pub fn withdraw_bin_link(&self, root: &Path, from: &str, to: &str) -> io::Result<()> {
        let source = safe_fs::pinned(root, &root.join(from))?;
        let destination = safe_fs::pinned(root, &root.join(to))?;
        let held = regular(&source.path)?;
        let before = held.metadata()?;
        if before.nlink() != 2 {
            return Err(changed());
        }
        self.require_pinned(&source.path)?;
        self.require_pinned(&destination.path)?;
        owned::unlink_move_source(&source.path, &destination.path, &before, 2, false, None)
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
    Trash,
    Restore { to: String },
    Claim { name: String },
    Unlink { name: String },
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
    pub fn planned(storage: &str, origin: &str, proof: Proof) -> Self {
        Self {
            storage: storage.into(),
            companion: None,
            claim_parent: None,
            copy_to: None,
            verified: !proof.needs_hash(),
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
        let proof = Proof::capture(&root, "clip.mp4", &before, true).unwrap();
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
        let proof = Proof::capture(&root, "source", &fs::metadata(root.join("source")).unwrap(), true).unwrap();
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
