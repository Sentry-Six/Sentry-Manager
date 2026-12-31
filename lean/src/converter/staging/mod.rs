//! src/main/converter/staging.js: every file the converter creates, moves or
//! removes outside its own job records goes through here, journaled in the
//! job file before each step so a stop at any point can prove what it owns.
//!
//! Ported for the configuration the server runs (server/converterHost.js):
//! the posix owned-file adapters of `owned` (atomic ownership check, guarded
//! removal, content and identity checks, replace-by-link) and identity
//! cleanup of the converter's private temp folder. The Node module's other
//! branches (desktop adapters without those guarantees) are not needed by
//! the server and are left out; nothing here is weaker than what the server
//! does today.

mod access;
mod ops;
mod recover;

use super::jobstore::states::{ArtifactState, ReplacementPhase};
use super::owned::{self, errno_code, Expected};
use super::mount_place::ReplacementFs;
use super::snapshot::{Artifact, Registry, Validate};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use crate::core::sha256::Sha256;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub use ops::{Adopted, Prepared, Reserved, Staged};
pub use recover::{Cleaned, Recovered};

pub const OWNED_PATH_FIELDS: [&str; 6] = ["stagedSource", "encodedCandidate", "publicationSnapshot", "destinationPartial", "replacementCandidate", "replacementBackup"];

pub fn message_of(code: &str) -> &'static str {
    match code {
        "INVALID_TRANSACTION_INPUT" => "The file transaction request is invalid.",
        "INSUFFICIENT_STAGING_SPACE" => "There is not enough local space to stage this file.",
        "STAGING_BUSY" => "Another file is already staged.",
        "STAGING_FAILED" => "The source file could not be staged.",
        "CANCELLED" => "The file transaction was cancelled.",
        "INVALID_PUBLICATION_ARTIFACT" => "The verified publication artifact is invalid.",
        "FOOTAGE_DRIVE_FULL" => "The footage drive is full. The original was kept.",
        "PUBLICATION_ARTIFACT_CHANGED" => "The verified publication artifact changed before publication.",
        "PUBLICATION_ARTIFACT_CONSUMED" => "The verified publication artifact was already consumed.",
        "PUBLICATION_CLEANUP_FAILED" => "The verified publication artifact could not be cleaned up.",
        "DESTINATION_COLLISION" => "The destination already exists.",
        "PARTIAL_COLLISION" => "An unrelated partial file already exists.",
        "DESTINATION_WRITE_FAILED" => "The destination could not be written safely.",
        "ATOMIC_PROMOTION_UNSUPPORTED" => "This filesystem does not support safe atomic publication.",
        "DESTINATION_VALIDATION_FAILED" => "The destination did not pass read-back validation.",
        "SOURCE_OUTSIDE_ROOT" => "The replacement source is outside the selected source root.",
        "SOURCE_CHANGED" => "The original changed after input capture. Retain it and restart with a stable source.",
        "SOURCE_AUTHORITY_REQUIRED" => "The original input version is unknown. Preserve recovery files and restart safely.",
        "REPLACEMENT_STORAGE_UNSAFE" => "This storage cannot safely replace originals. Choose a separate folder for shrunk clips.",
        "CLIP_IN_USE" => "Another program may be using this clip. It will be tried again later.",
        "REPLACEMENT_COLLISION" => "An unrelated replacement artifact already exists.",
        "REPLACEMENT_FAILED" => "The original file could not be replaced safely.",
        READ_ONLY => "The original's folder is read-only for this server, so its converted copy could not be saved beside it.",
        "CHECKSUM_RECORD_FAILED" => "The original's checksum could not be recorded on the share before replacing it; the original was kept.",
        "JOURNAL_SPACE_LOW" => "The app's data folder is almost full. Free up space and resume shrinking.",
        "JOURNAL_SYNC_FAILED" => "The app could not safely save changes to its data folder. The original was kept.",
        "REPLACEMENT_OWNERSHIP" => "This storage can't replace originals it doesn't own. Use a separate folder or fix the original's ownership on the host.",
        "SOURCE_ACCESS_CHANGED" => "The app could not preserve who can access this clip. It was kept as recorded.",
        "INSUFFICIENT_REPLACEMENT_SPACE" => "There is not enough free space beside the original for its verified replacement.",
        "REPLACEMENT_SPACE_UNAVAILABLE" => "Free space on the original volume could not be checked safely.",
        "FINAL_VALIDATION_FAILED" => "The replaced file did not pass final validation.",
        "ROLLBACK_FAILED" => "Automatic replacement rollback could not be completed.",
        "TRANSACTION_STATE_PERSIST_FAILED" => "The file transaction phase could not be persisted.",
        "OWNED_CLEANUP_FAILED" => "An owned artifact could not be cleaned up safely.",
        "UNSAFE_OWNED_PATH" => "An owned artifact path failed its safety check.",
        "MANUAL_INTERVENTION" => "This file transaction requires manual intervention.",
        "RECOVERY_ACTION_INVALID" => "The recovery action is invalid.",
        _ => "The file transaction failed.",
    }
}

/// A save that ended with its final file in place (error.validFinal), or
/// any save's result.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub final_path: String,
    pub output_bytes: u64,
    /// Taken from the open file verified at its final name during an in-place swap.
    pub replacement: Option<crate::scanner::ClipIdentity>,
    pub phase: Option<ReplacementPhase>,
    pub owned_paths: Paths,
    pub owned_artifacts: Artifacts,
    pub cleanup_pending: Vec<String>,
}

/// FileTransactionError (tx = true) or a raw filesystem error (its errno name).
#[derive(Debug, Clone, PartialEq)]
pub struct TxError {
    pub code: String,
    pub tx: bool,
    pub message: String,
    pub cleanup_pending: Option<Vec<String>>,
    pub valid_final: Option<Box<Saved>>,
    pub rolled_back: Option<(Paths, Artifacts)>,
    /// The guarded unlink completed; only its subsequent directory sync failed.
    unlink_completed: bool,
    /// UNSAFE_OWNED_PATH and SOURCE_CHANGED only: which check refused and
    /// the values that did not match ("check: field observed != recorded;
    /// ..."). No file contents, no secrets; the code and message stay as
    /// they are.
    pub detail: Option<String>,
}

impl TxError {
    pub fn new(code: &str) -> TxError {
        TxError { code: code.into(), tx: true, message: message_of(code).into(), cleanup_pending: None, valid_final: None, rolled_back: None, unlink_completed: false, detail: None }
    }
}

/// The check that names the first full read of an original (capture_source).
const CAPTURE_CHECK: &str = "capture-source";

/// The longest refusal detail kept (in bytes, cut at a character boundary).
pub const MAX_DETAIL: usize = 600;

/// An UNSAFE_OWNED_PATH refusal: `check` names the check that refused,
/// `detail` the values that did not match. One log line per refusal, naming
/// the file (its name only) the check was about.
pub fn unsafe_path(check: &str, target: &str, detail: impl AsRef<str>) -> TxError {
    let d = check_detail(check, detail.as_ref());
    let name = Path::new(target).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    super::say::warn_each("owned-path", format!("[CONVERTER] UNSAFE_OWNED_PATH refusal on {name:?}: {d}"));
    TxError { detail: Some(d), ..TxError::new("UNSAFE_OWNED_PATH") }
}

/// "check: detail", at most MAX_DETAIL bytes (cut at a character boundary).
fn check_detail(check: &str, detail: &str) -> String {
    let mut d = if detail.is_empty() { check.to_string() } else { format!("{check}: {detail}") };
    if d.len() > MAX_DETAIL {
        let mut cut = MAX_DETAIL;
        while !d.is_char_boundary(cut) {
            cut -= 1;
        }
        d.truncate(cut);
    }
    d
}

/// A SOURCE_CHANGED refusal: the original is not provably the version this
/// clip was converted from, so it is kept as it is. `check` names the check
/// that refused, `detail` what did not match (observed != recorded). The
/// service logs it once, with the clip's name.
pub fn source_changed(check: &str, detail: impl AsRef<str>) -> TxError {
    TxError { detail: Some(check_detail(check, detail.as_ref())), ..TxError::new("SOURCE_CHANGED") }
}

/// txe(code), with the refusal's detail when the code is UNSAFE_OWNED_PATH
/// or SOURCE_CHANGED.
fn refuse(code: &str, check: &str, target: &str, detail: impl AsRef<str>) -> TxError {
    match code {
        "UNSAFE_OWNED_PATH" => unsafe_path(check, target, detail),
        "SOURCE_CHANGED" => source_changed(check, detail),
        _ => txe(code),
    }
}

/// Kinds of the converter's own names beside an original.
fn converter_name_kind(name: &str) -> Option<&'static str> {
    if name.starts_with("BACKUP-") || (name.contains(".sentry-six-") && name.ends_with(".backup")) {
        Some("the Encoder's backup name for the original, left by an earlier replace that did not finish")
    } else if name.starts_with("TEMP-H265-") || name.starts_with("TEMP-AV1-") || (name.contains(".sentry-six-") && name.ends_with(".candidate")) {
        Some("the Encoder's name for a converted copy, left by an earlier replace that did not finish")
    } else {
        None
    }
}

/// For a refusal of a file with more than one link: its other names in its
/// own folder (names that contain its own name, as the Encoder's do), or
/// that there is none there. Names only; nothing is changed.
fn other_names(path: &str, st: &fs::Metadata) -> String {
    let p = Path::new(path);
    let (Some(base), Some(dir)) = (p.file_name().map(|n| n.to_string_lossy().into_owned()), p.parent()) else { return String::new() };
    let Ok(entries) = fs::read_dir(dir) else { return String::new() };
    let mut found = Vec::new();
    for e in entries.flatten().take(100_000) {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == base || !name.contains(base.as_str()) {
            continue;
        }
        let Ok(m) = fs::symlink_metadata(e.path()) else { continue };
        if m.dev() == st.dev() && m.ino() == st.ino() {
            found.push(match converter_name_kind(&name) {
                Some(kind) => format!("{name:?} ({kind})"),
                None => format!("{name:?}"),
            });
        }
        if found.len() >= 3 {
            break;
        }
    }
    if found.is_empty() {
        " (no other name for it in its folder: the other link is elsewhere, e.g. a backup or deduplication tool)".into()
    } else {
        format!(" (also named {} in its folder)", found.join(", "))
    }
}

/// The record's fields `st` does not match, as "dev 1 != 2; ino ...; size ..." (observed != recorded).
fn stat_diffs(m: Option<&Meta>, st: &fs::Metadata) -> Vec<String> {
    let Some(m) = m else { return vec!["no record".into()] };
    let mut d = Vec::new();
    if m.state == ArtifactState::Intent {
        d.push("record state intent".into());
    }
    if m.device.as_deref() != Some(&st.dev().to_string()) {
        d.push(format!("dev {} != {}", st.dev(), m.device.as_deref().unwrap_or("none")));
    }
    if m.inode.as_deref() != Some(&st.ino().to_string()) {
        d.push(format!("ino {} != {}", st.ino(), m.inode.as_deref().unwrap_or("none")));
    }
    if m.size != Some(st.size()) {
        d.push(format!("size {} != {}", st.size(), m.size.map(|s| s.to_string()).unwrap_or_else(|| "none".into())));
    }
    d
}

/// The identity fields `st` does not match ("dev ...; ino ..."), observed != recorded.
fn identity_diffs(m: &Meta, st: &fs::Metadata) -> String {
    let mut d = Vec::new();
    if m.device.as_deref() != Some(&st.dev().to_string()) {
        d.push(format!("dev {} != {}", st.dev(), m.device.as_deref().unwrap_or("none")));
    }
    if m.inode.as_deref() != Some(&st.ino().to_string()) {
        d.push(format!("ino {} != {}", st.ino(), m.inode.as_deref().unwrap_or("none")));
    }
    d.join("; ")
}

/// What a non-regular or multi-linked file is, for a refusal: "not a regular file" / "nlink 2 != 1".
fn regular_single_diffs(st: &fs::Metadata) -> Vec<String> {
    let mut d = Vec::new();
    if !is_regular(st) {
        d.push("not a regular file".into());
    }
    if !single_link(st) {
        d.push(format!("nlink {} != 1", st.nlink()));
    }
    d
}

impl From<io::Error> for TxError {
    fn from(e: io::Error) -> TxError {
        TxError { code: owned::code_of(&e).into(), tx: false, message: e.to_string(), cleanup_pending: None, valid_final: None, rolled_back: None, unlink_completed: false, detail: None }
    }
}

impl std::fmt::Display for TxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type R<T> = Result<T, TxError>;

/// The code of a save refused because the original's folder cannot be written.
pub const READ_ONLY: &str = "SOURCE_READ_ONLY";
/// What a write without permission answers.
const REFUSED: [&str; 3] = ["EACCES", "EPERM", "EROFS"];

/// Whether this server may not make files in `dir` (asked, nothing is written).
pub fn refuses_writes(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    if unsafe { libc::access(c.as_ptr(), libc::W_OK | libc::X_OK) } == 0 {
        return false;
    }
    REFUSED.contains(&errno_code(&io::Error::last_os_error()))
}

/// Whether a real save's steps, tried on two small files in `dir`, are refused for lack of
/// permission (a share can refuse what it seems to allow). Any other failure is not that.
pub fn refuses_a_write_test(dir: &Path) -> bool {
    let w = crate::footage::share::check_writable(dir);
    !w.ok && w.error.as_deref().is_some_and(|e| REFUSED.iter().any(|c| e.starts_with(c)))
}

pub fn txe(code: &str) -> TxError {
    TxError::new(code)
}

trait OrTx<T> {
    /// `catch (e) { if (e instanceof FileTransactionError) throw e; throw transactionError(code) }`
    fn or_tx(self, code: &str) -> R<T>;
}
impl<T> OrTx<T> for R<T> {
    fn or_tx(self, code: &str) -> R<T> {
        self.map_err(|e| if e.tx { e } else { txe(code) })
    }
}
impl<T> OrTx<T> for io::Result<T> {
    fn or_tx(self, code: &str) -> R<T> {
        self.map_err(|_| txe(code))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Journal {
    pub committed: Option<Mark>,
    pub pending: Option<Mark>,
}

/// What the job file records of an owned file (artifactMetadata).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub path: String,
    pub nonce: String,
    pub state: ArtifactState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal: Option<Journal>,
}

impl Meta {
    pub fn expected(&self) -> Expected {
        Expected {
            device: self.device.clone().unwrap_or_default(),
            inode: self.inode.clone().unwrap_or_default(),
            size: self.size.unwrap_or(u64::MAX),
            sha256: self.sha256.clone().unwrap_or_default(),
            mtime_ns: None,
        }
    }
}

pub type Paths = IndexMap<String, String>;
pub type Artifacts = IndexMap<String, Meta>;

/// The original's recorded version (validateSourceAuthority).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceAuthority {
    pub size: u64,
    pub sha256: String,
    pub device: String,
    pub inode: String,
}

impl SourceAuthority {
    fn expected(&self) -> Expected {
        Expected { device: self.device.clone(), inode: self.inode.clone(), size: self.size, sha256: self.sha256.clone(), mtime_ns: None }
    }
}

fn hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn validate_source_authority(e: Option<&SourceAuthority>) -> R<SourceAuthority> {
    match e {
        Some(e) if hex64(&e.sha256) && e.size <= super::mp4w::MAX_SAFE && digits(&e.device) && digits(&e.inode) => Ok(e.clone()),
        _ => Err(txe("SOURCE_AUTHORITY_REQUIRED")),
    }
}

pub type PersistFn<'a> = &'a (dyn Fn(&Value) -> Result<(), String> + Sync);

/// Everything an operation may carry (the Node `operation` object).
#[derive(Default)]
pub struct Op<'a> {
    pub job_id: String,
    pub item_id: String,
    pub source: Option<String>,
    pub source_root: Option<String>,
    pub destination: Option<String>,
    pub destination_root: Option<String>,
    pub expected_source: Option<SourceAuthority>,
    pub publication_artifact: Option<Artifact>,
    pub owned_paths: Paths,
    pub owned_artifacts: Artifacts,
    pub resume: Option<(Paths, Artifacts)>,
    pub codec: Option<String>,
    pub action: Option<String>,
    pub extension: Option<String>,
    pub record_expected_source: bool,
    pub verify_readable: Option<&'a (dyn Fn(&Path) -> bool + Sync)>,
    pub cancel: Option<&'a AtomicBool>,
    pub persist: Option<PersistFn<'a>>,
    pub persist_phase: Option<PersistFn<'a>>,
    pub prepared: Option<&'a Prepared>,
}

pub struct BeforeReplace<'a> {
    pub source: &'a str,
    pub source_root: &'a str,
    pub sha256: &'a str,
    pub size: u64,
    pub job_id: &'a str,
    pub item_id: &'a str,
}

pub type BeforeReplaceFn = Box<dyn Fn(&BeforeReplace) -> Result<(), String> + Send + Sync>;
pub type FreeSpaceFn = Box<dyn Fn(&Path) -> io::Result<u64> + Send + Sync>;

pub struct Options {
    pub temp_root: PathBuf,
    pub chunk_size: usize,
    pub max_active_leases: usize,
    pub before_replace_original: Option<BeforeReplaceFn>,
    /// replacementFreeSpace (tests); statvfs otherwise
    pub replacement_free_space: Option<FreeSpaceFn>,
}

pub struct Tx {
    read_mounts: fn() -> Option<super::mount_place::Table>,
    checked_mounts: super::replacement_storage::CheckedMounts,
    pub(super) journal_root: Option<PathBuf>,
    temp_root: PathBuf,
    chunk_size: usize,
    max_leases: usize,
    registry: std::sync::Arc<Registry>,
    before_replace_original: Option<BeforeReplaceFn>,
    replacement_free_space: Option<FreeSpaceFn>,
    owned_identities: Mutex<IndexMap<PathBuf, String>>,
    staged: Mutex<Vec<PathBuf>>,
    encoded: Mutex<Vec<PathBuf>>,
    /// The originals and backup names a replace, its rollback or its recovery has in hand
    /// right now (by thread: a nested call takes them again), so a tidy of leftover
    /// BACKUP- names (converter/leftovers.rs) never touches one while it runs, even one
    /// whose job was discarded meanwhile.
    in_hand: Mutex<std::collections::HashMap<PathBuf, (std::thread::ThreadId, usize)>>,
    in_hand_cv: std::sync::Condvar,
}

/// Between a filesystem mutation and its journal record, keep proof in
/// the publication's private directory. A backup name alone cannot prove
/// the converter created a link, or that it removed its last one.
struct BackupReceipt {
    folder: File,
    binding: [u8; 32],
}

struct RemovalGuard<'a> {
    path: &'a str,
    expected: &'a Expected,
    quick: bool,
    receipt: Option<&'a BackupReceipt>,
}

impl<'a> RemovalGuard<'a> {
    fn kept(path: &'a str, expected: &'a Expected, quick: bool) -> Self {
        Self { path, expected, quick, receipt: None }
    }
}

impl BackupReceipt {
    fn record_link(a: &Artifact, backup: &str, nonce: &str, e: &Expected) {
        if let Some(receipt) = Self::linked(a, backup, nonce, e) { receipt.record(); }
    }

    fn record_displaced(a: &Artifact, backup: &str, nonce: &str, original: &Expected, withdrawn: Option<&File>) {
        use owned::fuse_links::{displaced_raw_name, HiddenHistory, Observation};
        if let Some((name, mtime)) = displaced_raw_name(Path::new(backup), original, withdrawn) {
            if let Some(receipt) = Self::open(a, backup, nonce, original, None) { receipt.remember(&name, Observation::Displaced(mtime.as_deref())); }
        }
    }

    fn linked(a: &Artifact, backup: &str, nonce: &str, e: &Expected) -> Option<Self> {
        owned::force_sync_attributes(Path::new(backup));
        let st = fs::symlink_metadata(backup).ok()?;
        if !is_regular(&st) || st.nlink() != 2 { return None; }
        // Removing and re-creating this hard link changes ctime: an old
        // receipt cannot authorize a new pair at the same two names.
        Self::open(a, backup, nonce, e, Some(ctime_ns(&st)))
    }

    fn unlinked(a: &Artifact, b: &Meta) -> Option<Self> {
        if b.state == ArtifactState::Intent { return None; }
        Self::open(a, &b.path, &b.nonce, &b.expected(), None)
    }

    fn open(a: &Artifact, backup: &str, nonce: &str, e: &Expected, linked_ctime: Option<i128>) -> Option<Self> {
        if nonce.is_empty() || !owned::valid_expected(e) { return None; }
        let path = dirname(&a.path);
        let folder = fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(&path).ok()?;
        let real = fs::read_link(format!("/proc/self/fd/{}", folder.as_raw_fd())).ok()?;
        if !same_pathbuf(&real, &path) { return None; }
        let identity = serde_json::to_vec(&(&a.token, &a.sha256, backup, nonce, &e.device, &e.inode, e.size, &e.sha256, linked_ctime)).ok()?;
        Some(Self { folder, binding: Sha256::digest(identity).into() })
    }

    fn record(&self) {
        self.record_at(c"user.sentry-six.backup-receipt");
    }

    fn record_at(&self, key: &std::ffi::CStr) {
        // SAFETY: the directory descriptor and the fixed-size value are live.
        if unsafe { libc::fsetxattr(self.folder.as_raw_fd(), key.as_ptr(),
            self.binding.as_ptr().cast(), self.binding.len(), 0) } == 0 {
            let _ = self.folder.sync_all();
        }
    }

    fn matches(&self) -> bool {
        self.matches_at(c"user.sentry-six.backup-receipt")
    }

    fn matches_at(&self, key: &std::ffi::CStr) -> bool {
        let mut found = [0u8; 32];
        // SAFETY: found has room for exactly the requested number of bytes.
        let n = unsafe { libc::fgetxattr(self.folder.as_raw_fd(), key.as_ptr(),
            found.as_mut_ptr().cast(), found.len()) };
        n == found.len() as isize && found == self.binding
    }
}

impl owned::fuse_links::HiddenHistory for BackupReceipt {
    fn observed(&self, name: &std::ffi::OsStr, when: owned::fuse_links::Observation) -> bool {
        when.key(name).is_ok_and(|key| self.matches_at(&key))
    }

    fn remember(&self, name: &std::ffi::OsStr, when: owned::fuse_links::Observation) {
        if let Ok(key) = when.key(name) { self.record_at(&key); }
    }
}

/// Paths held by `Tx::hold` / `Tx::try_hold`; let go when dropped.
pub struct Held<'a> {
    tx: &'a Tx,
    keys: Vec<PathBuf>,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut m = self.tx.in_hand.lock().unwrap_or_else(|p| p.into_inner());
        for k in &self.keys {
            if let Some(e) = m.get_mut(k) {
                e.1 -= 1;
                if e.1 == 0 {
                    m.remove(k);
                }
            }
        }
        drop(m);
        self.tx.in_hand_cv.notify_all();
    }
}

/// A folder by what it is, not how it is spelled: "@<st_dev>:<st_ino>" of the folder (links
/// followed), with `name` below it when given. Two mount points of one folder (a bind
/// mount, the share mounted twice) give the same key, which their path text never does
/// (canonicalize keeps a bind mount's spelling). Never a path (it does not start with "/").
pub fn folder_identity(dir: &Path, name: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let m = fs::metadata(dir).ok().filter(|m| m.is_dir())?;
    let mut k = PathBuf::from(format!("@{}:{}", m.dev(), m.ino()));
    if let Some(n) = name {
        k.push(n);
    }
    Some(k)
}

/// The names a path is held under: as given (made lexical), through its folder's real path,
/// and by its folder's identity (folder_identity).
pub fn hold_keys(paths: &[&str]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        let l = lex(p);
        if let (Some(parent), Some(name)) = (l.parent(), l.file_name()) {
            if let Ok(real) = fs::canonicalize(parent) {
                let r = real.join(name);
                if !out.contains(&r) {
                    out.push(r);
                }
            }
            if let Some(k) = folder_identity(parent, Some(name)) {
                if !out.contains(&k) {
                    out.push(k);
                }
            }
        }
        if !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

// ---- paths

pub fn lex(p: &str) -> PathBuf {
    owned::resolve(Path::new(p))
}
pub fn same_path(a: &str, b: &str) -> bool {
    lex(a) == lex(b)
}
pub fn same_pathbuf(a: &Path, b: &Path) -> bool {
    owned::resolve(a) == owned::resolve(b)
}
pub fn contained(root: &Path, cand: &Path) -> bool {
    owned::resolve(cand).starts_with(owned::resolve(root))
}
pub fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// validateAbsolutePath
pub fn valid_abs(v: Option<&str>) -> R<String> {
    match v {
        Some(v) if !v.is_empty() && v.len() <= 32_768 && !v.contains('\0') && v.starts_with('/') => Ok(s(&lex(v))),
        _ => Err(txe("INVALID_TRANSACTION_INPUT")),
    }
}

const WINDOWS_RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];

/// validateId: [a-z0-9][a-z0-9_-]{0,127}, not a Windows device name.
pub fn validate_id(v: &str) -> R<String> {
    let b = v.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= 128
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-');
    let reserved = WINDOWS_RESERVED.contains(&v) || ((v.starts_with("com") || v.starts_with("lpt")) && v.len() == 4 && (b'1'..=b'9').contains(&b[3]));
    if !ok || reserved {
        return Err(txe("INVALID_TRANSACTION_INPUT"));
    }
    Ok(v.to_string())
}

// ---- stats

pub(crate) fn lstat_or_none(p: &str) -> R<Option<fs::Metadata>> {
    match fresh_lstat(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if errno_code(&e) == "ENOENT" => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Ask the kernel to drop this file's clean cached pages (best effort; written pages not yet
/// on the file system stay, so nothing is lost).
fn drop_cached_pages(f: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: an open file descriptor; the call only advises the page cache
    unsafe {
        libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
    }
}

fn exact_lstat(p: &str) -> R<fs::Metadata> {
    Ok(fresh_lstat(p)?)
}

/// lstat, with a link count the server confirms. A cifs mount keeps a file's
/// attributes cached for up to a second, and its link count goes stale across
/// the replace: link(original, BACKUP) counts 2 links, and the rename over the
/// original does not count one off again (ext4 does), so a moment later BACKUP
/// still reads 2 links though it is the only name left. Every check that wants
/// one link then refused (unsafe-owned-path, all clips, the originals put back).
/// When lstat says more than one link, the attributes are read again from the
/// file system itself (statx AT_STATX_FORCE_SYNC refreshes the cached inode on
/// cifs and NFS; a no-op on a local disk) and lstat is asked again. The checks
/// are unchanged: a file the server says has two links is still refused.
fn fresh_lstat(p: &str) -> std::io::Result<fs::Metadata> {
    let st = fs::symlink_metadata(p)?;
    if st.nlink() <= 1 {
        return Ok(st);
    }
    owned::force_sync_attributes(Path::new(p));
    fs::symlink_metadata(p)
}

fn is_regular(m: &fs::Metadata) -> bool {
    m.file_type().is_file()
}
fn single_link(m: &fs::Metadata) -> bool {
    m.nlink() == 1
}
fn ident(m: &fs::Metadata) -> String {
    format!("{}:{}", m.dev(), m.ino())
}
fn same_identity(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}
fn mtime_ns(m: &fs::Metadata) -> i128 {
    m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128
}
fn ctime_ns(m: &fs::Metadata) -> i128 {
    m.ctime() as i128 * 1_000_000_000 + m.ctime_nsec() as i128
}
/// mtimeStamp: the modification time in ns, None when not positive.
fn mtime_stamp(m: Option<&fs::Metadata>) -> Option<String> {
    m.map(mtime_ns).filter(|&t| t > 0).map(|t| t.to_string())
}

fn canonical_existing(p: &str) -> R<String> {
    Ok(s(&fs::canonicalize(p)?))
}

fn canonical_for_new(p: &str) -> R<String> {
    let mut cursor = lex(p);
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match fs::symlink_metadata(&cursor) {
            Ok(_) => break,
            Err(e) if errno_code(&e) == "ENOENT" => {
                let Some(parent) = cursor.parent().map(Path::to_path_buf) else { return Err(unsafe_path("canonical-for-new", p, "no existing ancestor folder")) };
                if parent == cursor {
                    return Err(unsafe_path("canonical-for-new", p, "no existing ancestor folder"));
                }
                suffix.insert(0, cursor.file_name().unwrap_or_default().to_os_string());
                cursor = parent;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let mut real = fs::canonicalize(&cursor)?;
    for c in suffix {
        real.push(c);
    }
    Ok(s(&real))
}

// Publishing a new, separate copy never withdraws the original.
fn sync_publication(dir: &Path, separate_copy: bool) -> R<()> {
    match super::replacement_storage::sync_parent(dir) {
        Err(error) if separate_copy && matches!(error.raw_os_error(), Some(libc::EINVAL | libc::EOPNOTSUPP | libc::ENOSYS | libc::EISDIR)) => Ok(()),
        result => result.map_err(TxError::from),
    }
}

fn sync_directory(dir: &Path) -> R<()> {
    super::replacement_storage::sync_parent(dir).map_err(TxError::from)
}

fn dirname(p: &str) -> PathBuf {
    Path::new(p).parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"))
}

fn abort_if(cancel: Option<&AtomicBool>) -> R<()> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return Err(txe("CANCELLED"));
    }
    Ok(())
}

fn hex(b: &[u8]) -> String {
    super::tesla_sei::hex(b)
}

pub fn empty_sha() -> String {
    hex(&Sha256::digest([]))
}

/// artifactMetadata(target, nonce, state, stat, sha256, size, journal)
pub fn artifact_metadata(target: &str, nonce: &str, state: ArtifactState, stat: Option<&fs::Metadata>, sha256: Option<&str>, size: u64, journal: Option<Journal>) -> Meta {
    let recorded = state != ArtifactState::Intent;
    let mut m = Meta { path: target.into(), nonce: nonce.into(), state, size: None, sha256: None, device: None, inode: None, journal: None };
    if recorded {
        let st = stat.expect("stat for a recorded file");
        m.size = Some(size);
        m.sha256 = sha256.map(String::from);
        m.device = Some(st.dev().to_string());
        m.inode = Some(st.ino().to_string());
        m.journal = journal;
    }
    m
}

fn matches_stat(m: Option<&Meta>, st: &fs::Metadata) -> bool {
    m.is_some_and(|m| m.state != ArtifactState::Intent && m.device.as_deref() == Some(&st.dev().to_string()) && m.inode.as_deref() == Some(&st.ino().to_string()) && m.size == Some(st.size()))
}

fn matches_identity(m: Option<&Meta>, st: &fs::Metadata) -> bool {
    m.is_some_and(|m| m.device.as_deref() == Some(&st.dev().to_string()) && m.inode.as_deref() == Some(&st.ino().to_string()))
}

/// quickExpected: identity and time only, while the proven time is unchanged.
fn quick_expected(m: &Meta, mtime: Option<&str>, st: Option<&fs::Metadata>) -> Option<Expected> {
    let t = mtime?;
    if !st.is_some_and(|st| matches_stat(Some(m), st)) || mtime_stamp(st).as_deref() != Some(t) {
        return None;
    }
    let mut e = m.expected();
    e.mtime_ns = Some(t.to_string());
    Some(e)
}

fn new_nonce() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// The snapshot the job store receives (transactionSnapshot).
pub struct Snap<'a> {
    pub step: Option<&'a str>,
    pub phase: Option<ReplacementPhase>,
    pub owned_paths: &'a Paths,
    pub owned_artifacts: &'a Artifacts,
    pub publication_artifact: Option<&'a Artifact>,
    pub cleanup_pending: &'a [String],
    pub clear_owned_keys: &'a [&'a str],
    pub item_fields: Option<Value>,
}

impl<'a> Snap<'a> {
    pub fn new(owned_paths: &'a Paths, owned_artifacts: &'a Artifacts) -> Snap<'a> {
        Snap { step: None, phase: None, owned_paths, owned_artifacts, publication_artifact: None, cleanup_pending: &[], clear_owned_keys: &[], item_fields: None }
    }
    pub fn step(mut self, s: &'a str) -> Self {
        self.step = Some(s);
        self
    }
    pub fn phase(mut self, p: ReplacementPhase) -> Self {
        self.phase = Some(p);
        self
    }
    pub fn artifact(mut self, a: Option<&'a Artifact>) -> Self {
        self.publication_artifact = a;
        self
    }
    pub fn pending(mut self, p: &'a [String]) -> Self {
        self.cleanup_pending = p;
        self
    }
    pub fn method(mut self, method: &str, dispute: Option<&str>) -> Self {
        let mut fields = json!({"replacementMethod": method});
        if let Some(detail) = dispute { fields["replacementDispute"] = json!(detail); }
        self.item_fields = Some(fields);
        self
    }
    pub fn clears(mut self, c: &'a [&'a str]) -> Self {
        self.clear_owned_keys = c;
        self
    }
}

fn transaction_owned_keys(step: Option<&str>, phase: Option<&ReplacementPhase>) -> &'static [&'static str] {
    if phase.is_some() {
        return &["replacementCandidate", "replacementBackup", "publicationSnapshot"];
    }
    let Some(st) = step else { return &[] };
    if st.starts_with("staged-source-") {
        &["stagedSource"]
    } else if st.starts_with("encoded-candidate-") {
        &["encodedCandidate"]
    } else if st.starts_with("asset-") {
        &["destinationPartial"]
    } else if st.starts_with("separate-") || st.starts_with("copy-") || st.starts_with("recovery-copy-") {
        &["destinationPartial", "publicationSnapshot"]
    } else if st.starts_with("replacement-") || st.starts_with("rollback-") || st.starts_with("recovery-") {
        &["replacementCandidate", "replacementBackup", "publicationSnapshot"]
    } else {
        &[]
    }
}

/// transactionSnapshot(...) as the JSON the job store gets.
pub fn snapshot_json(sn: &Snap) -> Value {
    let mut m = Map::new();
    m.insert("ownedPaths".into(), serde_json::to_value(sn.owned_paths).unwrap());
    m.insert("ownedArtifacts".into(), serde_json::to_value(sn.owned_artifacts).unwrap());
    if let Some(st) = sn.step {
        m.insert("step".into(), json!(st));
    }
    if let Some(f) = &sn.item_fields {
        m.insert("itemFields".into(), f.clone());
    }
    if let Some(p) = &sn.phase {
        m.insert("phase".into(), p.clone().into());
    }
    if let Some(a) = sn.publication_artifact {
        if sn.owned_paths.contains_key("publicationSnapshot") {
            m.insert("publicationArtifact".into(), serde_json::to_value(a).unwrap());
        }
    }
    if !sn.cleanup_pending.is_empty() {
        m.insert("cleanupPending".into(), json!(sn.cleanup_pending));
    }
    let mut clears: Vec<String> = sn.clear_owned_keys.iter().map(|s| s.to_string()).collect();
    for k in transaction_owned_keys(sn.step, sn.phase.as_ref()) {
        if !sn.owned_paths.contains_key(*k) && !clears.iter().any(|c| c == k) {
            clears.push(k.to_string());
        }
    }
    if !clears.is_empty() {
        if clears.iter().any(|c| c == "publicationSnapshot") {
            m.insert("clearOwnedKeys".into(), json!(clears));
            m.insert("clearPublicationArtifact".into(), json!(true));
        } else {
            m.insert("clearOwnedKeys".into(), json!(clears));
        }
    }
    Value::Object(m)
}

fn persist(op: &Op, sn: Snap) -> R<()> {
    let Some(cb) = op.persist else { return Err(txe("TRANSACTION_STATE_PERSIST_FAILED")) };
    let v = snapshot_json(&sn);
    cb(&v).map_err(|_| txe("TRANSACTION_STATE_PERSIST_FAILED"))?;
    if sn.phase.is_some() {
        if let Some(p) = op.persist_phase {
            if !std::ptr::eq(p as *const _ as *const u8, cb as *const _ as *const u8) {
                p(&v).map_err(|_| txe("TRANSACTION_STATE_PERSIST_FAILED"))?;
            }
        }
    }
    Ok(())
}

/// One read of inspectExactFile: unchanged throughout, or changed only in
/// its metadata time (ctime), with the reason.
enum Inspected {
    Stable(Observed),
    CtimeOnly(Observed, String),
}

#[cfg(test)]
thread_local! {
    /// Runs on this thread after each inspect read's hash, before its after-stats.
    pub static INSPECT_HOOK: std::cell::RefCell<Option<Box<dyn FnMut(&Path)>>> = const { std::cell::RefCell::new(None) };
    /// What this thread read back from its file system, not from cached pages.
    pub static READ_BACK: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// One read-back: size, digest and the stats around it.
pub(crate) struct Observed {
    pub size: u64,
    pub sha256: String,
    pub stat: fs::Metadata,
    pub stat_before: fs::Metadata,
}

/// What copyExclusive reports to its journal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    Created,
    ChunkPending,
    ChunkCommitted,
    ResumeReconciled,
}

#[derive(Default, Clone, Copy)]
pub struct Hooks {
    pub created: bool,
    pub pending: bool,
    pub committed: bool,
    pub reconciled: bool,
}

pub struct Copied {
    pub size: u64,
    pub sha256: String,
    pub stat: fs::Metadata,
    pub expected_source: SourceAuthority,
}

pub struct CopyArgs<'a> {
    pub access_from: Option<&'a File>,
    pub expected: Option<(u64, String, Option<(String, String)>)>,
    pub cancel: Option<&'a AtomicBool>,
    pub collision: &'a str,
    pub failure: &'a str,
    pub resume: Option<(&'a Meta, &'a Journal)>,
    pub hooks: Hooks,
}

fn read_full_at(f: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        let r = f.read_at(&mut buf[n..], at + n as u64)?;
        if r == 0 {
            break;
        }
        n += r;
    }
    Ok(n)
}

impl Tx {
    pub fn new(o: Options, registry: std::sync::Arc<Registry>) -> R<Tx> {
        let root = valid_abs(Some(&s(&o.temp_root)))?;
        if o.max_active_leases < 1 {
            return Err(txe("INVALID_TRANSACTION_INPUT"));
        }
        Ok(Tx {
            journal_root: None,
            temp_root: PathBuf::from(root),
            chunk_size: if o.chunk_size > 0 { o.chunk_size } else { 1024 * 1024 },
            max_leases: o.max_active_leases,
            registry,
            read_mounts: super::mount_place::Table::read,
            checked_mounts: Default::default(),
            before_replace_original: o.before_replace_original,
            replacement_free_space: o.replacement_free_space,
            owned_identities: Mutex::new(IndexMap::new()),
            staged: Mutex::new(vec![]),
            encoded: Mutex::new(vec![]),
            in_hand: Mutex::new(Default::default()),
            in_hand_cv: std::sync::Condvar::new(),
        })
    }

    fn take_held(&self, m: &mut std::collections::HashMap<PathBuf, (std::thread::ThreadId, usize)>, keys: &[PathBuf]) -> bool {
        let me = std::thread::current().id();
        if keys.iter().any(|k| m.get(k).is_some_and(|(t, _)| *t != me)) {
            return false;
        }
        for k in keys {
            m.entry(k.clone()).or_insert((me, 0)).1 += 1;
        }
        true
    }

    /// Hold an original and its backup name while a replace, rollback or recovery runs
    /// (waits while another thread holds one of them).
    pub fn hold(&self, paths: &[&str]) -> Held<'_> {
        let keys = hold_keys(paths);
        let mut m = self.in_hand.lock().unwrap_or_else(|p| p.into_inner());
        while !self.take_held(&mut m, &keys) {
            m = self.in_hand_cv.wait(m).unwrap_or_else(|p| p.into_inner());
        }
        Held { tx: self, keys }
    }

    /// Hold them only if no other thread does (None: in use right now).
    pub fn try_hold(&self, paths: &[&str]) -> Option<Held<'_>> {
        let keys = hold_keys(paths);
        let mut m = self.in_hand.lock().unwrap_or_else(|p| p.into_inner());
        self.take_held(&mut m, &keys).then(|| Held { tx: self, keys })
    }

    pub(super) fn discard_unpublished(&self, artifact: &Artifact) {
        super::snapshot::discard_artifact(&self.registry, artifact);
    }

    /// the converter's private temp folder
    pub fn temp_root(&self) -> &Path {
        &self.temp_root
    }

    /// capabilities (the server's: every guarantee available)
    pub fn capabilities(&self) -> Value {
        json!({
            "separatePublication": "native-atomic",
            "ownershipCleanup": "atomic-expected-ownership",
            "replacement": "available",
            "privateTempCleanup": "identity",
            "splitSave": true
        })
    }

    fn leased(list: &Mutex<Vec<PathBuf>>, p: &str) -> bool {
        list.lock().unwrap().iter().any(|e| same_pathbuf(e, Path::new(p)))
    }
    fn release_lease(list: &Mutex<Vec<PathBuf>>, p: &str) {
        let mut l = list.lock().unwrap();
        if let Some(i) = l.iter().position(|e| same_pathbuf(e, Path::new(p))) {
            l.remove(i);
        }
    }
    fn release_owned_lease(&self, p: &str) {
        Self::release_lease(&self.staged, p);
        Self::release_lease(&self.encoded, p);
    }
    /// releaseLeases(paths): in-process leases only.
    pub fn release_leases(&self, paths: &[String]) {
        for p in paths {
            self.release_owned_lease(p);
        }
    }
    fn forget_owned(&self, p: &str) {
        self.owned_identities.lock().unwrap().shift_remove(&lex(p));
        self.release_owned_lease(p);
    }

    fn assert_regular_unaliased(&self, target: &str, code: &str) -> R<fs::Metadata> {
        const CHECK: &str = "regular-unaliased";
        let st = exact_lstat(target).map_err(|e| refuse(code, CHECK, target, format!("lstat {}", e.code)))?;
        if !is_regular(&st) || !single_link(&st) {
            return Err(refuse(code, CHECK, target, regular_single_diffs(&st).join("; ")));
        }
        let real = canonical_existing(target).map_err(|e| refuse(code, CHECK, target, format!("realpath {}", e.code)))?;
        if !same_path(&real, target) {
            return Err(refuse(code, CHECK, target, "realpath differs from path (linked folder)"));
        }
        if let Some(rec) = self.owned_identities.lock().unwrap().get(&lex(target)) {
            if *rec != ident(&st) {
                return Err(refuse(code, CHECK, target, format!("dev:ino {} != {}", ident(&st), rec)));
            }
        }
        Ok(st)
    }

    fn remember_owned(&self, target: &str) -> R<fs::Metadata> {
        let st = self.assert_regular_unaliased(target, "UNSAFE_OWNED_PATH")?;
        self.owned_identities.lock().unwrap().insert(lex(target), ident(&st));
        Ok(st)
    }

    fn hash_open(&self, f: &mut File, cancel: Option<&AtomicBool>) -> R<(u64, String)> {
        use std::io::{Seek, SeekFrom};
        f.seek(SeekFrom::Start(0))?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; self.chunk_size];
        let mut size = 0u64;
        loop {
            abort_if(cancel)?;
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            size += n as u64;
        }
        Ok((size, hex(&h.finalize())))
    }

    /// readExactFile: a plain file at its real path whose bytes are `size` and `sha256`.
    /// `on_disk`: a file that was read back from its local disk already, not read from there again.
    fn read_exact_file(&self, target: &str, size: Option<u64>, sha256: Option<&str>, code: &str, cancel: Option<&AtomicBool>, on_disk: Option<&Expected>) -> R<Observed> {
        const CHECK: &str = "read-exact";
        (|| -> R<Observed> {
            let link = exact_lstat(target)?;
            if !is_regular(&link) {
                return Err(refuse(code, CHECK, target, "lstat: not a regular file"));
            }
            if !same_path(&canonical_existing(target)?, target) {
                return Err(refuse(code, CHECK, target, "realpath differs from path (linked folder)"));
            }
            let mut f = File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(target)?;
            super::fs_hook::event("read-open", Path::new(target));
            let before = f.metadata()?;
            if !before.is_file() {
                return Err(refuse(code, CHECK, target, "fstat: not a regular file"));
            }
            // (the proof reads what the file system holds, not this machine's cached pages of
            // what was written: a cifs or NFS client would otherwise answer from its own cache)
            if !on_disk.is_some_and(|e| before.dev().to_string() == e.device && before.ino().to_string() == e.inode && Some(owned::mtime_ns(&before)) == e.mtime_ns) {
                #[cfg(test)]
                READ_BACK.with(|r| r.borrow_mut().push(target.into()));
                drop_cached_pages(&f);
            }
            let (n, sha) = self.hash_open(&mut f, cancel)?;
            let after = f.metadata()?;
            let named = exact_lstat(target)?;
            if !same_identity(&link, &before) || !same_identity(&after, &named)
                || ctime_ns(&before) != ctime_ns(&named) || mtime_ns(&before) != mtime_ns(&named)
                || !same_path(&canonical_existing(target)?, target) {
                return Err(refuse(code, CHECK, target, "file or path changed while read"));
            }
            if !same_identity(&before, &after) || Some(n) != size || Some(before.size()) != size || Some(after.size()) != size || Some(sha.as_str()) != sha256 {
                let want = size.map(|s| s.to_string()).unwrap_or_else(|| "none".into());
                let mut d = Vec::new();
                if !same_identity(&before, &after) {
                    d.push(format!("dev:ino changed while read {} -> {}", ident(&before), ident(&after)));
                }
                if Some(n) != size {
                    d.push(format!("bytes read {n} != size {want}"));
                }
                if Some(before.size()) != size || Some(after.size()) != size {
                    d.push(format!("fstat size {}/{} != {want}", before.size(), after.size()));
                }
                if Some(sha.as_str()) != sha256 {
                    d.push("sha256 differs from record".into());
                }
                return Err(refuse(code, CHECK, target, d.join("; ")));
            }
            Ok(Observed { size: n, sha256: sha, stat: after, stat_before: before })
        })()
        .map_err(|e| if e.tx { e } else { refuse(code, CHECK, target, format!("io {}", e.code)) })
    }

    fn read_exact_meta(&self, target: &str, m: &Meta, code: &str) -> R<Observed> {
        self.read_exact_file(target, m.size, m.sha256.as_deref(), code, None, None)
    }
    fn read_exact_artifact(&self, target: &str, a: &Artifact, code: &str, cancel: Option<&AtomicBool>) -> R<Observed> {
        self.read_exact_file(target, Some(a.size), Some(&a.sha256), code, cancel, None)
    }

    /// A share can move a file to another disk between journal steps. Only
    /// its exact, singly linked name and a stable full read of the intended
    /// bytes authorize using the new identity. Never carry an old time proof.
    fn prove_single_copy(&self, target: &str, size: u64, sha: &str, code: &str, cancel: Option<&AtomicBool>) -> R<Observed> {
        let p = self.read_exact_file(target, Some(size), Some(sha), code, cancel, None)?;
        if !single_link(&p.stat) {
            return Err(refuse(code, "read-exact", target, format!("nlink {} != 1", p.stat.nlink())));
        }
        Ok(p)
    }

    fn expected_at(&self, target: &str, expected: &Expected, code: &str) -> R<Expected> {
        let Some(st) = lstat_or_none(target)? else { return Ok(expected.clone()) };
        if st.dev().to_string() == expected.device && st.ino().to_string() == expected.inode {
            return Ok(expected.clone());
        }
        if !owned::valid_expected(expected) {
            return Err(refuse(code, "read-exact", target, "invalid ownership record"));
        }
        let p = self.prove_single_copy(target, expected.size, &expected.sha256, code, None)?;
        Ok(Expected { device: p.stat.dev().to_string(), inode: p.stat.ino().to_string(), mtime_ns: None, ..expected.clone() })
    }

    /// inspectExactFile: hash a plain file at its real path, unchanged while read.
    fn inspect_exact_file(&self, target: &str, cancel: Option<&AtomicBool>, code: &str) -> R<Observed> {
        match self.inspect_once(target, cancel, code, "inspect-exact")? {
            Inspected::Stable(o) => Ok(o),
            Inspected::CtimeOnly(_, why) => Err(refuse(code, "inspect-exact", target, why)),
        }
    }

    /// One full read of inspectExactFile. A read during which only the
    /// file's metadata time (ctime) changed is told apart (CtimeOnly): its
    /// identity, size and mtime stayed the same, but its bytes are not proven.
    fn inspect_once(&self, target: &str, cancel: Option<&AtomicBool>, code: &str, check: &str) -> R<Inspected> {
        (|| -> R<Inspected> {
            let link = exact_lstat(target)?;
            if !is_regular(&link) {
                return Err(refuse(code, check, target, "lstat: not a regular file"));
            }
            if !same_path(&canonical_existing(target)?, target) {
                return Err(refuse(code, check, target, "realpath differs from path (linked folder)"));
            }
            let mut f = File::open(target)?;
            let before = f.metadata()?;
            let (n, sha) = self.hash_open(&mut f, cancel)?;
            #[cfg(test)]
            INSPECT_HOOK.with(|h| h.borrow_mut().as_mut().map(|h| h(Path::new(target))));
            let after = f.metadata()?;
            let named = exact_lstat(target)?;
            let mut d = Vec::new();
            if !same_identity(&link, &before) || !same_identity(&before, &after) || !same_identity(&after, &named) {
                d.push(format!("dev:ino changed while hashed: lstat {} / open {} / after {} / lstat after {}", ident(&link), ident(&before), ident(&after), ident(&named)));
            }
            if mtime_ns(&before) != mtime_ns(&after) {
                d.push(format!("mtime_ns changed while hashed {} -> {}", mtime_ns(&before), mtime_ns(&after)));
            }
            if before.size() != after.size() {
                d.push(format!("size changed while hashed {} -> {}", before.size(), after.size()));
            } else if n != after.size() {
                d.push(format!("bytes read {n} != size {}", after.size()));
            }
            let observed = Observed { size: n, sha256: sha, stat: after, stat_before: before };
            if !d.is_empty() {
                if ctime_ns(&observed.stat_before) != ctime_ns(&observed.stat) {
                    d.push(format!("ctime_ns changed while hashed {} -> {}", ctime_ns(&observed.stat_before), ctime_ns(&observed.stat)));
                }
                return Err(refuse(code, check, target, d.join("; ")));
            }
            if ctime_ns(&observed.stat_before) != ctime_ns(&observed.stat) {
                let why = format!("ctime_ns changed while hashed {} -> {} (dev, ino, size and mtime unchanged)", ctime_ns(&observed.stat_before), ctime_ns(&observed.stat));
                return Ok(Inspected::CtimeOnly(observed, why));
            }
            Ok(Inspected::Stable(observed))
        })()
        .map_err(|e| {
            // (a share that drops while the original is first read: the job waits for it, the clip
            // did not change)
            if e.tx || (check == CAPTURE_CHECK && crate::converter::service::tools::is_retryable(&e.code)) {
                e
            } else {
                refuse(code, check, target, format!("io {}", e.code))
            }
        })
    }

    /// copyExclusive(source, target, { expected, signal, collisionCode, failureCode, hooks..., resume })
    fn copy_exclusive(&self, source: &str, target: &str, a: CopyArgs, cb: &mut dyn FnMut(Event, u64, &str, &fs::Metadata) -> R<()>) -> R<Copied> {
        let r = (|| -> R<Copied> {
            let source_link = exact_lstat(source)?;
            if !is_regular(&source_link) {
                return Err(txe(a.failure));
            }
            if !same_path(&canonical_existing(source)?, source) {
                return Err(txe(a.failure));
            }
            let mut sf = File::open(source)?;
            let source_before = sf.metadata()?;
            let tf = if a.resume.is_some() {
                fs::OpenOptions::new().read(true).write(true).open(target)?
            } else {
                let f = fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(target).map_err(|e| {
                    if super::folder_access::denied(&e) {
                        let dir=Path::new(target).parent().unwrap_or(Path::new(target));
                        let _=super::folder_access::try_write_canonical(dir);
                        let mut failure=txe("FOLDER_NOT_WRITABLE");
                        failure.detail=Some(format!("{}: {e}",super::folder_access::folder_detail(dir)));
                        failure
                    } else {e.into()}
                })?;
                super::fs_hook::event("open-new", Path::new(target));
                f
            };
            let target_before = tf.metadata()?;
            let mut h = Sha256::new();
            let mut buf = vec![0u8; self.chunk_size];
            let mut size = 0u64;
            if let Some((meta, journal)) = a.resume {
                if !matches_identity(Some(meta), &target_before) || !target_before.is_file() {
                    return Err(txe("MANUAL_INTERVENTION"));
                }
                let actual = target_before.size();
                let mut th = Sha256::new();
                let mut off = 0u64;
                while off < actual {
                    abort_if(a.cancel)?;
                    let req = (buf.len() as u64).min(actual - off) as usize;
                    let n = read_full_at(&tf, &mut buf[..req], off)?;
                    if n != req {
                        return Err(txe("MANUAL_INTERVENTION"));
                    }
                    th.update(&buf[..n]);
                    off += n as u64;
                }
                let after_read = tf.metadata()?;
                if !same_identity(&target_before, &after_read) || after_read.size() != actual {
                    return Err(txe("MANUAL_INTERVENTION"));
                }
                let actual_sha = hex(&th.finalize());
                let mut boundary = None;
                let mut matched_pending = false;
                if let Some(c) = journal.committed.as_ref().filter(|c| c.size == actual && c.sha256 == actual_sha) {
                    boundary = Some(c.clone());
                } else if let Some(p) = journal.pending.as_ref().filter(|p| p.size == actual && p.sha256 == actual_sha) {
                    boundary = Some(p.clone());
                    matched_pending = true;
                }
                let Some(b) = boundary else { return Err(txe("MANUAL_INTERVENTION")) };
                size = b.size;
                let mut remaining = size;
                while remaining > 0 {
                    let req = (buf.len() as u64).min(remaining) as usize;
                    let n = read_fill(&mut sf, &mut buf[..req])?;
                    if n != req {
                        return Err(txe(a.failure));
                    }
                    h.update(&buf[..n]);
                    remaining -= n as u64;
                }
                if hex(&h.clone().finalize()) != b.sha256 {
                    return Err(txe(a.failure));
                }
                if matched_pending && a.hooks.reconciled {
                    cb(Event::ResumeReconciled, size, &b.sha256, &after_read)?;
                }
            } else if a.hooks.created {
                cb(Event::Created, 0, &empty_sha(), &target_before)?;
            }
            let journaled = a.hooks.pending || a.hooks.committed;
            loop {
                abort_if(a.cancel)?;
                let n = sf.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                let next = size + n as u64;
                h.update(&buf[..n]);
                let next_sha = if journaled { hex(&h.clone().finalize()) } else { String::new() };
                if a.hooks.pending {
                    cb(Event::ChunkPending, next, &next_sha, &target_before)?;
                }
                let mut off = 0;
                if super::fs_hook::event("write", Path::new(target)).is_some() {
                    tf.write_all_at(&buf[..n / 2], size)?;
                    super::fs_hook::event("written-part", Path::new(target));
                }
                while off < n {
                    abort_if(a.cancel)?;
                    let w = tf.write_at(&buf[off..n], size + off as u64)?;
                    if w == 0 {
                        return Err(txe(a.failure));
                    }
                    off += w;
                }
                size = next;
                if a.hooks.committed {
                    tf.sync_all()?;
                    let progress = tf.metadata()?;
                    if !same_identity(&target_before, &progress) || progress.size() != next {
                        return Err(txe(a.failure));
                    }
                    cb(Event::ChunkCommitted, size, &next_sha, &progress)?;
                }
            }
            if let Some(original) = a.access_from { access::copy(original, &tf)?; }
            tf.sync_all()?;
            let source_after = sf.metadata()?;
            let source_path_after = exact_lstat(source)?;
            let mut target_after = tf.metadata()?;
            let target_path = exact_lstat(target)?;
            let observed = hex(&h.finalize());
            let bad_expected = match &a.expected {
                Some((esize, esha, id)) => *esize != size || *esha != observed || id.as_ref().is_some_and(|(d, i)|
                    (*d != source_after.dev().to_string() || *i != source_after.ino().to_string()) && !single_link(&source_after)),
                None => false,
            };
            if !same_identity(&source_link, &source_before)
                || !same_identity(&source_before, &source_after)
                || !same_identity(&source_after, &source_path_after)
                || mtime_ns(&source_before) != mtime_ns(&source_after)
                || ctime_ns(&source_before) != ctime_ns(&source_after)
                || source_before.size() != size
                || source_after.size() != size
                || target_after.size() != size
                || !same_identity(&target_before, &target_after)
                || bad_expected
            {
                return Err(txe(a.failure));
            }
            if !same_identity(&target_after, &target_path) {
                if contained(&self.temp_root, Path::new(target)) { return Err(txe(a.failure)); }
                target_after = self.prove_single_copy(target, size, &observed, a.failure, a.cancel)?.stat;
            }
            drop(tf);
            drop(sf);
            super::fs_hook::event("copied", Path::new(target));
            sync_publication(&dirname(target), a.collision == "PARTIAL_COLLISION")?;
            Ok(Copied {
                size,
                expected_source: SourceAuthority { size, sha256: observed.clone(), device: source_after.dev().to_string(), inode: source_after.ino().to_string() },
                sha256: observed,
                stat: target_after,
            })
        })();
        r.map_err(|e| match (e.tx, e.code.as_str()) {
            (true, _) => e,
            (false, "EEXIST") => txe(a.collision),
            (false, "ENOSPC") if !contained(&self.temp_root, Path::new(target)) => txe("FOOTAGE_DRIVE_FULL"),
            _ => txe(a.failure),
        })
    }

    fn publication_denial(target: &str, error: &io::Error) -> Option<TxError> {
        let dir = Path::new(target).parent()?;
        if !super::folder_access::denied(error) || !super::folder_access::try_write_canonical(dir).is_err_and(|e| super::folder_access::denied(&e)) {
            return None;
        }
        let mut failure = txe("FOLDER_NOT_WRITABLE");
        failure.detail = Some(format!("{}: {error}", super::folder_access::folder_detail(dir)));
        Some(failure)
    }

    // Folder permissions have their own wait. A refusal by the share to move
    // or unlink an individual open file is transient. The worker may defer it
    // only after the transaction has restored the original and cleared its journal.
    fn replacement_denial(&self, target: &str, error: &io::Error) -> Option<TxError> {
        Self::publication_denial(target, error).or_else(|| {
            (matches!(error.raw_os_error(), Some(libc::EBUSY | libc::ETXTBSY | libc::EACCES | libc::ESTALE))
                && self.replacement_mount(&dirname(target)) == ReplacementFs::NeedsCheck)
                .then(|| txe("CLIP_IN_USE"))
        })
    }

    /// promoteNoReplace(from, to, collisionCode, { expectedSource, removeSource, identityOnly })
    fn promote_no_replace(&self, from: &str, to: &str, collision: &str, expected: Option<&Expected>, remove_source: bool, identity_only: bool) -> R<(bool, bool)> {
        self.promote_with_links(from, to, collision, expected, remove_source, identity_only, owned::MoveLinks::Strict)
    }

    fn promote_with_links(&self, from: &str, to: &str, collision: &str, expected: Option<&Expected>, remove_source: bool, identity_only: bool, links: owned::MoveLinks) -> R<(bool, bool)> {
        let r = (|| -> R<(bool, bool)> {
            let mut e = expected.map(|e| self.expected_at(from, e, "UNSAFE_OWNED_PATH")).transpose()?;
            if let Some(x) = e.as_mut() {
                if !identity_only {
                    x.mtime_ns = None;
                }
            }
            let res = owned::promote_with_links(Path::new(from), Path::new(to), e.as_ref(), remove_source, identity_only, links)
                .map_err(|error| {
                    if owned::code_of(&error) == "REPLACEMENT_OWNERSHIP" { return txe("REPLACEMENT_OWNERSHIP"); }
                    if collision == "REPLACEMENT_COLLISION" {
                        if let Some(denied) = self.replacement_denial(to, &error) { return denied; }
                    } else if collision != "ROLLBACK_FAILED" {
                        if let Some(denied) = Self::publication_denial(to, &error) { return denied; }
                    }
                    TxError::from(error)
                })?;
            if !res.atomic_no_replace {
                return Err(txe("ATOMIC_PROMOTION_UNSUPPORTED"));
            }
            if res.ownership_mismatch {
                return Err(unsafe_path("promote-no-replace", from, &res.reason));
            }
            if !remove_source && res.source_removed {
                return Err(txe("ATOMIC_PROMOTION_UNSUPPORTED"));
            }
            sync_publication(&dirname(to), collision == "DESTINATION_COLLISION")?;
            Ok((true, res.source_removed))
        })();
        r.map_err(|e| {
            if !e.tx && (e.code == "EEXIST" || (collision != "REPLACEMENT_COLLISION" && ["EACCES", "EPERM"].contains(&e.code.as_str()))) {
                txe(collision)
            } else if e.tx {
                e
            } else {
                txe("DESTINATION_WRITE_FAILED")
            }
        })
    }

    fn validate_publication(&self, a: &Artifact, mode: Validate) -> R<()> {
        if !normalize_artifact_ok(a) {
            return Err(txe("INVALID_PUBLICATION_ARTIFACT"));
        }
        if !self.registry.validate(a, mode) {
            return Err(txe("INVALID_PUBLICATION_ARTIFACT"));
        }
        Ok(())
    }

    fn promote_replacement_candidate(&self, candidate: &str, source: &str, e: &Expected, quick: bool) -> R<bool> {
        if lstat_or_none(source)?.is_some() {
            return Err(txe("REPLACEMENT_COLLISION"));
        }
        self.assert_regular_unaliased(candidate, "UNSAFE_OWNED_PATH")?;
        self.promote_no_replace(candidate, source, "REPLACEMENT_COLLISION", Some(e), true, quick).map(|(_, removed)| removed)
    }

    /// validateReadable(target, metadata, verifyReadable, failureCode)
    fn validate_readable(&self, target: &str, a: &Artifact, verify: Option<&(dyn Fn(&Path) -> bool + Sync)>, code: &str) -> R<()> {
        self.read_exact_artifact(target, a, code, None)?;
        if let Some(v) = verify {
            if !v(Path::new(target)) {
                return Err(txe(code));
            }
        }
        Ok(())
    }

    fn validate_readable_meta(&self, target: &str, m: &Meta, verify: Option<&(dyn Fn(&Path) -> bool + Sync)>, code: &str) -> R<()> {
        self.read_exact_meta(target, m, code)?;
        if let Some(v) = verify {
            if !v(Path::new(target)) {
                return Err(txe(code));
            }
        }
        Ok(())
    }

    /// captureSource({ source }): the original's identity and hash, read once.
    ///
    /// A read during which only the metadata time (ctime) changed (a
    /// permission, ACL, owner or xattr change on the NAS, nothing written) is
    /// read in full once more. Its version is taken only when that second
    /// read is itself unchanged throughout (ctime included) and finds the
    /// same bytes, device, inode, size and mtime as the first; anything else
    /// is SOURCE_CHANGED. The swap proves the bytes against this hash again
    /// before the original is touched, and still wants one link.
    pub fn capture_source(&self, source: &str, cancel: Option<&AtomicBool>) -> R<SourceAuthority> {
        const CHECK: &str = CAPTURE_CHECK;
        let src = valid_abs(Some(source))?;
        let o = match self.inspect_once(&src, cancel, "SOURCE_CHANGED", CHECK)? {
            Inspected::Stable(o) => o,
            Inspected::CtimeOnly(first, why) => {
                let same = |o: &Observed| o.sha256 == first.sha256 && o.size == first.size && same_identity(&o.stat, &first.stat) && mtime_ns(&o.stat) == mtime_ns(&first.stat);
                match self.inspect_once(&src, cancel, "SOURCE_CHANGED", CHECK) {
                    Ok(Inspected::Stable(o)) if same(&o) => o,
                    Ok(Inspected::Stable(o)) => {
                        let mut d = vec![];
                        if o.sha256 != first.sha256 {
                            d.push("its bytes differ (sha256)".to_string());
                        }
                        if !same_identity(&o.stat, &first.stat) {
                            d.push(format!("dev:ino {} != {}", ident(&o.stat), ident(&first.stat)));
                        }
                        if o.size != first.size {
                            d.push(format!("size {} != {}", o.size, first.size));
                        }
                        if mtime_ns(&o.stat) != mtime_ns(&first.stat) {
                            d.push(format!("mtime_ns {} != {}", mtime_ns(&o.stat), mtime_ns(&first.stat)));
                        }
                        return Err(source_changed(CHECK, format!("{why}; read again: {}", d.join("; "))));
                    }
                    Ok(Inspected::CtimeOnly(o, why2)) => {
                        let contents = if same(&o) { "contents the same both times" } else { "contents differ between the reads" };
                        return Err(source_changed(CHECK, format!("{why}; read again: {why2}; {contents}")));
                    }
                    Err(e) => {
                        let again = e.detail.as_deref().map(|d| d.strip_prefix(&format!("{CHECK}: ")).unwrap_or(d).to_string()).unwrap_or_else(|| e.code.clone());
                        return Err(if e.code == "SOURCE_CHANGED" { source_changed(CHECK, format!("{why}; read again: {again}")) } else { e });
                    }
                }
            }
        };
        Ok(SourceAuthority { size: o.size, sha256: o.sha256, device: o.stat.dev().to_string(), inode: o.stat.ino().to_string() })
    }

    /// assertSourceIdentity: a single-link plain file at its real path with the converted version's identity and size.
    fn assert_source_identity(&self, source: &str, e: &SourceAuthority) -> R<fs::Metadata> {
        const CHECK: &str = "source-identity";
        validate_source_authority(Some(e))?;
        let st = exact_lstat(source).map_err(|x| source_changed(CHECK, format!("lstat {}{}", x.code, if x.code == "ENOENT" { " (no file at its name now: moved or deleted)" } else { "" })))?;
        match canonical_existing(source) {
            Ok(real) if same_path(&real, source) => {}
            Ok(_) => return Err(source_changed(CHECK, "realpath differs from path (linked folder)")),
            Err(x) => return Err(source_changed(CHECK, format!("realpath {}", x.code))),
        }
        let mut d = Vec::new();
        if !is_regular(&st) {
            d.push("not a regular file".to_string());
        }
        if !single_link(&st) {
            d.push(format!("nlink {} != 1{}", st.nlink(), other_names(source, &st)));
        }
        if d.is_empty() && st.size() == e.size && (st.dev().to_string() != e.device || st.ino().to_string() != e.inode) {
            return Ok(self.prove_single_copy(source, e.size, &e.sha256, "SOURCE_CHANGED", None)?.stat);
        }
        if st.dev().to_string() != e.device {
            d.push(format!("dev {} != {}", st.dev(), e.device));
        }
        if st.ino().to_string() != e.inode {
            d.push(format!("ino {} != {}", st.ino(), e.inode));
        }
        if st.size() != e.size {
            d.push(format!("size {} != {}", st.size(), e.size));
        }
        if !d.is_empty() {
            return Err(source_changed(CHECK, d.join("; ")));
        }
        Ok(st)
    }

    fn assert_source_authority(&self, source: &str, e: &SourceAuthority, cancel: Option<&AtomicBool>) -> R<SourceAuthority> {
        validate_source_authority(Some(e))?;
        let o = self.capture_source(source, cancel)?;
        if o.size != e.size || o.sha256 != e.sha256 {
            let mut d = Vec::new();
            if o.device != e.device {
                d.push(format!("dev {} != {}", o.device, e.device));
            }
            if o.inode != e.inode {
                d.push(format!("ino {} != {}", o.inode, e.inode));
            }
            if o.size != e.size {
                d.push(format!("size {} != {}", o.size, e.size));
            }
            if o.sha256 != e.sha256 {
                d.push("sha256 differs from the version converted".to_string());
            }
            return Err(source_changed("source-authority", d.join("; ")));
        }
        let st = self.assert_source_identity(source, &o)?;
        Ok(SourceAuthority { device: st.dev().to_string(), inode: st.ino().to_string(), ..o })
    }

    /// removeExactOwned(target, metadata, { allowMissing, allowIdentityAlias, guard, mtimeNs })
    fn remove_exact_owned(&self, target: &str, m: Option<&Meta>, allow_missing: bool, allow_identity_alias: bool, guard: Option<RemovalGuard>, mtime: Option<&str>) -> R<bool> {
        let Some(st) = lstat_or_none(target)? else {
            if allow_missing {
                self.forget_owned(target);
                return Ok(false);
            }
            return Err(unsafe_path("remove-exact-owned", target, "lstat ENOENT (missing)"));
        };
        let Some(m) = m else { return Err(unsafe_path("remove-exact-owned", target, "no record")) };
        let relocated = m.path == target && m.state != ArtifactState::Intent && !matches_identity(Some(m), &st)
            && m.size == Some(st.size()) && is_regular(&st) && single_link(&st) && owned::valid_expected(&m.expected());
        let guarded_backup = guard.is_some() && !allow_identity_alias;
        let links_ok = single_link(&st) || (m.state == ArtifactState::CleanupPending && !guarded_backup)
            || (guarded_backup && m.path == target && matches_stat(Some(m), &st) && owned::fuse_links::original_links(Path::new(target), &st, 1)?);
        if (!allow_identity_alias && m.path != target) || m.nonce.is_empty() || m.state == ArtifactState::Intent || (!matches_stat(Some(m), &st) && !relocated) || !links_ok {
            let mut d = Vec::new();
            if !allow_identity_alias && m.path != target {
                d.push("record path differs from target".to_string());
            }
            if m.nonce.is_empty() {
                d.push("record nonce empty".into());
            }
            if !matches_stat(Some(m), &st) || m.state == ArtifactState::Intent {
                d.extend(stat_diffs(Some(m), &st));
            }
            if !links_ok {
                d.push(format!("nlink {} != 1 (state {})", st.nlink(), m.state));
            }
            return Err(unsafe_path("remove-exact-owned", target, d.join("; ")));
        }
        // the adapter hashes it (held open) against the record; the path
        // itself must still be the file's real path (no linked folder)
        match canonical_existing(target) {
            Ok(real) if same_path(&real, target) => {}
            Ok(_) => return Err(unsafe_path("remove-exact-owned", target, "realpath differs from path (linked folder)")),
            Err(e) => return Err(unsafe_path("remove-exact-owned", target, format!("realpath {}", e.code))),
        }
        let quick = quick_expected(m, mtime, Some(&st)).filter(|_| !relocated);
        // The adapter hashes the held inode before its guarded quarantine/unlink.
        let expected = if relocated {
            Expected { device: st.dev().to_string(), inode: st.ino().to_string(), ..m.expected() }
        } else { quick.clone().unwrap_or_else(|| m.expected()) };
        let history = guard.as_ref().and_then(|g| g.receipt).map(|r| r as &dyn owned::fuse_links::HiddenHistory);
        let g = guard.map(|g| owned::Guard {
            target: Path::new(g.path), expected: g.expected, identity_only: g.quick, single_link: guarded_backup,
            rehash_at_unlink: guarded_backup,
        });
        let target_path = Path::new(target);
        let quarantine = owned::recorded_quarantine(target_path, &m.nonce);
        let removal = owned::remove_to(target_path, &expected, g, quick.is_some(), &quarantine, guarded_backup || m.state != ArtifactState::CleanupPending, history);
        let r = if guarded_backup {
            removal.map_err(|err| self.replacement_denial(target, &err).unwrap_or_else(|| txe("OWNED_CLEANUP_FAILED")))
        } else { removal.or_tx("OWNED_CLEANUP_FAILED") }?;
        if r.ownership_mismatch {
            return Err(unsafe_path("remove-exact-owned", target, format!("{} ({})", r.reason, if quick.is_some() { "identity-only" } else { "full hash" })));
        }
        if (!r.removed && !r.missing) || (r.missing && !allow_missing) {
            return Err(txe("OWNED_CLEANUP_FAILED"));
        }
        owned::test_hook("removed-before-dir-sync", target_path, &quarantine).map_err(TxError::from)
            .and_then(|_| sync_directory(&dirname(target)))
            .map_err(|_| TxError { unlink_completed: r.removed, ..txe("OWNED_CLEANUP_FAILED") })?;
        self.forget_owned(target);
        Ok(r.removed)
    }

    pub(super) fn finish_storage_checks(&self, job: &str) { self.checked_mounts.finish(job); }

    fn check_replacement_storage(&self, job: &str, source_root: &str, source: &str) -> R<()> {
        let root = Path::new(source_root);
        let dir = dirname(source);
        sync_directory(&dir).map_err(|_| txe("REPLACEMENT_STORAGE_UNSAFE"))?;
        if self.replacement_mount(&dir) != ReplacementFs::NeedsCheck { return Ok(()); }
        self.checked_mounts.check(job, root, &dir).map_err(|notice| {
            let refused = super::folder_access::try_write(root, &dir).is_err_and(|e| super::folder_access::denied(&e));
            TxError { detail: Some(notice.message), ..txe(if refused { "FOLDER_NOT_WRITABLE" } else { "REPLACEMENT_STORAGE_UNSAFE" }) }
        })
    }

    pub(super) fn replacement_mount(&self, dir: &Path) -> ReplacementFs {
        (self.read_mounts)().and_then(|t| t.replacement_mount(dir)).unwrap_or(ReplacementFs::NeedsCheck)
    }

    /// An occupied name on a merged share can hide an entry on another branch.
    /// Use it only when this mount demonstrated two-way exchange. Otherwise
    /// move the original aside and publish into its vacant name.
    fn link_backup_aside(&self, source_root: &str, source: &str, backup: &str, e: &SourceAuthority, after_link: Option<&dyn Fn()>) -> R<bool> {
        let dir = dirname(source);
        if self.replacement_mount(&dir) != ReplacementFs::Local && !self.checked_mounts.exchange(Path::new(source_root), &dir) {
            return Ok(false);
        }
        let r = owned::link_backup_recording(Path::new(source), Path::new(backup), &e.expected(), false, after_link).map_err(|err| {
            if let Some(denied) = self.replacement_denial(backup, &err) { return denied; }
            let c = owned::code_of(&err);
            if c == "EEXIST" || c == "EACCES" {
                txe("REPLACEMENT_COLLISION")
            } else if c == "ENOENT" {
                source_changed("link-backup", "open ENOENT (no file at its name now: moved or deleted)")
            } else {
                txe("REPLACEMENT_FAILED")
            }
        })?;
        match r {
            owned::LinkResult::OwnershipMismatch(why) => Err(source_changed("link-backup", why)),
            owned::LinkResult::Unsupported => Ok(false),
            owned::LinkResult::Linked => {
                sync_directory(&dirname(backup))?;
                Ok(true)
            }
        }
    }

    /// Record the selected operation before either name changes. A successful exchange
    /// with a disputed result leaves the three names and their journal for inspection.
    fn replace_over_original(&self, job: &str, source_root: &str, candidate: &str, source: &str, backup: &str, expected_candidate: &Expected, identity_only: bool,
        e: &SourceAuthority, withdrawn: Option<&dyn Fn()>, record: &dyn Fn(&str, Option<&str>) -> R<()>) -> R<()> {
        let ec = self.expected_at(candidate, expected_candidate, "PUBLICATION_ARTIFACT_CHANGED")?;
        let original = e.expected();
        let dir = dirname(source);
        let mut use_exchange = self.checked_mounts.exchange(Path::new(source_root), &dir);
        let (c, s, b) = (Path::new(candidate), Path::new(source), Path::new(backup));
        loop {
            let method = if use_exchange { "exchange" } else if self.replacement_mount(&dir) == ReplacementFs::Local { "rename-over" } else { "move-aside" };
            record(method, None)?;
            self.check_journal_space(job)?;
            if method == "move-aside" {
                self.finish_link_move(source, backup, &original, true)?;
                if let Some(record) = withdrawn { record(); }
                if self.promote_replacement_candidate(candidate, source, &ec, false)? { return Ok(()); }
                return Err(txe("REPLACEMENT_FAILED"));
            }
            let result = owned::replace_over_recording(c, s, b, &ec, &original, identity_only, use_exchange, withdrawn);
            if use_exchange && result.as_ref().is_err_and(|e| matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP))) {
                use_exchange = false;
                continue;
            }
            let r = result.map_err(|err| self.replacement_denial(source, &err).unwrap_or_else(|| txe("REPLACEMENT_FAILED")))?;
            if !r.replaced {
                return Err(if r.ownership_mismatch { unsafe_path("replace-over-original", candidate, &r.reason) } else { txe("REPLACEMENT_FAILED") });
            }
            if r.ownership_mismatch {
                let describe = |p: &Path| match owned::identity(p) {
                    Ok(id) => format!("{}:{} {} bytes SHA-256 {}", id.device, id.inode, id.size, id.sha256),
                    Err(err) => format!("unavailable ({err})"),
                };
                let detail = format!("{}; clip: {}; candidate: {}; backup: {}", r.reason, describe(s), describe(c), describe(b));
                eprintln!("[CONVERTER] Kept disputed replacement files at {source}, {candidate}, {backup}: {detail}");
                let _ = record(method, Some(&detail));
                return Err(TxError { detail: Some(detail), ..txe("MANUAL_INTERVENTION") });
            }
            return sync_directory(&dir);
        }
    }

    /// dropBackupAlias: the backup name still a second link of the original at its own name goes.
    fn drop_backup_alias(&self, source: &str, backup: &str, record: Option<&Meta>, interrupted: Option<(&SourceAuthority, &Artifact)>) -> R<bool> {
        let (a, b) = (lstat_or_none(source)?, lstat_or_none(backup)?);
        let (Some(a), Some(b)) = (a, b) else { return Ok(false) };
        if !is_regular(&a) || !is_regular(&b) || !same_identity(&a, &b) {
            return Ok(false);
        }
        let m = record.filter(|m| m.path == backup && !m.nonce.is_empty()).ok_or_else(|| unsafe_path("drop-backup-alias", backup, "no backup record"))?;
        let expected = if m.state == ArtifactState::Intent {
            // Linking can succeed before releasing the old name fails. A receipt
            // distinguishes our alias from a pre-existing colliding hard link.
            let Some((authority, artifact)) = interrupted else { return Ok(false) };
            let e = authority.expected();
            if !BackupReceipt::linked(artifact, backup, &m.nonce, &e).is_some_and(|r| r.matches()) {
                return Ok(false);
            }
            e
        } else {
            m.expected()
        };
        self.finish_link_move(backup, source, &expected, true)?;
        self.forget_owned(backup);
        Ok(true)
    }

    /// A no-replace move stopped after link(2), before unlink(2). Only
    /// these two recorded names may account for the inode's links. Keep its
    /// verified handle open and synced through the outstanding unlink.
    fn finish_link_move(&self, from: &str, to: &str, expected: &Expected, original: bool) -> R<()> {
        let fail = |why: &str| unsafe_path("finish-link-move", from, why);
        if same_path(from, to) || !owned::valid_expected(expected)
            || !same_path(&canonical_existing(from)?, from) || !same_path(&canonical_existing(to)?, to) {
            return Err(fail("invalid link pair or ownership record"));
        }
        let owned::Opened::Verified(held, proof) = owned::open_verified(Path::new(to), expected, false)? else {
            return Err(fail("kept name differs from the recorded file"));
        };
        held.sync_all()?;
        if ctime_ns(&held.metadata()?) != ctime_ns(&proof) {
            return Err(fail("the two names are not the only links to the verified file"));
        }
        owned::unlink_move_source(Path::new(from), Path::new(to), &proof, 2, original, Some(expected))
            .map_err(|_| fail("the two names no longer match the verified file and link count"))?;
        sync_directory(&dirname(from))
    }

    /// The mover can split an already journaled backup hard link before
    /// the candidate is renamed. Both names must still hold the original.
    fn drop_split_backup(&self, source: &str, backup: &str, bm: &Meta, e: &SourceAuthority) -> R<bool> {
        if bm.path != backup || bm.state == ArtifactState::Intent || bm.size != Some(e.size) || bm.sha256.as_ref() != Some(&e.sha256) {
            return Ok(false);
        }
        let (Some(src), Some(bak)) = (lstat_or_none(source)?, lstat_or_none(backup)?) else { return Ok(false) };
        if !is_regular(&src) || !single_link(&src) || !is_regular(&bak) || !single_link(&bak) || src.size() != e.size
            || same_identity(&src, &bak) || !same_path(&canonical_existing(source)?, source) {
            return Ok(false);
        }
        // A final encode can have the same size too. Only a proven original
        // takes this branch, and it is held and verified again at removal.
        let Ok(p) = self.prove_single_copy(source, e.size, &e.sha256, "ROLLBACK_FAILED", None) else { return Ok(false) };
        let guard = Expected { device: p.stat.dev().to_string(), inode: p.stat.ino().to_string(), ..e.expected() };
        self.remove_exact_owned(backup, Some(bm), false, false, Some(RemovalGuard::kept(source, &guard, false)), None)
    }

    fn before_replace(&self, source: &str, root: &str, e: &SourceAuthority, job: &str, item: &str) -> R<()> {
        if let Some(f) = &self.before_replace_original {
            f(&BeforeReplace { source, source_root: root, sha256: &e.sha256, size: e.size, job_id: job, item_id: item }).map_err(|_| txe("CHECKSUM_RECORD_FAILED"))?;
        }
        Ok(())
    }

    /// backupRecord: the inode now at the backup name is the verified original (no read).
    fn backup_record(&self, backup: &str, nonce: &str, source_removed: bool, e: &SourceAuthority, proven_mtime: Option<&str>) -> R<(Meta, Option<String>)> {
        let state = if source_removed { ArtifactState::Owned } else { ArtifactState::CleanupPending };
        let mut st = exact_lstat(backup)?;
        if !is_regular(&st) || st.size() != e.size {
            return Err(txe("REPLACEMENT_FAILED"));
        }
        if st.dev().to_string() != e.device || st.ino().to_string() != e.inode {
            st = self.prove_single_copy(backup, e.size, &e.sha256, "REPLACEMENT_FAILED", None)?.stat;
        }
        let m = mtime_stamp(Some(&st));
        let mt = if m.is_some() && m.as_deref() == proven_mtime { m } else { None };
        Ok((artifact_metadata(backup, nonce, state, Some(&st), Some(&e.sha256), e.size, None), mt))
    }

    /// removeReplacementBackup: only with the verified final held by the guard.
    fn remove_replacement_backup(&self, backup: &str, m: Option<&Meta>, final_path: &str, a: &Artifact, expected_final: Option<&Meta>, final_mtime: Option<&str>, backup_mtime: Option<&str>) -> R<bool> {
        let st = exact_lstat(final_path)?;
        if !is_regular(&st) || !single_link(&st) {
            return Err(txe("FINAL_VALIDATION_FAILED"));
        }
        if lstat_or_none(backup)?.is_some() {
            access::check(&access::open(backup)?, &access::open(final_path)?)?;
        }
        let relocated = expected_final.is_some_and(|ef| !matches_identity(Some(ef), &st));
        if !same_path(&canonical_existing(final_path)?, final_path) {
            return Err(txe("FINAL_VALIDATION_FAILED"));
        }
        let fe = Expected { device: st.dev().to_string(), inode: st.ino().to_string(), size: a.size, sha256: a.sha256.clone(), mtime_ns: None };
        // The backup and its nonce-bound quarantine may both exist after a
        // stop halfway through the link/unlink fallback. Undo only that
        // private extra link, then repeat the normal guarded last unlink.
        if let Some(bm) = m.filter(|b| b.path == backup && !b.nonce.is_empty() && b.state != ArtifactState::Intent && owned::valid_expected(&b.expected())) {
            let quarantine = s(&owned::recorded_quarantine(Path::new(backup), &bm.nonce));
            if lstat_or_none(&quarantine)?.is_some() {
                let st = exact_lstat(backup)?;
                let e = Expected { device: st.dev().to_string(), inode: st.ino().to_string(), ..bm.expected() };
                self.finish_link_move(&quarantine, backup, &e, matches_identity(Some(bm), &st))?;
            }
        }
        let fm = Meta { path: final_path.into(), nonce: String::new(), state: ArtifactState::Owned, size: Some(a.size), sha256: Some(a.sha256.clone()), device: Some(fe.device.clone()), inode: Some(fe.inode.clone()), journal: None };
        let quick = if expected_final.is_some() && !relocated { quick_expected(&fm, final_mtime, Some(&st)) } else { None };
        let receipt = m.and_then(|b| BackupReceipt::unlinked(a, b));
        let guard = RemovalGuard { path: final_path, expected: quick.as_ref().unwrap_or(&fe), quick: quick.is_some(), receipt: receipt.as_ref() };
        let removed = self.remove_exact_owned(backup, m, false, false, Some(guard), backup_mtime);
        if matches!(&removed, Ok(true)) || matches!(&removed, Err(e) if e.unlink_completed) {
            if let Some(receipt) = receipt {
                receipt.record();
            }
        }
        removed
    }

    /// removePrivateFile: a work file by its exact name, folder and identity.
    fn remove_private_file(&self, target: &str, m: &Meta, real_temp: &str) -> R<bool> {
        let Some(st) = lstat_or_none(target)? else {
            self.forget_owned(target);
            return Ok(false);
        };
        if !is_regular(&st) || !single_link(&st) {
            return Err(unsafe_path("remove-private-file", target, regular_single_diffs(&st).join("; ")));
        }
        match canonical_existing(&s(&dirname(target))) {
            Ok(folder) if same_path(&folder, real_temp) => {}
            Ok(_) => return Err(unsafe_path("remove-private-file", target, "folder realpath is not the temp folder")),
            Err(e) => return Err(unsafe_path("remove-private-file", target, format!("folder realpath {}", e.code))),
        }
        if m.state != ArtifactState::Intent && !matches_identity(Some(m), &st) {
            return Err(unsafe_path("remove-private-file", target, identity_diffs(m, &st)));
        }
        unlink_private(target)?;
        self.forget_owned(target);
        Ok(true)
    }

    /// removePrivateSnapshot (cleanupPublicationArtifact with identity cleanup)
    fn remove_private_snapshot(&self, a: &Artifact, m: Option<&Meta>) -> R<()> {
        let folder = dirname(&a.path);
        if let Some(st) = lstat_or_none(&a.path)? {
            if !is_regular(&st) || !single_link(&st) {
                return Err(unsafe_path("remove-private-snapshot", &a.path, regular_single_diffs(&st).join("; ")));
            }
            if let Some(m) = m {
                if m.state != ArtifactState::Intent && !matches_identity(Some(m), &st) {
                    return Err(unsafe_path("remove-private-snapshot", &a.path, identity_diffs(m, &st)));
                }
            }
            match fs::canonicalize(&folder) {
                Ok(real) if same_pathbuf(&real, &folder) => {}
                Ok(_) => return Err(unsafe_path("remove-private-snapshot", &a.path, "folder realpath differs (linked folder)")),
                Err(e) => return Err(unsafe_path("remove-private-snapshot", &a.path, format!("folder realpath {}", owned::code_of(&e)))),
            }
            // read-only (0400) as the snapshot was made: unlink needs only the folder
            unlink_private(&a.path)?;
        }
        let _ = fs::remove_dir(&folder);
        Ok(())
    }

    /// cleanupPublicationArtifact: Ok(true) cleaned, Ok(false) 'publication-cleanup-failed'.
    fn cleanup_publication(&self, a: Option<&Artifact>, m: Option<&Meta>) -> R<bool> {
        let Some(a) = a else { return Ok(true) };
        if !normalize_artifact_ok(a) {
            return Err(txe("INVALID_PUBLICATION_ARTIFACT"));
        }
        match self.remove_private_snapshot(a, m) {
            Ok(()) => {
                self.registry.forget(a);
                Ok(true)
            }
            Err(e) if e.tx && e.code == "OWNED_CLEANUP_FAILED" => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// hashFilePrefix: SHA-256 of the first `size` bytes of a file.
    fn hash_file_prefix(&self, file: &str, size: u64) -> io::Result<String> {
        let f = File::open(file)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; self.chunk_size.min(size.max(1) as usize)];
        let mut off = 0u64;
        while off < size {
            let req = (buf.len() as u64).min(size - off) as usize;
            let n = read_full_at(&f, &mut buf[..req], off)?;
            if n != req {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short read"));
            }
            h.update(&buf[..n]);
            off += n as u64;
        }
        Ok(hex(&h.finalize()))
    }

    fn adapter_remove(&self, target: &str, e: &Expected, guard: Option<(&str, &Expected)>) -> R<bool> {
        let g = guard.map(|(t, e)| owned::Guard { target: Path::new(t), expected: e, identity_only: false, single_link: true, rehash_at_unlink: false });
        let r = owned::remove(Path::new(target), e, g, false).map_err(|_| txe("OWNED_CLEANUP_FAILED"))?;
        if r.ownership_mismatch {
            return Err(unsafe_path("adapter-remove", target, &r.reason));
        }
        if !r.removed && !r.missing {
            return Err(txe("OWNED_CLEANUP_FAILED"));
        }
        let _ = sync_directory(&dirname(target));
        Ok(r.removed)
    }

    /// The quarantine names (`.sentry-owned-remove-<16 hex>` beside `target`) a removal of
    /// the recorded file left: a removal stopped, or refused and not put back, between its
    /// quarantine rename and the unlink. Err: the folder could not be listed.
    pub(super) fn find_quarantined(&self, target: &str, m: Option<&Meta>) -> R<Vec<String>> {
        let Some(m) = m.filter(|m| m.state != ArtifactState::Intent) else { return Ok(vec![]) };
        let folder = dirname(target);
        let named = owned::recorded_quarantine(Path::new(target), &m.nonce);
        let mut out = vec![];
        for n in fs::read_dir(&folder)? {
            let name = n?.file_name().to_string_lossy().into_owned();
            let Some(h) = name.strip_prefix(".sentry-owned-remove-") else { continue };
            if h.len() != 16 || !h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                continue;
            }
            let left = s(&folder.join(&name));
            let Some(st) = lstat_or_none(&left)? else { continue };
            if Path::new(&left) == named || (is_regular(&st) && matches_stat(Some(m), &st)) {
                out.push(left);
            }
        }
        Ok(out)
    }

    /// removeQuarantined: a removal stopped between its quarantine rename and the unlink.
    fn remove_quarantined(&self, target: &str, m: Option<&Meta>, guard: Option<(&str, &Expected)>) -> bool {
        let Some(m) = m.filter(|m| m.state != ArtifactState::Intent) else { return false };
        let Ok(found) = self.find_quarantined(target, Some(m)) else { return false };
        found.iter().any(|left| matches!(self.adapter_remove(left, &m.expected(), guard), Ok(true)))
    }

    /// The recorded file put back at `target` (missing) from a quarantine name a removal left
    /// (renamed without replacing, then checked as the recorded file). false: none found.
    pub(super) fn restore_quarantined(&self, target: &str, m: Option<&Meta>) -> R<bool> {
        if lstat_or_none(target)?.is_some() {
            return Ok(false);
        }
        let found = self.find_quarantined(target, m)?;
        if found.is_empty() { return Ok(false); }
        let [left] = found.as_slice() else { return Err(unsafe_path("restore-quarantined", target, "multiple quarantine names")) };
        let m = m.filter(|r| r.path == target && !r.nonce.is_empty() && owned::valid_expected(&r.expected()))
            .ok_or_else(|| unsafe_path("restore-quarantined", target, "invalid backup record"))?;
        let st = exact_lstat(left)?;
        let exact_hidden_alias = !single_link(&st) && Path::new(left) == owned::recorded_quarantine(Path::new(target), &m.nonce)
            && matches_stat(Some(m), &st) && same_path(&canonical_existing(left)?, left)
            && owned::fuse_links::original_links(Path::new(left), &st, 1)?;
        if !exact_hidden_alias {
            self.assert_regular_unaliased(left, "UNSAFE_OWNED_PATH")?;
        }
        self.promote_with_links(left, target, "ROLLBACK_FAILED", Some(&m.expected()), true, false, owned::MoveLinks::Original { linked: None, withdrawn: None })?;
        Ok(true)
    }

    /// Rebind the journal before resuming a share copy or moving it into
    /// unlink quarantine. A restart can then identify the quarantined inode.
    fn bind_relocated_copy(&self, op: &Op, target: &str, field: &str, paths: &Paths, arts: &mut Artifacts, a: Option<&Artifact>, code: &str) -> R<()> {
        let m = arts.get(field).ok_or_else(|| unsafe_path("rebind-copy", target, "missing ownership record"))?;
        let Some(st) = lstat_or_none(target)? else { return Ok(()) };
        if m.state == ArtifactState::Intent || matches_identity(Some(m), &st) { return Ok(()); }
        if m.path != target || m.nonce.is_empty() || !owned::valid_expected(&m.expected()) {
            return Err(refuse(code, "rebind-copy", target, "invalid ownership record"));
        }
        let size = st.size();
        let digest = if m.state == ArtifactState::Writing {
            a.filter(|a| a.size == size).map(|a| a.sha256.as_str()).or_else(||
                m.journal.as_ref()?.committed.as_ref().filter(|c| c.size == size).map(|c| c.sha256.as_str()))
        } else {
            m.sha256.as_deref().filter(|_| m.size == Some(size))
        }.ok_or_else(|| refuse(code, "rebind-copy", target, "size has no complete artifact or committed digest"))?;
        let proof = self.prove_single_copy(target, size, digest, code, op.cancel)?;
        let complete = a.is_some_and(|a| a.size == size && a.sha256 == digest);
        let state = if complete && m.state == ArtifactState::Writing { ArtifactState::Owned } else { m.state.clone() };
        let journal = (state == ArtifactState::Writing).then(|| Journal { committed: Some(Mark { size, sha256: digest.into() }), pending: None });
        let bound = artifact_metadata(target, &m.nonce, state, Some(&proof.stat), Some(digest), size, journal);
        let mut updated = arts.clone();
        updated.insert(field.into(), bound);
        persist(op, Snap::new(paths, &updated).step("share-copy-relocated").artifact(a))?;
        *arts = updated;
        Ok(())
    }

    /// removeShareCopy: an interrupted copy of the verified snapshot on the share.
    fn remove_share_copy(&self, target: &str, m: &Meta, a: Option<&Artifact>) -> R<bool> {
        if m.path != target || m.nonce.is_empty() {
            return Err(unsafe_path("remove-share-copy", target, "record path differs or nonce is empty"));
        }
        let Some(st) = lstat_or_none(target)? else {
            if m.state != ArtifactState::Intent {
                self.remove_quarantined(target, Some(m), None);
            }
            self.forget_owned(target);
            return Ok(false);
        };
        if !is_regular(&st) {
            return Err(unsafe_path("remove-share-copy", target, "not a regular file"));
        }
        if m.state == ArtifactState::Intent || m.state == ArtifactState::Writing {
            if !single_link(&st) {
                return Err(unsafe_path("remove-share-copy", target, format!("nlink {} != 1 (state {})", st.nlink(), m.state)));
            }
            match canonical_existing(target) {
                Ok(real) if same_path(&real, target) => {}
                Ok(_) => return Err(unsafe_path("remove-share-copy", target, "realpath differs from path (linked folder)")),
                Err(e) => return Err(unsafe_path("remove-share-copy", target, format!("realpath {}", e.code))),
            }
            let size = st.size();
            let sha = if m.state == ArtifactState::Intent {
                if size != 0 {
                    return Err(unsafe_path("remove-share-copy", target, format!("size {size} != 0 (state intent)")));
                }
                empty_sha()
            } else if let Some(mark) = m.journal.as_ref().and_then(|j| j.committed.as_ref()).filter(|c| c.size == size && matches_identity(Some(m), &st)) {
                mark.sha256.clone()
            } else {
                let Some(a) = a.filter(|a| matches_identity(Some(m), &st) && size <= a.size) else {
                    let d = match a {
                        None => "no publication artifact".to_string(),
                        Some(a) => {
                            let mut d = vec![identity_diffs(m, &st)];
                            if size > a.size {
                                d.push(format!("size {size} > snapshot size {}", a.size));
                            }
                            d.retain(|x| !x.is_empty());
                            d.join("; ")
                        }
                    };
                    return Err(unsafe_path("remove-share-copy", target, d));
                };
                // the snapshot gone (only after a power cut): nothing proves this copy is ours
                self.hash_file_prefix(&a.path, size).map_err(|_| txe("OWNED_CLEANUP_FAILED"))?
            };
            let removed = self.adapter_remove(target, &Expected { device: st.dev().to_string(), inode: st.ino().to_string(), size, sha256: sha, mtime_ns: None }, None)?;
            self.forget_owned(target);
            return Ok(removed);
        }
        self.remove_exact_owned(target, Some(m), true, false, None, None)
    }

    pub(super) fn check_journal_space(&self, job: &str) -> R<()> {
        let job_dir = self.journal_root.as_ref().map(|root| validate_id(job).map(|id| root.join(id))).transpose()?;
        let dir = job_dir.as_deref().unwrap_or(&self.temp_root);
        let free = match &self.replacement_free_space { Some(read) => read(dir), None => statvfs_free(dir) };
        if !free.is_ok_and(|n| n >= 512 * 1024 * 1024) { return Err(txe("JOURNAL_SPACE_LOW")); }
        sync_directory(dir).map_err(|_| txe("JOURNAL_SYNC_FAILED"))
    }

    /// assertReplacementSpace: room beside the original for its replacement and 512 MiB.
    pub fn assert_replacement_space(&self, source: &str, bytes: u64) -> R<()> {
        let dir = dirname(source);
        let free: Result<u64, ()> = match &self.replacement_free_space {
            Some(f) => f(&dir).map_err(|_| ()),
            None => statvfs_free(&dir).map_err(|_| ()),
        };
        let free = free.map_err(|_| txe("REPLACEMENT_SPACE_UNAVAILABLE"))?;
        if (free as u128) < bytes as u128 + 512 * 1024 * 1024 {
            return Err(txe("INSUFFICIENT_REPLACEMENT_SPACE"));
        }
        Ok(())
    }

    /// capturePublication: record the verified snapshot (identity cleanup: size and identity; bytes checked as copied).
    fn capture_publication(&self, a: &Artifact, persisted: Option<&Meta>) -> R<Meta> {
        let st = exact_lstat(&a.path).map_err(|_| txe("PUBLICATION_ARTIFACT_CHANGED"))?;
        if !is_regular(&st) || !single_link(&st) {
            return Err(txe("PUBLICATION_ARTIFACT_CHANGED"));
        }
        let nonce = persisted.map(|p| p.nonce.clone()).unwrap_or_else(new_nonce);
        let state = persisted.map(|p| p.state.clone()).unwrap_or(ArtifactState::Owned);
        let m = artifact_metadata(&a.path, &nonce, state, Some(&st), Some(&a.sha256), a.size, None);
        if st.size() != a.size {
            return Err(txe("PUBLICATION_ARTIFACT_CHANGED"));
        }
        self.validate_publication(a, Validate::Consume)?;
        Ok(m)
    }

    /// assertSourceContained(source, sourceRoot)
    fn assert_source_contained(&self, source: Option<&str>, root: Option<&str>) -> R<(String, String, String)> {
        let root = valid_abs(root)?;
        let target = valid_abs(source)?;
        let (real_root, real_target) = (|| -> R<(String, String)> {
            let rr = canonical_existing(&root)?;
            let st = exact_lstat(&target)?;
            if !is_regular(&st) {
                return Err(txe("SOURCE_OUTSIDE_ROOT"));
            }
            Ok((rr, canonical_existing(&target)?))
        })()
        .map_err(|_| txe("SOURCE_OUTSIDE_ROOT"))?;
        if !contained(Path::new(&root), Path::new(&target)) || !contained(Path::new(&real_root), Path::new(&real_target)) || !same_path(&real_target, &target) {
            return Err(txe("SOURCE_OUTSIDE_ROOT"));
        }
        Ok((target, root, real_root))
    }

    /// assertSourceOrMissingContained
    fn assert_source_or_missing_contained(&self, source: Option<&str>, root: Option<&str>) -> R<(String, String, String)> {
        let src = valid_abs(source)?;
        let root = valid_abs(root)?;
        let real_root = canonical_existing(&root).map_err(|_| txe("SOURCE_OUTSIDE_ROOT"))?;
        let canon = canonical_for_new(&src).map_err(|_| txe("SOURCE_OUTSIDE_ROOT"))?;
        if !contained(Path::new(&root), Path::new(&src)) || !contained(Path::new(&real_root), Path::new(&canon)) {
            return Err(txe("SOURCE_OUTSIDE_ROOT"));
        }
        if let Some(st) = lstat_or_none(&src)? {
            if !is_regular(&st) {
                return Err(txe("SOURCE_OUTSIDE_ROOT"));
            }
            let real = canonical_existing(&src)?;
            if !same_path(&real, &src) || !contained(Path::new(&real_root), Path::new(&real)) {
                return Err(txe("SOURCE_OUTSIDE_ROOT"));
            }
        }
        Ok((src, root, real_root))
    }

    fn staged_path(&self, job: &str, item: &str, nonce: &str, source: &str) -> String {
        let ext = Path::new(source).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_else(|| ".mp4".into());
        s(&self.temp_root.join(format!("{job}-{item}-{nonce}-source{ext}")))
    }

    fn encoded_path(&self, job: &str, item: &str, nonce: &str, ext: &str) -> R<String> {
        let b = ext.as_bytes();
        if b.len() < 2 || b.len() > 17 || b[0] != b'.' || !b[1..].iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
            return Err(txe("INVALID_TRANSACTION_INPUT"));
        }
        Ok(s(&self.temp_root.join(format!("{job}-{item}-{nonce}-encoded{ext}"))))
    }
}

pub fn publication_partial(destination: &str, job: &str, item: &str, nonce: &str) -> String {
    format!("{destination}.sentry-six-{job}-{item}-{nonce}.partial")
}

/// replacementPaths(source, job, item, candidateNonce, backupNonce, codec): (candidate, backup)
pub fn replacement_paths(source: &str, job: &str, item: &str, cn: Option<&str>, bn: Option<&str>, codec: Option<&str>) -> R<(String, String)> {
    if let Some(c) = codec {
        if c != "h265" && c != "av1" {
            return Err(txe("INVALID_TRANSACTION_INPUT"));
        }
        let dir = dirname(source);
        let base = Path::new(source).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Ok((s(&dir.join(format!("TEMP-{}-{base}", c.to_uppercase()))), s(&dir.join(format!("BACKUP-{base}")))));
    }
    let cn = cn.map(String::from).unwrap_or_else(|| "undefined".into());
    let bn = bn.map(String::from).unwrap_or_else(|| cn.clone());
    Ok((format!("{source}.sentry-six-{job}-{item}-{cn}.candidate"), format!("{source}.sentry-six-{job}-{item}-{bn}.backup")))
}

/// recordedReplacementPaths: the persisted names choose the readable or the legacy format.
pub fn recorded_replacement_paths(source: &str, job: &str, item: &str, arts: &Artifacts, codec: Option<&str>) -> R<(String, String)> {
    let legacy = replacement_paths(source, job, item, arts.get("replacementCandidate").map(|m| m.nonce.as_str()), arts.get("replacementBackup").map(|m| m.nonce.as_str()), None)?;
    let Some(_) = codec else { return Ok(legacy) };
    let readable = replacement_paths(source, job, item, None, None, codec)?;
    let hit = arts.get("replacementCandidate").is_some_and(|m| same_path(&m.path, &readable.0)) || arts.get("replacementBackup").is_some_and(|m| same_path(&m.path, &readable.1));
    Ok(if hit { readable } else { legacy })
}

fn proven_mtime(o: &Observed) -> Option<String> {
    let b = mtime_stamp(Some(&o.stat_before));
    if b.is_some() && b == mtime_stamp(Some(&o.stat)) {
        b
    } else {
        None
    }
}

fn read_fill(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        let r = f.read(&mut buf[n..])?;
        if r == 0 {
            break;
        }
        n += r;
    }
    Ok(n)
}

fn unlink_private(target: &str) -> R<()> {
    match fs::remove_file(target) {
        Ok(()) => Ok(()),
        Err(e) if errno_code(&e) == "ENOENT" => Ok(()),
        Err(_) => Err(txe("OWNED_CLEANUP_FAILED")),
    }
}

/// normalizeArtifact's checks
pub fn normalize_artifact_ok(a: &Artifact) -> bool {
    !a.token.is_empty() && a.token.len() <= 512 && !a.token.contains('\0') && hex64(&a.sha256) && a.size >= 1 && a.size <= super::mp4w::MAX_SAFE && valid_abs(Some(&a.path)).is_ok()
}

fn norm_artifact(a: Option<&Artifact>) -> R<Artifact> {
    match a {
        Some(a) if normalize_artifact_ok(a) => Ok(Artifact { path: s(&lex(&a.path)), ..a.clone() }),
        _ => Err(txe("INVALID_PUBLICATION_ARTIFACT")),
    }
}

/// Free bytes for an unprivileged writer (f_bavail in f_frsize units, see fsSpace.js).
pub fn statvfs_free(dir: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a valid path and a zeroed out-struct
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let unit = if st.f_frsize > 0 { st.f_frsize as u128 } else { st.f_bsize as u128 };
    Ok((st.f_bavail as u128 * unit).min(super::mp4w::MAX_SAFE as u128) as u64)
}

// ---- the module-level helpers

#[derive(Debug, Clone, PartialEq)]
pub struct Classification {
    pub kind: &'static str,
    pub reason: &'static str,
}

/// classifyPath with runtime.js createVolumeInfo: network file systems by statfs type.
pub fn classify_path(target: &str) -> R<Classification> {
    if target.is_empty() || target.contains('\0') {
        return Err(txe("INVALID_TRANSACTION_INPUT"));
    }
    use std::os::unix::ffi::OsStrExt;
    if let Ok(c) = std::ffi::CString::new(Path::new(target).as_os_str().as_bytes()) {
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: valid path, zeroed out-struct
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } == 0 {
            let t = st.f_type as u64 & 0xffff_ffff;
            if [0x6969u64, 0xff53_4d42, 0xfe53_4d42, 0x7375_7245, 0x5346_414f].contains(&t) {
                return Ok(Classification { kind: "network", reason: "mapped-remote" });
            }
        }
    }
    Ok(Classification { kind: "ambiguous", reason: "volume-unknown" })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Space {
    pub sufficient: bool,
    pub required_bytes: u64,
    pub free_bytes: u64,
}

/// checkStagingSpace({ sourceBytes, outputBytes, reserveBytes, tempRoot })
pub fn check_staging_space(source_bytes: u64, output_bytes: Option<u64>, reserve: Option<u64>, free: Result<u64, ()>) -> R<Space> {
    let out = output_bytes.unwrap_or(source_bytes);
    let reserve = reserve.unwrap_or(512 * 1024 * 1024);
    let max = super::mp4w::MAX_SAFE;
    if source_bytes > max || out > max || reserve > max || source_bytes > max - out || source_bytes + out > max - reserve {
        return Err(txe("INVALID_TRANSACTION_INPUT"));
    }
    let free = free.map_err(|_| txe("INVALID_TRANSACTION_INPUT"))?;
    let required = source_bytes + out + reserve;
    Ok(Space { sufficient: free >= required, required_bytes: required, free_bytes: free })
}

/// chooseStagingMode({ networkMode, classification, space })
pub fn choose_staging_mode(network_mode: &str, c: &Classification, space: Option<&Space>) -> R<(&'static str, &'static str)> {
    if !["auto", "staging", "direct"].contains(&network_mode) {
        return Err(txe("INVALID_TRANSACTION_INPUT"));
    }
    if network_mode == "direct" {
        return Ok(("direct", "forced-direct"));
    }
    if network_mode == "staging" {
        let sp = space.ok_or_else(|| txe("INVALID_TRANSACTION_INPUT"))?;
        if !sp.sufficient {
            return Err(txe("INSUFFICIENT_STAGING_SPACE"));
        }
        return Ok(("staging", "forced-staging"));
    }
    match c.kind {
        "ambiguous" => Ok(("direct", "ambiguous-volume")),
        "local" => Ok(("direct", "local-source")),
        _ => {
            let sp = space.ok_or_else(|| txe("INVALID_TRANSACTION_INPUT"))?;
            Ok(if sp.sufficient { ("staging", "network-source") } else { ("direct", "insufficient-space") })
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod source_changed_tests;
