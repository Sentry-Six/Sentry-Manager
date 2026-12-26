//! Exercise the replacement sequence on private bytes, using the same
//! no-replace and guarded removal operations as the worker. A trial has no
//! authority over an existing clip or a file left by an earlier trial.
use super::{folder_access::denied, jobstore, mount_place::{ReplacementFs, Table}, owned, scanner};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageNotice {
    pub blocked: bool,
    pub message: String,
}

fn blocked(dir: &Path, reason: &str) -> StorageNotice {
    let advice = if reason == ACCESS { super::folder_access::SHARE_HINT } else { "Open Expert and choose a separate folder on another drive for shrunk clips." };
    StorageNotice { blocked: true, message: format!("{}: {reason} {advice}", dir.display()) }
}

pub(super) fn assess(config: &Value) -> Option<StorageNotice> {
    if config["outputMode"] != "replace" {
        return None;
    }
    let root = fs::canonicalize(config["sourceRoot"].as_str()?).ok()?;
    let Some(dirs) = Table::read().and_then(|t| t.replacement_probe_dirs(&root)) else {
        return Some(blocked(&root, "The app could not check which storage holds the originals."));
    };
    let mut passed = false;
    for dir in dirs {
        let Ok(relative) = dir.strip_prefix(&root) else {
            return Some(blocked(&root, CHECK));
        };
        if relative.iter().any(|n| n.as_encoded_bytes().starts_with(b".")) {
            continue;
        }
        let group =
            root.file_name().into_iter().chain(relative.iter()).find_map(|n| scanner::canonical_group(&n.to_string_lossy()));
        if group.is_some_and(|g| config["includedGroups"].as_array().is_some_and(|groups| !groups.iter().any(|v| v == g))) {
            continue;
        }
        if let Err(reason) = trial(&dir) {
            return Some(blocked(&dir, reason));
        }
        passed = true;
    }
    passed.then(|| StorageNotice { blocked: false, message: "This storage can safely move originals aside while saving shrunk clips. Clips another app is using are tried again later.".into() })
}

const IDENTITY: &str = "This storage could not reliably identify the same file after it was reopened.";
const LINKS: &str = "This storage could not reliably count the names of an open file.";
const MOVE: &str = "This storage could not move a file safely while protecting other files in the folder.";
const RELEASE: &str = "This storage could not safely remove an open file while keeping its verified copy.";
const CHECK: &str = "The app could not finish its storage check.";
const ACCESS: &str = "The app has no write access here.";

fn unfinished(error: io::Error) -> &'static str {
    super::service::log_line(format!("[CONVERTER] Storage check: {error}"));
    if denied(&error) { ACCESS } else { CHECK }
}

// The same name for every trial of this process (one at a time in a folder), so an account
// that may create files but not delete them is left with one of them, not one per trial.
static WRITE_TRIAL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!(".sentry-write-check-{}-{}", std::process::id(), owned::random_hex(8)));
static TURNS: [Mutex<()>; 16] = [const { Mutex::new(()) }; 16];

/// Makes and removes an empty file in `dir`, on the mounts whose own permission bits do
/// not say what the server behind them allows. The folder keeps its date where it can.
pub(super) fn write_trial(dir: &Path) -> io::Result<()> {
    let real = fs::canonicalize(dir)?;
    if Table::read().and_then(|t| t.replacement_mount(&real)) != Some(ReplacementFs::NeedsCheck) {
        return Ok(());
    }
    let mut turn = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&real, &mut turn);
    let _turn = TURNS[std::hash::Hasher::finish(&turn) as usize % TURNS.len()].lock().unwrap_or_else(|e| e.into_inner());
    let parent = dir_file(&real)?;
    let date = parent.metadata().and_then(|m| m.modified());
    let path = fd_path(&parent).join(&*WRITE_TRIAL);
    owned::test_hook("write-trial", &real, &path)?;
    let create = || File::options().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path).map(drop);
    let remove = || owned::test_hook("write-trial-remove", &real, &path).and_then(|_| fs::remove_file(&path));
    let result = match create() {
        // (an earlier trial's, whose removal was refused)
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => remove().and_then(|_| create()),
        other => other,
    }.and_then(|_| remove());
    if let Ok(date) = date {
        let _ = parent.set_times(fs::FileTimes::new().set_modified(date));
    }
    result
}

// Pin both directories. A renamed or replaced parent cannot redirect a trial
// operation. Never sweep a previous trial or recursively delete this directory.
fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}
fn dir_file(p: &Path) -> io::Result<File> {
    File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(p)
}

/// A fresh job or recovery proves its first actual destination. A pinned mount
/// cannot have its ID reused while another clip of that job is using the proof.
#[derive(Default)]
pub(super) struct CheckedMounts(Mutex<HashMap<(String, u64), File>>, Mutex<HashMap<u64, (File, bool)>>);

impl CheckedMounts {
    pub(super) fn check(&self, job: &str, dir: &Path) -> Result<(), StorageNotice> {
        use super::mount_place::mnt_id;
        let id = mnt_id(dir);
        let key = id.map(|id| (job.to_owned(), id));
        if key.as_ref().is_some_and(|k| self.0.lock().unwrap().contains_key(k)) {
            return Ok(());
        }
        let pin = trial(dir).map_err(|reason| blocked(dir, reason))?;
        if let Some(key) = key {
            if mnt_id(&fd_path(&pin)) != id || mnt_id(dir) != id {
                return Err(blocked(dir, CHECK));
            }
            let mut checked = self.0.lock().unwrap();
            if checked.len() >= 64 {
                checked.clear();
            }
            checked.insert(key, pin);
        }
        Ok(())
    }

    pub(super) fn exchange(&self, dir: &Path) -> bool {
        let Some(id) = super::mount_place::mnt_id(dir) else { return false };
        if let Some((_, supported)) = self.1.lock().unwrap().get(&id) { return *supported; }
        let Ok((pin, supported)) = scratch_trial(dir, |folder, tokens| {
            let a = folder.join("original");
            let b = folder.join("candidate");
            let first = create(&a, &tokens[0]).map_err(|_| CHECK)?;
            let second = create(&b, &tokens[1]).map_err(|_| CHECK)?;
            // The actual operation must retain a second name for the original.
            // A mount that only supports no-replace moves uses the move-aside path.
            let backup = folder.join("backup");
            if owned::test_hook("probe-link", &a, &backup).and_then(|_| fs::hard_link(&a, &backup)).is_err() {
                return Ok(false);
            }
            Ok(verified(&backup, &first, 2) && owned::exchange(&a, &b).is_ok()
                && verified(&a, &second, 1) && verified(&b, &first, 2) && verified(&backup, &first, 2))
        }) else { return false };
        if super::mount_place::mnt_id(&fd_path(&pin)) != Some(id) || super::mount_place::mnt_id(dir) != Some(id) { return false; }
        let mut entries = self.1.lock().unwrap();
        if entries.len() >= 64 { entries.clear(); }
        entries.insert(id, (pin, supported));
        supported
    }

    #[cfg(test)]
    pub(super) fn emulate_no_exchange(&self, dir: &Path) {
        let pin = dir_file(dir).unwrap();
        let id = super::mount_place::mnt_id(&fd_path(&pin)).unwrap();
        self.1.lock().unwrap().insert(id, (pin, false));
    }

    pub(super) fn finish(&self, job: &str) {
        self.0.lock().unwrap().retain(|(id, _), _| id != job);
    }
}

/// A successful scratch directory barrier is the only evidence that permits
/// a later unsupported barrier on that same, still-pinned mount.
static SYNCED: std::sync::LazyLock<Mutex<HashMap<u64, File>>> = std::sync::LazyLock::new(Default::default);

pub(super) fn sync_parent(dir: &Path) -> io::Result<()> {
    let f = File::open(dir)?;
    match f.sync_all() {
        Err(error) if matches!(error.raw_os_error(), Some(libc::EINVAL | libc::EOPNOTSUPP | libc::ENOSYS | libc::EISDIR)) => {
            if super::mount_place::mnt_id(&fd_path(&f)).is_some_and(|id| SYNCED.lock().unwrap().contains_key(&id)) { Ok(()) } else { Err(error) }
        }
        other => other,
    }
}

fn remember_barrier(parent: &File) -> io::Result<()> {
    parent.sync_all()?;
    if let Some(id) = super::mount_place::mnt_id(&fd_path(parent)) {
        let mut known = SYNCED.lock().unwrap();
        if known.len() >= 64 { known.clear(); }
        known.insert(id, parent.try_clone()?);
    }
    Ok(())
}

fn trial(dir: &Path) -> Result<File, &'static str> {
    let (parent, ()) = scratch_trial(dir, exercise)?;
    remember_barrier(&parent).map_err(unfinished)?;
    Ok(parent)
}

fn scratch_trial<T>(dir: &Path, test: impl FnOnce(&Path, &[String; 2]) -> Result<T, &'static str>) -> Result<(File, T), &'static str> {
    let parent = dir_file(dir).map_err(unfinished)?;
    let uuid = || jobstore::random_uuid().map_err(|_| CHECK);
    let path = fd_path(&parent).join(format!(".sentry-replace-check-{}", uuid()?));
    let tokens = [uuid()?, uuid()?];
    fs::DirBuilder::new().mode(0o700).create(&path).map_err(unfinished)?;
    let folder = dir_file(&path).map_err(|_| CHECK)?;
    let pinned = fd_path(&folder);
    let result = test(&pinned, &tokens);
    // Cleanup has its own content proof even if the filesystem failed the
    // inode test. Only these known names and this trial's random bytes qualify.
    for name in ["original", "candidate", "alias", "backup", "quarantine"] {
        clean_token(&pinned.join(name), &tokens).map_err(unfinished)?;
    }
    let held = folder.metadata().map_err(|_| CHECK)?;
    let named = fs::symlink_metadata(&path).map_err(|_| CHECK)?;
    if !named.is_dir() || (held.dev(), held.ino()) != (named.dev(), named.ino()) {
        return Err(CHECK);
    }
    fs::remove_dir(&path).map_err(unfinished)?;
    Ok((parent, result?))
}

fn clean_token(path: &Path, tokens: &[String; 2]) -> io::Result<()> {
    let mut held = match File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let st = held.metadata()?;
    if st.is_file() && st.len() == tokens[0].len() as u64 {
        let mut bytes = Vec::new();
        (&mut held).take(st.len() + 1).read_to_end(&mut bytes)?;
        let named = fs::symlink_metadata(path)?;
        if named.is_file()
            && (st.dev(), st.ino(), st.len(), st.mtime(), st.mtime_nsec())
                == (named.dev(), named.ino(), named.len(), named.mtime(), named.mtime_nsec())
            && tokens.iter().any(|t| t.as_bytes() == bytes)
        {
            // Release our handle before cleanup on a client that denies open unlink.
            drop(held);
            return fs::remove_file(path);
        }
    }
    Err(io::Error::other("the scratch name no longer holds our test data"))
}

fn create(path: &Path, token: &str) -> io::Result<owned::Expected> {
    let mut file = File::options().write(true).create_new(true).mode(0o600).open(path)?;
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    let st = file.metadata()?;
    Ok(owned::Expected {
        device: st.dev().to_string(),
        inode: st.ino().to_string(),
        size: st.len(),
        sha256: super::tesla_sei::sha256_hex(token.as_bytes()),
        mtime_ns: None,
    })
}

fn verified(path: &Path, expected: &owned::Expected, links: u64) -> bool {
    owned::force_sync_attributes(path);
    matches!(owned::open_verified(path, expected, false), Ok(owned::Opened::Verified(_, st)) if st.nlink() == links && st.ino() != 0)
}

fn exercise(dir: &Path, tokens: &[String; 2]) -> Result<(), &'static str> {
    let original = dir.join("original");
    let candidate = dir.join("candidate");
    let backup = dir.join("backup");
    let alias = dir.join("alias");
    let a = create(&original, &tokens[0]).map_err(unfinished)?;
    let b = create(&candidate, &tokens[1]).map_err(unfinished)?;
    owned::test_hook("probe-reopen", &original, &candidate).map_err(|_| IDENTITY)?;
    if a.inode == b.inode || !verified(&original, &a, 1) || !verified(&candidate, &b, 1) {
        return Err(IDENTITY);
    }

    match owned::test_hook("probe-link", &original, &alias).and_then(|_| fs::hard_link(&original, &alias)) {
        Ok(()) => {
            owned::test_hook("probe-linked", &original, &alias).map_err(|_| LINKS)?;
            if !verified(&original, &a, 2) || !verified(&alias, &a, 2) {
                return Err(LINKS);
            }
            fs::remove_file(&alias).map_err(|_| LINKS)?;
            if !verified(&original, &a, 1) {
                return Err(LINKS);
            }
        }
        Err(e)
            if matches!(e.raw_os_error(), Some(libc::EOPNOTSUPP | libc::EPERM | libc::EACCES | libc::ENOSYS | libc::EMLINK)) => {}
        Err(_) => return Err(LINKS),
    }

    if !owned::move_noreplace(&original, &candidate).is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists)
        || !verified(&original, &a, 1)
        || !verified(&candidate, &b, 1)
    {
        return Err(MOVE);
    }
    for (from, to, expected) in [(&original, &backup, &a), (&candidate, &original, &b)] {
        let moved = owned::promote(from, to, Some(expected), true, false).map_err(|_| MOVE)?;
        if moved.ownership_mismatch || !moved.atomic_no_replace || !moved.source_removed || !verified(to, expected, 1) {
            return Err(MOVE);
        }
    }
    let mut reader = File::open(&backup).map_err(|_| RELEASE)?;
    let guard = owned::Guard { target: &original, expected: &b, identity_only: false, single_link: true, rehash_at_unlink: true };
    let result = owned::remove_to(&backup, &a, Some(guard), false, &dir.join("quarantine"), true, None).map_err(|_| RELEASE)?;
    if !result.removed
        || result.ownership_mismatch
        || !verified(&original, &b, 1)
        || owned::hash_handle(&mut reader, a.size).map_err(|_| RELEASE)? != (a.sha256, a.size)
    {
        return Err(RELEASE);
    }
    drop(reader);
    File::open(dir).and_then(|f| f.sync_all()).map_err(unfinished)
}
