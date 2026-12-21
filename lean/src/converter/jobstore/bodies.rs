//! Where the clips of a job the server holds are kept: on disk, not in memory. A job of
//! 43,000 clips held each clip as parsed JSON (about 6 KB a clip, 260 MB a job); a clip
//! now keeps in memory only what the server reads of every clip (its id, state, tally and
//! a few facts, `Item`), and its whole record, as the JSON the job file holds, here.
//!
//! A `Bodies` is a file of the store's own, in the job store's folder: made without a name
//! (O_TMPFILE), or given one and unlinked at once where the file system cannot, so no other
//! process can open it, nothing lists it, and the system frees it when the last clip
//! kept in it is gone (or the server stops, however it stops). It is written only by
//! appending: a clip's record never changes once written, so a clip is read back by where
//! it was written. Nothing here is the job's record: the job file and its journal are
//! written exactly as before, and are what a restart reads.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub struct Bodies {
    /// unique in this process (a key for the read cache: a record is never written over)
    id: u64,
    file: File,
    /// the end of what was written
    end: Mutex<u64>,
}

impl std::fmt::Debug for Bodies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bodies({})", self.id)
    }
}

impl Bodies {
    /// A new, empty file in `dir`.
    pub fn create(dir: &Path) -> io::Result<Arc<Bodies>> {
        let file = match OpenOptions::new().read(true).write(true).custom_flags(libc::O_TMPFILE | libc::O_CLOEXEC).mode(0o600).open(dir) {
            Ok(f) => f,
            Err(_) => Self::named(dir)?,
        };
        // (a file system that cannot read back a file it holds without a name, as some
        // network and FUSE ones cannot, is not used: the clips are then kept in memory)
        let probe = b"{}";
        file.write_all_at(probe, 0)?;
        let mut back = [0u8; 2];
        file.read_exact_at(&mut back, 0)?;
        if &back != probe {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        Ok(Arc::new(Bodies { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), file, end: Mutex::new(probe.len() as u64) }))
    }

    /// Files a stopped server made by `named` and could not unlink (a name is unlinked as
    /// soon as it is open, so only a stop at that moment, or a file system that refused the
    /// unlink, leaves one): removed, once per process, when the first file is made.
    fn tidy(dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let ours = format!(".clips-{}-", std::process::id());
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with(".clips-") && name.ends_with(".tmp") && !name.starts_with(&ours) && e.file_type().is_ok_and(|t| t.is_file()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// (a file system without O_TMPFILE: a name no one else uses, unlinked as soon as it is open)
    fn named(dir: &Path) -> io::Result<File> {
        static TIDIED: std::sync::Once = std::sync::Once::new();
        TIDIED.call_once(|| Self::tidy(dir));
        for _ in 0..100 {
            let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let p = dir.join(format!(".clips-{}-{}-{}.tmp", std::process::id(), seq, super::now_ms()));
            match OpenOptions::new().read(true).write(true).create_new(true).custom_flags(libc::O_CLOEXEC).mode(0o600).open(&p) {
                Ok(f) => {
                    if let Err(e) = std::fs::remove_file(&p) {
                        drop(f);
                        let _ = std::fs::remove_file(&p);
                        return Err(e);
                    }
                    return Ok(f);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::from_raw_os_error(libc::EEXIST))
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Appends `bytes`; where they start.
    pub fn append(&self, bytes: &[u8]) -> io::Result<u64> {
        let mut end = self.end.lock().unwrap_or_else(|p| p.into_inner());
        let at = *end;
        if let Err(e) = self.file.write_all_at(bytes, at) {
            // (a part that was written is never read: the end stays where it was)
            return Err(e);
        }
        *end = at + bytes.len() as u64;
        Ok(at)
    }

    /// The `len` bytes written at `at`.
    pub fn read(&self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        self.file.read_exact_at(&mut buf, at)?;
        Ok(buf)
    }

    /// How much has been written (for the tests).
    #[cfg(test)]
    pub fn len(&self) -> u64 {
        *self.end.lock().unwrap()
    }
}

/// Records gathered to be appended together (one write for many clips, as a job is read
/// back or written whole): `push` answers where a record will be once `write` has written
/// them.
#[derive(Default)]
pub struct Batch {
    buf: Vec<u8>,
}

impl Batch {
    pub const FULL: usize = 256 * 1024;
    /// Where `bytes` start within the batch.
    pub fn push(&mut self, bytes: &[u8]) -> u64 {
        let at = self.buf.len() as u64;
        self.buf.extend_from_slice(bytes);
        at
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
    /// Appends the batch; where it starts (each record is at that plus where `push` put it).
    pub fn write(&mut self, to: &Bodies) -> io::Result<u64> {
        let at = to.append(&self.buf);
        self.buf.clear();
        at
    }
}
