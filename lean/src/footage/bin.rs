//! The Recycle Bin (a port of server/recycleBin.js). "Move to trash" renames
//! a recording's files into <vehicle root>/.sentry-recycle-bin/<item>/<path>.binned,
//! a rename on the same share. Nothing here deletes on its own: files only
//! go when someone deletes them for good or empties the bin (or the policy's
//! "empty after N days" does).
//!
//! Mutations persist intent before changing names. Recovery checks the bound storage
//! and each member's identity before settling it. Split and uncertain items stay listed.

use super::bin_journal::{self as journal, Intent, Location, Member, Proof, Seen};
use std::io;
use std::os::fd::AsRawFd;
mod recovery;
mod private_item;
use private_item::PrivateItem;
mod proof_worker;
#[cfg(test)]
mod proof_tests;
#[cfg(test)]
mod shfs_tests;
pub use recovery::{check_listed, reconcile, settle};
mod actions;
pub use actions::{restore, restore_as, delete_files, delete_forever};
pub(super) fn delete_for_policy(app:&App, vid:&str,id:&str) -> Res<(u64,DbResult<()>)> {
    actions::delete_locked(app,vid,id,true).map(|(r, kept)| (r.bytes, kept))
}
use super::ctx::{Fail, Level, Res};
use super::mdb::{BinFile, BinItem, DbError, DbResult};
use super::safe_fs::{self, safe_join};
use super::share::errno_name;
use crate::app::{App, Vehicle};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BIN_DIR: &str = ".sentry-recycle-bin";

/// formatBytes: "3.2 MiB" (toFixed(1), "12 B")
pub fn format_bytes(n: f64) -> String {
    let u = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut i = 0;
    let mut v = n;
    while v >= 1024.0 && i < u.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{} {}", v.round(), u[0]) } else { format!("{:.1} {}", (v * 10.0).round() / 10.0, u[i]) }
}

fn is_junk(n: &str) -> bool {
    let l = n.to_lowercase();
    (n.starts_with("._") && n.len() > 2) || l == ".ds_store" || l == "thumbs.db" || l == "desktop.ini"
}

fn dirname(rel: &str) -> &str {
    rel.rfind('/').map_or(".", |i| &rel[..i])
}

/// recycleBin.js isKeptDir: the root, its direct children and the clip folders stay.
pub fn is_kept_dir(rel: &str) -> bool {
    if rel.is_empty() || rel == "." || !rel.contains('/') {
        return true;
    }
    let name = rel.rsplit('/').next().unwrap_or("").to_lowercase();
    matches!(name.as_str(), "recentclips" | "sentryclips" | "savedclips" | "teslacam" | "teslausb")
}

/// rmdir the folders left empty under root, deepest first, never recursively.
pub fn remove_empty_dirs(root: &Path, rels: &[String], keep: &dyn Fn(&str) -> bool) {
    let mut dirs: Vec<String> = Vec::new();
    for rel in rels {
        let mut d = dirname(rel);
        while !d.is_empty() && d != "." && !keep(d) {
            if !dirs.iter().any(|x| x == d) {
                dirs.push(d.to_string());
            }
            d = dirname(d);
        }
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.split('/').count()));
    for d in dirs {
        let Ok(abs) = safe_join(root, &d) else { continue };
        let Ok(list) = std::fs::read_dir(&abs) else { continue };
        let names: Vec<String> = list.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        if !names.is_empty() && names.iter().all(|n| is_junk(n)) {
            for n in &names {
                let _ = safe_fs::unlink_inside(root, &abs.join(n));
            }
        }
        let _ = safe_fs::rmdir_inside(root, &abs);
    }
}

/// An error as Node's message says it ("ENOENT: no such file or directory, rename 'a' -> 'b'").
fn io_message(e: &std::io::Error, call: &str, a: &Path, b: Option<&Path>) -> String {
    match e.raw_os_error() {
        Some(n) => {
            let text = std::io::Error::from_raw_os_error(n).to_string();
            let text = text.split(" (os error").next().unwrap_or(&text).to_lowercase();
            match b {
                Some(b) => format!("{}: {text}, {call} '{}' -> '{}'", errno_name(n), a.display(), b.display()),
                None => format!("{}: {text}, {call} '{}'", errno_name(n), a.display()),
            }
        }
        None => e.to_string(),
    }
}

fn skip_words(reason: &str) -> Option<&'static str> {
    match reason {
        "protected" => Some("protected"),
        "converting" => Some("being converted right now"),
        "missing" => Some("a file is no longer there (refresh the inventory)"),
        "error" => Some("could not be moved"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skip {
    pub id: String,
    pub reason: &'static str,
    pub message: Option<String>,
}

/// skipWhy: "3 protected, 1 could not be moved (EACCES: ...)"
pub fn skip_why(skipped: &[Skip]) -> String {
    let mut by: Vec<(&str, usize, Option<String>)> = Vec::new();
    for s in skipped {
        let k = if skip_words(s.reason).is_some() { s.reason } else { "error" };
        match by.iter_mut().find(|b| b.0 == k) {
            Some(b) => b.1 += 1,
            None => by.push((k, 1, s.message.clone())),
        }
    }
    by.iter()
        .map(|(k, n, m)| {
            let extra = match (k, m) {
                (&"error", Some(m)) if !m.is_empty() => format!(" ({})", super::js::slice16(m, 160)),
                _ => String::new(),
            };
            format!("{n} {}{extra}", skip_words(k).unwrap())
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trashed {
    pub moved: Vec<String>,
    /// the bin item each of `moved` became: what Undo puts back (two recordings can have one label)
    pub item_ids: Vec<String>,
    pub partial: Vec<Value>,
    pub stopped: Option<String>,
    pub skipped: Vec<Skip>,
    pub bytes: u64,
}

impl Trashed {
    pub fn json(&self) -> Value {
        json!({
            "moved": self.moved, "itemIds": self.item_ids, "items": self.item_ids, "partial": self.partial, "stopped":self.stopped,
            "skipped": self.skipped.iter().map(|s| {
                let mut v = json!({ "id": s.id, "reason": s.reason });
                if let Some(m) = &s.message { v["message"] = json!(m); }
                v
            }).collect::<Vec<_>>(),
            "bytes": self.bytes
        })
    }
}

/// Run `f` holding the vehicle's lock (shared by protect and trash).
pub fn with_lock<T>(app: &App, vid: &str, f: impl FnOnce() -> T) -> T {
    let lock = app.footage.bin_lock(vid);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Protect or unprotect files, never in the middle of moving one of their recordings.
/// (Waits for a converter replacing one of the vehicle's originals right now to finish.)
pub fn set_protected(app: &App, vid: &str, rels: &[String], on: bool) -> Res<()> {
    let gate = app.footage.protect_gate(vid);
    let _gate = gate.write().unwrap_or_else(|e| e.into_inner());
    Ok(with_lock(app, vid, || app.core.db().set_protected(vid, rels, on))?)
}

/// recycleBin.js rootOf: the vehicle and its folder, refused while its share is not writable.
fn root_of(app: &App, vid: &str) -> Res<(Vehicle, PathBuf)> {
    let v = app.vehicles.try_get(vid)?.ok_or_else(|| Fail::new(404, "No such vehicle."))?;
    if let Some(s) = app.vehicles.share(vid).filter(|s| !s.is_writable()) {
        // (full only: what is in the bin can still be deleted)
        return Err(Fail::new(503, if s.can_delete() {
            format!("{}: the disk or share is full. Empty the Recycle Bin or free some space on it first.", v.name)
        } else {
            format!("{}: the share is not writable right now.", v.name)
        }));
    }
    let root = v.root.clone();
    Ok((v, root))
}

/// root_of for deleting from the bin: a full disk does not refuse it, it needs no free space.
fn root_to_delete(app: &App, vid: &str) -> Res<(Vehicle, PathBuf)> {
    let v = app.vehicles.try_get(vid)?.ok_or_else(|| Fail::new(404, "No such vehicle."))?;
    if app.vehicles.share(vid).is_some_and(|s| !s.can_delete()) {
        return Err(Fail::new(503, format!("{}: the share is not writable right now.", v.name)));
    }
    let root = v.root.clone();
    Ok((v, root))
}

fn log(app: &App, level: Level, line: &str) {
    app.core.log("bin", level, line);
}

/// The setting that says in which Recycle Bin an item's files were last seen (`bin_place`).
fn seen_key(item_id: &str) -> String {
    format!("bin-seen:{item_id}")
}

/// Which Recycle Bin folder this is: the vehicle's footage source and the folder's own number.
/// None while there is none (a share not mounted, another folder).
fn bin_place(vehicle: &Vehicle, root: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let dir = safe_join(root, BIN_DIR).ok()?;
    let st = std::fs::symlink_metadata(dir).ok().filter(|m| m.is_dir())?;
    Some(format!("{}|{}", vehicle.source_key(), st.ino()))
}

/// The item's files are in the Recycle Bin `place` (not kept: noted at the next start).
fn note_seen(app: &App, item_id: &str, place: Option<&str>) {
    let Some(place) = place else { return };
    let (key, now) = (seen_key(item_id), json!(place));
    if app.core.db().get(&key).is_ok_and(|had| had.as_ref() != Some(&now)) {
        let _ = app.core.db().set(&key, &now);
    }
}

/// Take an item off the list, with the note of where its files were.
fn unlist(app: &App, item_id: &str) -> DbResult<()> {
    app.core.db().remove_bin_item(item_id)?;
    let _ = app.core.db().del(&seen_key(item_id));
    Ok(())
}

/// Whether there is no file at `p` for sure (one that cannot be looked at now may be there).
fn surely_gone(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_err_and(|e| matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory))
}

/// The file is at its own name again, whole.
fn is_back(root: &Path, f: &BinFile) -> bool {
    f.journal.as_ref().is_some_and(|j| j.proof.at_moved_name(root, &f.rel).is_ok())
        && journal::sole_landing(root, &f.rel).unwrap_or(false)
}

/// Why none of an item's files is in the Recycle Bin, when that is known for sure.
#[derive(PartialEq)]
enum Gone {
    /// every file is back at its own name: it was restored
    Back,
    /// they were in this very Recycle Bin and are not now: they were deleted from it
    Deleted,
}

/// An item whose files are gone while the list still has it (the server was stopped, or its
/// database put back, between the two). None: a file is there, or it cannot be told from a
/// folder or share that changed, where the files still are in the old one's bin.
fn gone(app: &App, vehicle: &Vehicle, root: &Path, item: &BinItem) -> Option<Gone> {
    // A claim, a disputed landing or a held copy still needs its journal.
    if item.files.is_empty() || !item.files.iter().all(|f| !f.pending && f.journal.as_ref().is_some_and(|j| {
        j.intent == Intent::Idle && !j.hold && j.location == Location::Bin
            // Only absence matters here. Rehashing present files would
            // re-read members already verified at the last checkpoint.
            && matches!(j.proof.inspect(root, &f.bin_rel, false), Ok(Seen::Absent))
    })) {
        return None;
    }
    if item.files.iter().all(|f| is_back(root, f)) {
        return Some(Gone::Back);
    }
    if !item.files.iter().all(|f| safe_join(root, &f.rel).is_ok_and(|p| surely_gone(&p))) {
        return None;
    }
    let here = json!(bin_place(vehicle, root)?);
    (app.core.db().get(&seen_key(&item.id)).ok().flatten() == Some(here)).then_some(Gone::Deleted)
}

fn item_id() -> String {
    format!("{}-{}", crate::media::base36(super::js::now() as u64), super::random_hex(4))
}

fn prune_bin(root: &Path, files: &[BinFile]) {
    let mut dirs = Vec::new();
    for f in files {
        let mut dir = dirname(&f.bin_rel);
        while dir.starts_with(&format!("{BIN_DIR}/")) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
            dir = dirname(dir);
        }
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for dir in dirs {
        let _ = safe_fs::rmdir_inside(root, &root.join(dir));
    }
}

fn issue(e: &io::Error, operation: &str, path: &Path) -> String {
    let relative;
    let display = if let Ok(tail) = path.strip_prefix("/proc/self/fd") {
        relative = tail.components().skip(1).collect::<PathBuf>();
        &relative
    } else {
        path
    };
    if safe_fs::is_escape(e) {
        return format!("Refusing to follow a link out of the share: cannot {operation} at {} (ELINKESCAPE).", display.display());
    }
    let message = io_message(e, operation, display, None);
    match e.raw_os_error() {
        Some(libc::EPERM | libc::EACCES | libc::EROFS) => {
            format!("{message}. Check write and delete permission on this folder. See How to fix in the Encoder.")
        }
        Some(libc::EBUSY | libc::ETXTBSY) => format!("{message}. Close the reader and try again."),
        _ => message,
    }
}

fn plan_recording(
    root: &Path,
    storage: &str,
    id: &str,
    rec: &super::inventory::Recording,
    inv: &crate::app::VehicleState,
    part: Option<&HashSet<String>>,
) -> io::Result<Vec<BinFile>> {
    let mut files = Vec::new();
    for (rel, _) in rec.files() {
        if part.is_some_and(|p| !p.contains(rel)) { continue; }
        let proof = inv
            .file_list
            .get(rel)
            .and_then(|f| f.identity.as_deref()).filter(|p| p.scan_identity())
            .ok_or_else(|| io::Error::other(format!("Refresh Footage to verify {rel} before moving it.")))?;
        proof.require(root, rel, false).map_err(|e| io::Error::new(e.kind(), issue(&e, "check recording", &root.join(rel))))?;
        files.push(BinFile {
            journal: Some(Member::planned(storage, rel, proof.clone())),
            rel: rel.to_string(),
            bin_rel: format!("{BIN_DIR}/{id}/{rel}.binned"),
            size: proof.size,
            pending: true,
            conflict: false,
        });
    }
    check_event(root, rec, &files)?;
    Ok(files)
}

fn check_event(root: &Path, rec: &super::inventory::Recording, files: &[BinFile]) -> io::Result<()> {
    if rec.event_id.is_none() {
        return Ok(());
    }
    let changed = || io::Error::other(format!("The files in {} changed since the scan.", rec.folder));
    let mut expected = HashSet::new();
    let mut landed = HashSet::new();
    for file in files {
        match file.location() {
            Location::Footage | Location::Both => { expected.insert(file.rel.as_str()); }
            Location::Bin => { landed.insert(file.rel.as_str()); }
            Location::Unknown | Location::Deleted => return Err(changed()),
        }
    }
    let dir = safe_fs::open_dir_inside(root, &root.join(&rec.folder), false)?;
    let listed = std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))?;
    let mut names = HashSet::new();
    for ent in listed {
        let ent = ent?;
        let name = ent.file_name().into_string().map_err(|_| io::Error::other("An event member has an unreadable name."))?;
        let rel = format!("{}/{name}", rec.folder);
        if landed.contains(rel.as_str()) {
            // A stale directory entry for our own move is harmless only if a
            // fresh no-follow lookup in this pinned directory proves it absent.
            match std::fs::symlink_metadata(ent.path()) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
                Ok(_) => return Err(changed()),
            }
        }
        if !super::is_converter_artifact(&name) && super::classify(&rel).is_some() && ent.file_type()?.is_file() {
            names.insert(rel);
        }
    }
    if names.len() != expected.len() || expected.iter().any(|rel| !names.contains(*rel)) {
        return Err(changed());
    }
    Ok(())
}

fn checkpoint(app: &App, item: &BinItem) -> DbResult<()> {
    app.core.db().update_bin_files(&item.id, &item.files, item.bin_bytes())?;
    // A partial restore or a recovered folder can change the days under the same ID.
    if let Some(days) = app.footage.bin_days.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&item.vehicle_id) {
        days.remove(&item.id);
    }
    Ok(())
}

fn locate(root: &Path, f: &BinFile, origin: &str) -> Location {
    let Some(j) = &f.journal else { return Location::Unknown };
    match (j.proof.inspect(root, origin, true), j.proof.inspect(root, &f.bin_rel, true)) {
        (Ok(Seen::Match), Ok(Seen::Absent)) => Location::Footage,
        (Ok(Seen::Match), Ok(Seen::Match)) => Location::Both,
        (Ok(Seen::Absent | Seen::Other), Ok(Seen::Match)) => Location::Bin,
        _ => Location::Unknown,
    }
}

fn move_member(root: &Path, f: &mut BinFile, private: Option<&PrivateItem>) -> Result<(), (String, bool)> {
    let j = f.journal.as_mut().expect("planned member");
    let from = root.join(&j.origin);
    let to = root.join(&f.bin_rel);
    let bin_parent = to.parent().unwrap();
    let moved = if let Some(item) = private {
        let dest = item.destination(root, &f.bin_rel).map_err(|e| (issue(&e, "prepare bin member", &to), true))?;
        j.proof.move_into(root, &j.origin, &dest)
            .and_then(|_| item.check(root).and_then(|_| j.proof.require(root, &f.bin_rel, false)).map_err(journal::unconfirmed))
    } else {
        safe_fs::mkdirp_inside(root, bin_parent).map_err(|e| (issue(&e, "create bin folder", bin_parent), true))?;
        j.proof.move_to(root, &j.origin, &f.bin_rel)
    };
    moved.map_err(|e| {
        if journal::is_unconfirmed(&e) {
            j.hold_unconfirmed();
            return (issue(&e, "verify bin landing", &to), false);
        }
        if e.raw_os_error() == Some(libc::ESTALE) {
            return (issue(&e, "verify recording move", &from), false);
        }
        let parent = from.parent().unwrap();
        let bin_denied = safe_fs::writable_dir(root, bin_parent).is_err();
        let ambiguous =
            matches!(e.raw_os_error(), Some(libc::EACCES | libc::EPERM | libc::EROFS)) && safe_fs::writable_dir(root, parent).is_ok();
        let op = if bin_denied { "publish to bin folder" } else { "move from footage folder" };
        (issue(&e, op, if bin_denied { bin_parent } else { parent }), bin_denied || ambiguous)
    })
}

/// A stop after rollback publishes the Footage link must never look like a
/// forward move. Save the reverse direction before changing any member name.
fn rollback(app: &App, root: &Path, record: &mut BinItem) -> DbResult<()> {
    for f in &mut record.files {
        let j = f.journal.as_mut().unwrap();
        if j.intent != Intent::Inspect {
            j.intent = Intent::Restore { to: j.origin.clone() };
        }
        j.hold = true;
        f.pending = false;
    }
    checkpoint(app, record)?;
    put_back(root, &mut record.files);
    Ok(())
}

fn put_back(root: &Path, files: &mut [BinFile]) {
    for f in files.iter_mut().rev() {
        if matches!(f.journal.as_ref().unwrap().intent, Intent::Inspect) {
            f.pending = false;
            continue;
        }
        let origin = f.journal.as_ref().unwrap().origin.clone();
        if locate(root, f, &origin) == Location::Bin {
            let to = root.join(&origin);
            let result = safe_fs::mkdirp_inside(root, to.parent().unwrap())
                .and_then(|_| f.journal.as_mut().unwrap().proof.move_to(root, &f.bin_rel, &origin));
            if result.as_ref().is_err_and(journal::is_unconfirmed) {
                f.journal.as_mut().unwrap().hold_unconfirmed();
                f.pending = false;
                continue;
            }
        }
        let location = locate(root, f, &origin);
        let j = f.journal.as_mut().unwrap();
        j.location = location;
        j.intent = Intent::Idle;
        j.hold = true;
        f.pending = false;
    }
    prune_bin(root, files);
}

/// What a move to the bin needs before it starts: the vehicle, its folder (refused while its
/// share is not writable) and its scanned footage. A caller that answers before the move runs
/// asks this first, so a refusal reaches the user instead of only the log.
pub fn ready(app: &App, vid: &str) -> Res<(Vehicle, PathBuf, crate::app::VehicleState)> {
    let (vehicle, root) = root_of(app, vid)?;
    let inv = app.state_of(vid).filter(|s| s.scanned).ok_or_else(|| Fail::new(409, "Footage has not been scanned yet."))?;
    // (the recordings of the footage the vehicle had before are not paths in this one)
    if inv.root != vehicle.source_key() {
        return Err(Fail::new(409, "The footage folder changed and has not been scanned yet."));
    }
    if inv.error_count > 0 { return Err(Fail::new(503, "Part of the footage could not be read. Refresh Footage after checking the folder permissions.")); }
    Ok((vehicle, root, inv))
}

/// Move recordings to the bin. Protected or busy recordings are refused.
pub fn trash(app: &Arc<App>, vid: &str, ids: &[String], reason: &str) -> Res<Trashed> {
    trash_then(app, vid, ids, reason, |_| None)
}

/// `trash`, then `after` with what moved, before the Activity row is finished: what it
/// returns (the "also delete its CAN data" result) is kept on that row as `can`.
pub fn trash_then(app: &Arc<App>, vid: &str, ids: &[String], reason: &str, after: impl FnOnce(&Trashed) -> Option<Value>) -> Res<Trashed> {
    trash_parts(app, vid, ids, &HashMap::new(), reason, after)
}

/// `trash_then`, where only the files `parts` names of a recording move, when it has that
/// recording: one day of a drive that runs past midnight. What stays is a recording of its own.
pub fn trash_parts(app: &Arc<App>, vid: &str, ids: &[String], parts: &HashMap<String, HashSet<String>>, reason: &str, after: impl FnOnce(&Trashed) -> Option<Value>) -> Res<Trashed> {
    trash_run(app, vid, ids, parts, reason, None, after)
}

pub(super) fn trash_policy(app: &Arc<App>, vid: &str, ids: &[String], plan: &mut super::policies::MovePlan) -> Res<Trashed> {
    trash_run(app, vid, ids, &HashMap::new(), "policy", Some(plan), |_| None)
}

fn trash_run(
    app: &Arc<App>,
    vid: &str,
    ids: &[String],
    parts: &HashMap<String, HashSet<String>>,
    reason: &str,
    mut plan: Option<&mut super::policies::MovePlan>,
    after: impl FnOnce(&Trashed) -> Option<Value>,
) -> Res<Trashed> {
    let (vehicle, root, inv) = ready(app, vid)?;
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut recordings: Vec<_> = inv.recordings.iter().filter(|r| wanted.contains(r.id.as_str())).collect();
    if plan.is_some() {
        recordings.sort_by(|a, b| a.start_key.cmp(&b.start_key));
    }

    let mut result = Trashed::default();
    // (nothing moves without its Activity row: no made-up job id)
    let job = app
        .core
        .job_start(
            if reason == "policy" { "policy" } else { "trash" },
            Some(vid),
            &format!("Move {} recording(s) to the Recycle Bin", recordings.len()),
        )
        .map_err(Fail::internal)?;
    let real_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let mut gone: HashSet<String> = HashSet::new();
    // (manager.db failed: nothing more moves, and the run answers with the error)
    let mut db_failed: Option<DbError> = None;
    for rec in &recordings {
        if let Some(p) = plan.as_deref() {
            if result.bytes >= p.deficit && !p.required.contains(&rec.id) {
                continue;
            }
            if let Some(why) = p.refusal(&root, rec) {
                result.skipped.push(Skip { id: rec.id.clone(), reason: "error", message: Some(why) });
                continue;
            }
        }
        let before = result.skipped.len();
        let part = parts.get(&rec.id);
        let rels: Vec<String> = rec.files().map(|(r, _)| r.to_string()).filter(|r| part.map_or(true, |p| p.contains(r))).collect();
        // (a part by its own first clip, not by when its drive began)
        let start = match part {
            Some(_) => rels.iter().filter_map(|r| crate::footage::ts_from(super::inventory::basename(r))).min().map(|s| format!("{} {}", &s[..10], s[11..].replace('-', ":"))),
            None => rec.start.clone(),
        };
        with_lock(app, vid, || {
            if rels.is_empty() {
                result.skipped.push(Skip { id: rec.id.clone(), reason: "missing", message: None });
                return;
            }
            if let Some(p) = plan.as_deref() {
                match p.current(app, vid) {
                    Ok(true) => {}
                    Ok(false) => {
                        result.stopped = Some("The cleanup rule changed during this run.".into());
                        return;
                    }
                    Err(e) => {
                        result.stopped = Some(e.message);
                        return;
                    }
                }
            }
            // the footage source again: a vehicle moved to another while this ran has other files here
            let source = match app.vehicles.try_get(vid) {
                Ok(v) => v.map(|v| v.source_key()),
                Err(e) => {
                    db_failed = Some(e);
                    return;
                }
            };
            if source.as_deref() != Some(inv.root.as_str()) {
                result.skipped.push(Skip { id: rec.id.clone(), reason: "error", message: Some("the footage folder changed".into()) });
                return;
            }
            // protection is read again here: it may have been set after this run started
            let protected = match app.core.db().protected_set(vid) {
                Ok(p) => p,
                Err(e) => {
                    db_failed = Some(e);
                    return;
                }
            };
            // (of a part too: the whole drive is protected, or none of it)
            if rec.protected || rec.files().any(|(r, _)| protected.contains(r)) {
                result.skipped.push(Skip { id: rec.id.clone(), reason: "protected", message: None });
                return;
            }
            // only a clip a conversion is working on right now; a queued one may go
            let in_hand = app.core.busy_paths();
            if !in_hand.is_empty() && rels.iter().any(|r| in_hand.contains(&root.join(r)) || in_hand.contains(&real_root.join(r))) {
                result.skipped.push(Skip { id: rec.id.clone(), reason: "converting", message: None });
                return;
            }
            let tx = match app.core.bin_converter() {
                Ok(tx) => tx,
                Err(why) => {
                    result.skipped.push(Skip { id: rec.id.clone(), reason: "converting", message: Some(why) });
                    return;
                }
            };
            let paths: Vec<_> = rels.iter().map(|r| root.join(r).to_string_lossy().into_owned()).collect();
            let names: Vec<_> = paths.iter().map(String::as_str).collect();
            let _hold = match tx.as_ref().map(|tx| tx.try_hold(&names)) {
                Some(None) => {
                    result.skipped.push(Skip { id: rec.id.clone(), reason: "converting", message: None });
                    return;
                }
                held => held,
            };
            let id = item_id();
            let anchor = match journal::Root::open(&vehicle) {
                Ok(a) => a,
                Err(e) => {
                    result.stopped = Some(issue(&e, "open footage root", &vehicle.root));
                    return;
                }
            };
            let root = anchor.path.clone();
            // A split may already have withdrawn some scanned names. Find the
            // existing item before asking the whole recording to be in Footage.
            let previous = match app.core.db().bin_items_for_recording(vid, rec.category, start.as_deref()) {
                Ok(items) => items,
                Err(e) => {
                    db_failed = Some(e);
                    return;
                }
            };
            if let Some(item) = previous.iter().find(|item| item.files.iter().any(|f| {
                f.journal.as_ref().is_some_and(|j| {
                    j.storage == anchor.store && (f.pending || matches!(j.location, Location::Both | Location::Footage | Location::Unknown))
                        && rels.contains(&f.rel)
                        && !matches!(j.proof.interrupted_move().inspect(&root, &f.rel, false), Ok(Seen::Other | Seen::Absent))
                })
            })) {
                result.partial.push(json!({
                    "id": rec.id, "itemId": item.id, "locations": item.locations(),
                    "message": "A previous move still lists this recording in the Recycle Bin."
                }));
                return;
            }
            let planned = match plan_recording(&root, &anchor.store, &id, rec, &inv, part) {
                Ok(p) if !p.is_empty() => p,
                Ok(_) => return,
                Err(e) => {
                    result.skipped.push(Skip {
                        id: rec.id.clone(),
                        reason: if e.kind() == io::ErrorKind::NotFound { "missing" } else { "error" },
                        message: Some(e.to_string()),
                    });
                    return;
                }
            };
            let mut record = BinItem {
                id: id.clone(),
                vehicle_id: vid.to_string(),
                label: format!("{} {}", rec.category, start.as_deref().unwrap_or("")).trim().into(),
                category: rec.category.to_string(),
                start_at: start,
                bytes: planned.iter().map(|f| f.size).sum(),
                files: planned,
                trashed_at: super::js::now().trunc(),
                reason: reason.to_string(),
            };
            let private = match PrivateItem::prepare(&root, &id) {
                Ok(item) => item,
                Err(e) => {
                    let why = issue(&e, "create bin folder", &root.join(BIN_DIR));
                    result.skipped.push(Skip { id: rec.id.clone(), reason: "error", message: Some(why.clone()) });
                    result.stopped = Some(why);
                    return;
                }
            };
            if let Err(e) = app.core.db().add_bin_item(&record) {
                db_failed = Some(e);
                return;
            }
            let mut refusal = None;
            for i in 0..record.files.len() {
                if let Err(e) = move_member(&root, &mut record.files[i], private.as_ref()) {
                    refusal = Some(e);
                    break;
                }
                record.files[i].journal.as_mut().unwrap().location = Location::Bin;
                if i + 1 < record.files.len() {
                    if let Err(e) = checkpoint(app, &record) {
                        db_failed = Some(e);
                        break;
                    }
                }
                if let Err(e) = check_event(&root, rec, &record.files) {
                    refusal = Some((e.to_string(), false));
                    break;
                }
            }
            if let Some((why, stop)) = refusal {
                if let Err(e) = rollback(app, &root, &mut record) {
                    db_failed = Some(e);
                    return;
                }
                if record.files.iter().all(|f| f.location() == Location::Footage) {
                    if let Err(e) = app.core.db().remove_bin_item(&id) {
                        db_failed = Some(e);
                    }
                    result.skipped.push(Skip { id: rec.id.clone(), reason: "error", message: Some(why.clone()) });
                } else {
                    if let Err(e) = checkpoint(app, &record) {
                        db_failed = Some(e);
                    }
                    let counts = record.locations();
                    let message = format!(
                        "{} files in Footage, {} in the Recycle Bin, {} unconfirmed. {why}",
                        counts["footage"], counts["bin"], counts["unknown"]
                    );
                    result.partial.push(json!({"id":rec.id,"itemId":id,"locations":counts,"message":message}));
                    log(app, Level::Warn, &format!("Recycle Bin item {id}: {message}"));
                }
                if stop {
                    result.stopped = Some(why);
                }
            } else if db_failed.is_none() {
                for f in &mut record.files {
                    f.pending = false;
                    f.journal.as_mut().unwrap().intent = Intent::Idle;
                }
                if let Err(e) = checkpoint(app, &record) {
                    db_failed = Some(e);
                } else {
                    proof_worker::enqueue(app, &record);
                }
                result.moved.push(rec.id.clone());
                result.item_ids.push(id);
                result.bytes += record.bytes;
            }
            note_seen(app, &record.id, bin_place(&vehicle, &root).as_deref());
            let moved: Vec<_> = record.files.iter().filter(|f| f.location() == Location::Bin).map(|f| f.rel.clone()).collect();
            gone.extend(moved.iter().cloned());
            app.footage.scan_lock(vid).moved.lock().unwrap().extend(moved.into_iter().map(|r| (inv.root.clone(), r)));
            remove_empty_dirs(&root, &rels, &is_kept_dir);
        });
        if let Some(p) = plan.as_deref_mut() {
            p.tried(&root, rec, result.skipped.get(before).and_then(|s| s.message.as_deref()));
            if !result.partial.is_empty() {
                result.stopped = Some("A recording is split. Check the listed bin item.".into());
            }
        }
        if db_failed.is_some() || result.stopped.is_some() {
            break;
        }
    }
    // (rebuild_without leaves in a file restored while this ran)
    if !gone.is_empty() {
        app.rebuild_without(vid, &gone, &inv.root);
    }
    let failed =
        db_failed.is_some() || result.stopped.is_some() || !result.partial.is_empty() || result.skipped.iter().any(|s| s.reason == "error");
    let skipped = if result.skipped.is_empty() {
        String::new()
    } else {
        format!(", {} skipped: {}", result.skipped.len(), skip_why(&result.skipped))
    };
    let stopped =
        db_failed.as_ref().map(ToString::to_string).or(result.stopped.clone()).map(|e| format!(", stopped: {e}")).unwrap_or_default();
    let split = if result.partial.is_empty() {
        String::new()
    } else {
        format!(
            ", {} partial: {}",
            result.partial.len(),
            result.partial.iter().map(|x| format!("{} ({})", x["message"], x["itemId"])).collect::<Vec<_>>().join(", ")
        )
    };
    let mut out = result.json();
    let mut can_note = String::new();
    if db_failed.is_none() {
        if let Some(can) = after(&result) {
            can_note = match can.get("skip").and_then(Value::as_str) {
                Some(why) => format!(", CAN data not deleted: {why}"),
                None => format!(", CAN data: {} log(s) deleted", can.get("removed").and_then(Value::as_u64).unwrap_or(0)),
            };
            out["can"] = can;
        }
    }
    app.core.job_finish(
        job,
        if failed { "failed" } else { "done" },
        &format!("{} moved ({}){skipped}{split}{stopped}{can_note}", result.moved.len(), format_bytes(result.bytes as f64)),
        Some(out),
    );
    if !result.skipped.is_empty() {
        log(
            app,
            Level::Warn,
            &format!("{}: {} recording(s) not moved to the Recycle Bin: {}", vehicle.name, result.skipped.len(), skip_why(&result.skipped)),
        );
    }
    if let Some(e) = db_failed {
        return Err(Fail::internal(format!("the Recycle Bin run stopped after {} recording(s): {e}", result.moved.len())));
    }
    log(app, Level::Info, &format!("{}: {} recording(s) moved to the Recycle Bin ({reason})", vehicle.name, result.moved.len()));
    Ok(result)
}

/// The vehicle whose folder (its real path) holds `path`, the deepest one if several do,
/// and that real folder.
fn vehicle_holding(app: &App, path: &Path) -> Result<Option<(Vehicle, PathBuf)>, String> {
    let mut candidates = Vec::new();
    for v in app.vehicles.try_list().map_err(|e| e.to_string())? {
        match std::fs::canonicalize(&v.root) {
            Ok(root) if path.starts_with(&root) && path != root => candidates.push((v, root)),
            Err(e) if path.starts_with(&v.root) => return Err(issue(&e, "identify vehicle folder", &v.root)),
            _ => {}
        }
    }
    Ok(candidates.into_iter().max_by_key(|(_, root)| root.components().count()))
}

fn rel_below(real_root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(real_root).ok()?.to_str()?.to_string();
    (!rel.is_empty() && rel.split('/').all(|c| !c.is_empty() && c != "." && c != "..")).then_some(rel)
}

/// The Recycle Bin lists a file that was at `original` (a real path in a vehicle's folder).
pub fn holds_original(app: &App, original: &Path) -> Result<bool, String> {
    let Some((v, real_root)) = vehicle_holding(app, original)? else { return Ok(false) };
    let rel = rel_below(&real_root, original).ok_or("Cannot identify the clip's folder")?;
    let items = app.core.db().bin_items(Some(&v.id)).map_err(|e| e.to_string())?;
    if items.iter().any(|i| i.reason == "invalid-manifest") {
        return Err("A Recycle Bin manifest could not be read.".into());
    }
    Ok(items.iter().any(|i| i.files.iter().any(|f| f.rel == rel)))
}

/// The reason of an item that is an original the Encoder kept.
const ENCODER_BACKUP: &str = "encoder-backup";

/// The Encoder's leftover original (BACKUP-<name>, still the file dev:ino) beside its
/// converted copy <name>: into the Recycle Bin as the original of <name>, so Restore puts
/// it back as <name> (refused as a conflict while the converted copy is there) and
/// "empty after N days" frees its space. The same order as `trash`: the item is listed
/// with its file pending first, the file is moved without following a link and without
/// replacing anything, then checked; a mismatch puts it back. Ok(item id), or why not
/// (the file is then where it was).
pub fn adopt_original(
    app: &Arc<App>,
    backup: &Path,
    original: &Path,
    dev: u64,
    ino: u64,
    verified_pair: &dyn Fn() -> bool,
) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;
    let (vehicle, real_root) =
        vehicle_holding(app, backup)?.ok_or("this folder has no Recycle Bin (it is not a vehicle's footage folder)")?;
    if backup.parent() != original.parent() {
        return Err("the two names are not in one folder".into());
    }
    let rel = rel_below(&real_root, original).ok_or("the clip's name cannot be listed in the Recycle Bin")?;
    let (vehicle, _) = root_of(app, &vehicle.id).map_err(|f| f.message)?;
    let vid = vehicle.id.clone();
    with_lock(app, &vid, || {
        let in_hand = app.core.busy_paths();
        if in_hand.contains(original) || in_hand.contains(backup) {
            return Err("a conversion has the clip in hand".to_string());
        }
        let st = std::fs::symlink_metadata(backup).map_err(|e| io_message(&e, "lstat", backup, None))?;
        if !st.is_file() || st.dev() != dev || st.ino() != ino {
            return Err("it changed before it was moved".into());
        }
        let id = item_id();
        let bin_rel = format!("{BIN_DIR}/{id}/{rel}.binned");
        let name = original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let lower = rel.to_lowercase();
        let category = if lower.contains("sentryclips") {
            "Sentry"
        } else if lower.contains("savedclips") {
            "Saved"
        } else if lower.contains("recentclips") {
            "Recent"
        } else {
            "Other"
        };
        let origin = rel_below(&real_root, backup).ok_or("The backup is outside the vehicle folder")?;
        let anchor = journal::Root::open(&vehicle).map_err(|e| e.to_string())?;
        let real_root = &anchor.path;
        let store = &anchor.store;
        // The Encoder has validated this pair. Bind both current metadata versions
        // before rechecking the pair, then prove only the landed unstable member.
        let mounts = crate::converter::mount_place::Table::read();
        let unstable = journal::unstable_inodes(mounts.as_ref(), backup.parent().unwrap());
        let proof = Proof::from_stat(&st, unstable).map_err(|e| e.to_string())?;
        let copy_stat = std::fs::symlink_metadata(real_root.join(&rel)).map_err(|e| issue(&e, "check converted copy", original))?;
        let mut member = Member::planned(store, &origin, proof);
        member.companion = Some(Proof::from_stat(&copy_stat, unstable).map_err(|e| e.to_string())?);
        if !verified_pair() {
            return Err("The previously verified original or converted copy changed. Both are kept.".into());
        }
        let planned =
            BinFile { journal: Some(member), rel: rel.clone(), bin_rel: bin_rel.clone(), size: st.len(), pending: true, conflict: false };
        let mut record = BinItem {
            id: id.clone(),
            vehicle_id: vid.clone(),
            label: format!("Original of {name} (kept by the Encoder)"),
            category: category.into(),
            start_at: None,
            bytes: st.len(),
            files: vec![planned],
            trashed_at: super::js::now().trunc(),
            reason: ENCODER_BACKUP.into(),
        };
        let private = PrivateItem::prepare(real_root, &id).map_err(|e| e.to_string())?;
        app.core.db().add_bin_item(&record).map_err(|e| e.to_string())?;
        if let Err((why, _)) = move_member(&real_root, &mut record.files[0], private.as_ref()) {
            rollback(app, real_root, &mut record).map_err(|e| e.to_string())?;
            if record.files[0].location() == Location::Footage {
                app.core.db().remove_bin_item(&id).map_err(|e| e.to_string())?;
            } else {
                let saved = checkpoint(app, &record);
                app.core.announce("bin");
                saved.map_err(|e| e.to_string())?;
            }
            return Err(format!("{why}. Check the Recycle Bin (item {id})."));
        }
        let f = &mut record.files[0];
        f.pending = false;
        let j = f.journal.as_mut().unwrap();
        j.location = Location::Bin;
        j.intent = Intent::Idle;
        let saved = checkpoint(app, &record);
        app.core.announce("bin");
        saved.map_err(|e| format!("The original landed in item {id}, but its checkpoint failed: {e}"))?;
        proof_worker::enqueue(app, &record);
        log(
            app,
            Level::Info,
            &format!(
                "{}: the Encoder's original of {rel} moved to the Recycle Bin (item {id}); the clip itself is the converted copy",
                vehicle.name
            ),
        );
        note_seen(app, &id, bin_place(&vehicle, &real_root).as_deref());
        Ok(id)
    })
}

/// A readable thumbnail of a bin item, without needing write access: ("image" | "clip", path).
/// An error when manager.db could not be read.
pub fn thumbnail_source(app: &App, item_id: &str) -> Res<Option<(&'static str, PathBuf)>> {
    Ok(app.core.db().bin_item(item_id)?.and_then(|item| thumbnail_of(app, &item)))
}

fn thumbnail_of(app: &App, item: &BinItem) -> Option<(&'static str, PathBuf)> {
    let v = app.vehicle(&item.vehicle_id)?;
    let root = &v.root;
    let item_root = safe_join(root, &format!("{BIN_DIR}/{}", item.id)).ok()?;
    let real_item = std::fs::canonicalize(&item_root).ok()?;
    let real_root = std::fs::canonicalize(root).ok()?;
    let real_bin = std::fs::canonicalize(root.join(BIN_DIR)).ok()?;
    if !real_bin.starts_with(&real_root) || real_bin == real_root || !real_item.starts_with(&real_bin) || real_item == real_bin {
        return None;
    }
    let lower = |f: &BinFile| f.rel.to_lowercase();
    let thumbs = item.files.iter().filter(|f| lower(f) == "thumb.png" || lower(f).ends_with("/thumb.png"));
    let fronts = item.files.iter().filter(|f| lower(f).ends_with("-front.mp4"));
    // Tesla's picture when it shows nothing (thumbnails.rs): sent only when there is no clip
    let mut nothing = None;
    for f in thumbs.chain(fronts) {
        if f.pending || !f.bin_rel.starts_with(&format!("{BIN_DIR}/{}/", item.id)) {
            continue;
        }
        let Some(abs) = safe_join(root, &f.bin_rel).ok().and_then(|p| std::fs::canonicalize(p).ok()) else { continue };
        if !abs.starts_with(&real_item) || abs == real_item {
            continue;
        }
        // (an empty one, cut short by a power loss, shows nothing: the next is tried)
        if !std::fs::metadata(&abs).is_ok_and(|m| m.is_file() && m.len() > 0) {
            continue;
        }
        if !lower(f).ends_with("thumb.png") {
            return Some(("clip", abs));
        }
        if !app.thumbnails.is_empty(&abs) {
            return Some(("image", abs));
        }
        nothing = nothing.or(Some(("image", abs)));
    }
    nothing
}

/// The items, newest first. One whose date cannot be when it was moved here (the server's clock was
/// wrong then) says so as `dateWrong`, with what a cleanup counts its days from once it met it.
pub fn list(app: &App, vid: Option<&str>) -> Res<Vec<Value>> {
    list_with(app, vid, false)
}

/// `brief`: how many files each has and whether one's name is taken, instead of every path (a full
/// bin is many thousands of them, and the pages show only that).
pub fn list_with(app: &App, vid: Option<&str>, brief: bool) -> Res<Vec<Value>> {
    let mut policies = std::collections::HashMap::new();
    let now = super::js::now();
    let items = app.core.db().bin_items(vid)?;
    let mut met: HashMap<&str, Value> = HashMap::new();
    let mut out = Vec::with_capacity(items.len());
    for item in &items {
        let mut v = if brief { item.brief_json() } else { item.json() };
        if super::policies::wrong_date(item, now) {
            v["dateWrong"] = json!(true);
            if !met.contains_key(item.vehicle_id.as_str()) {
                met.insert(&item.vehicle_id, app.core.db().get(&super::policies::undated_key(&item.vehicle_id))?.unwrap_or(Value::Null));
            }
            if let Some(at) = met[item.vehicle_id.as_str()].get(&item.id).filter(|t| super::policies::met_in_time(t, item, now)) {
                v["countedFrom"] = at.clone();
            }
        }
        if !policies.contains_key(&item.vehicle_id) {
            policies.insert(item.vehicle_id.clone(), super::policies::get(app, &item.vehicle_id)?);
        }
        let policy = &policies[&item.vehicle_id];
        v["binDays"] = policy["binDays"].clone();
        v["scheduled"] = policy["enabled"].clone();
        out.push(v);
    }
    Ok(out)
}

pub fn bin_bytes(app: &App, vid: &str) -> DbResult<u64> {
    Ok(app.core.db().bin_totals(vid)?.1)
}

fn adoptable(name: &str) -> bool {
    let Some((a, b)) = name.split_once('-') else { return false };
    !a.is_empty()
        && a.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && b.len() == 8
        && b.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn not_in_bin() -> Fail {
    Fail::new(404, "Not in the Recycle Bin.")
}

fn still_moving() -> Fail {
    Fail::new(409, "This item is still being moved to the Recycle Bin.")
}

/// Whether none of the item's files (nor its folder) is in this folder's Recycle Bin: the
/// vehicle's folder or share changed since, most likely, and the files are in the old one's.
fn none_here(root: &Path, item: &BinItem) -> Res<bool> {
    let dir = root.join(BIN_DIR).join(&item.id);
    match safe_fs::open_dir_inside(root, &dir, false) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(Fail::new(503, issue(&e, "access bin folder", &dir))),
    }
}

fn not_here(vehicle: &str) -> Fail {
    // (the pages know it by these words: web/footageDays.js, "Remove from the list")
    Fail::new(409, format!("This item's files are not in the Recycle Bin of {vehicle}'s current folder (was its folder or share changed?). It stays listed; set the folder back to reach them."))
}

// An Encoder backup is a second copy. Its recording is still in Footage.
fn note_deleted(app: &App, item: &BinItem, rels: &[String]) -> DbResult<()> {
    if item.reason != ENCODER_BACKUP {
        let now = super::js::now();
        super::deleted_clips::add(app.core.db(), &item.vehicle_id, rels, now)?;
        super::deleted_clips::note_days(app.core.db(), &item.vehicle_id, rels, now)?;
    }
    Ok(())
}

/// The days with footage that was deleted here or is in the Recycle Bin, oldest first (the newest
/// deleted_clips::MAX_DAYS). Each item's file list is read once: every look at the days asks.
pub fn removed_days(app: &App, vid: &str) -> Res<Vec<String>> {
    let db = app.core.db();
    let mut all = super::deleted_clips::days(db, vid, super::js::now())?;
    let listed = db.bin_ids(vid)?;
    let mut kept = app.footage.bin_days.lock().unwrap_or_else(|e| e.into_inner());
    let mine = kept.entry(vid.to_string()).or_default();
    let ids: HashSet<&str> = listed.iter().map(String::as_str).collect();
    mine.retain(|id, _| ids.contains(id.as_str()));
    for id in &listed {
        if !mine.contains_key(id) {
            let item = db.bin_item(id)?.filter(|i| i.reason != ENCODER_BACKUP);
            let days: BTreeSet<String> = item.iter().flat_map(|i| &i.files).filter(|f| !matches!(f.location(), Location::Footage | Location::Both)).filter_map(|f| super::deleted_clips::clip_day(&f.rel)).map(String::from).collect();
            mine.insert(id.clone(), days);
        }
        all.extend(mine[id].iter().cloned());
    }
    Ok(super::deleted_clips::newest(all).into_iter().collect())
}

/// Take an item off the list whose files are for sure not in this vehicle's Recycle Bin. No file is
/// touched, and nothing is noted as deleted: in the folder or share they were in they stay, and a
/// vehicle set back to it lists them again (`reconcile`). Refused while any file is here, or when
/// that cannot be told.
pub fn take_off_list(app: &App, item_id: &str) -> Res<()> {
    let item = app.core.db().bin_item(item_id)?.ok_or_else(not_in_bin)?;
    with_lock(app, &item.vehicle_id, || {
        let item = app.core.db().bin_item(item_id)?.ok_or_else(not_in_bin)?;
        if item.files.iter().any(|f| f.pending || f.journal.as_ref().is_some_and(|j| j.intent != Intent::Idle || j.hold)) {
            return Err(still_moving());
        }
        let (_, root) = root_to_delete(app, &item.vehicle_id)?;
        let dir_gone = safe_join(&root, &format!("{BIN_DIR}/{item_id}")).is_ok_and(|d| surely_gone(&d));
        if !dir_gone || !item.files.iter().all(|f| safe_join(&root, &f.bin_rel).is_ok_and(|p| surely_gone(&p))) {
            return Err(Fail::new(409, "Files of this item are in the Recycle Bin, or could not be looked for right now, so it stays on the list."));
        }
        Ok(unlist(app, item_id)?)
    })
}

/// Delete one item and report the completed file checks.
pub(super) fn delete_receipt(app: &App, id: &str) -> Res<Value> {
    let out = actions::delete_report(app, id)?;
    let mut receipt = json!({"bytes":out.bytes,"verification":out.verification});
    if out.reader_held > 0 { receipt["readerHeld"] = json!(out.reader_held); }
    Ok(receipt)
}

/// Empty exactly the confirmed items and report the completed file checks.
pub fn empty(app: &App, vid: Option<&str>, ids: &[String]) -> Res<Value> {
    let confirmed: HashSet<_> = ids.iter().collect();
    let items: Vec<_> = app.core.db().bin_items(vid)?.into_iter().filter(|i| confirmed.contains(&i.id)).collect();
    if items.len() != confirmed.len() {
        return Err(Fail::new(409, "The confirmed selection changed. Refresh the Recycle Bin."));
    }
    let job = app.core.job_start("empty-bin", vid, &format!("Empty the Recycle Bin ({} item(s))", items.len())).map_err(Fail::internal)?;
    let mut bytes = 0;
    let mut verification = actions::Verification::default();
    let mut reader_held = 0;
    let mut failed = 0;
    let mut deleted = 0;
    let mut error = None;
    // (manager.db failed: what is left stays in the bin, files and list alike)
    let mut stopped = None;
    for item in &items {
        // Check the current row under the lock for the confirmed vehicle.
        match with_lock(app, &item.vehicle_id, || actions::delete_locked(app, &item.vehicle_id, &item.id, false)) {
            Ok((out, kept)) => {
                bytes += out.bytes;
                verification.metadata += out.verification.metadata;
                verification.sha256 += out.verification.sha256;
                reader_held += out.reader_held;
                if let Err(e) = kept {
                    stopped = Some(e);
                    break;
                }
                deleted += 1;
            }
            Err(e) => {
                failed += 1;
                log(app, Level::Warn, &format!("Could not delete {}: {}", item.label, e.message));
                error = Some(e);
                break;
            }
        }
    }
    let detail = format!(
        "{} removed{}{}",
        format_bytes(bytes as f64),
        if failed > 0 { format!(", {failed} failed") } else { String::new() },
        stopped.as_ref().map(|e| format!(", stopped: {e}")).unwrap_or_default()
    );
    app.core.job_finish(job, if failed > 0 || stopped.is_some() { "failed" } else { "done" }, &detail, None);
    if let Some(e) = stopped {
        return Err(e.into());
    }
    if let Some(e) = error.as_ref().filter(|e| e.status == 0) {
        return Err(e.clone());
    }
    let mut receipt = json!({ "deleted": deleted, "failed": failed, "bytes": bytes, "verification": verification, "remaining":items.len()-deleted, "error":error.map(|e| e.message) });
    if reader_held > 0 { receipt["readerHeld"] = json!(reader_held); }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(format_bytes(12.0), "12 B");
        assert_eq!(format_bytes(1536.0), "1.5 KiB");
        assert_eq!(format_bytes(3.0 * 1024.0 * 1024.0 * 1024.0), "3.0 GiB");
        let s = |id: &str, reason: &'static str, m: Option<&str>| Skip { id: id.into(), reason, message: m.map(String::from) };
        assert_eq!(skip_why(&[s("a", "protected", None), s("b", "error", Some("EACCES: x")), s("c", "protected", None), s("d", "error", Some("other"))]), "2 protected, 2 could not be moved (EACCES: x)");
        assert!(is_kept_dir("TeslaCam") && is_kept_dir("a/SentryClips") && !is_kept_dir("TeslaCam/SentryClips/2025-01-01_10-00-00"));
        assert!(adoptable("m7x2k1-0a1b2c3d") && !adoptable("x-0A1B2C3D") && !adoptable("nope"));
    }

    #[test]
    fn a_file_that_cannot_be_put_back_stays_in_the_bin() {
        let root = std::env::temp_dir().join(format!("lean-bin-putback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let rels = ["TeslaCam/SentryClips/ev/a.mp4", "TeslaCam/SentryClips/ev/b.mp4", "TeslaCam/SentryClips/ev/c.mp4"];
        let mut files: Vec<BinFile> = rels.iter().map(|r| BinFile { journal: None, rel: r.to_string(), bin_rel: format!("{BIN_DIR}/it-1/{r}.binned"), size: 4, pending: false, conflict: false }).collect();
        // a and b moved (c failed); the event folder was removed meanwhile and a new file has a's name
        for f in &files[..2] {
            std::fs::create_dir_all(root.join(&f.bin_rel).parent().unwrap()).unwrap();
            std::fs::write(root.join(&f.bin_rel), f.rel.as_bytes()).unwrap();
        }
        std::fs::create_dir_all(root.join("TeslaCam/SentryClips/ev")).unwrap();
        std::fs::write(root.join(rels[0]), b"newcomer").unwrap();
        for f in &mut files[..2] {
            let st = std::fs::metadata(root.join(&f.bin_rel)).unwrap();
            f.journal = Some(Member::planned("store",&f.rel, Proof::from_stat(&st,false).unwrap()));
        }
        put_back(&root, &mut files[..2]);
        assert_eq!(files[0].location(), Location::Bin);
        assert_eq!(files[1].location(), Location::Footage);
        assert_eq!(std::fs::read(root.join(rels[0])).unwrap(), b"newcomer", "never over a file that has the name");
        assert_eq!(std::fs::read(root.join(&files[0].bin_rel)).unwrap(), rels[0].as_bytes(), "kept in the bin");
        assert_eq!(std::fs::read(root.join(rels[1])).unwrap(), rels[1].as_bytes(), "put back");
        assert!(!root.join(&files[1].bin_rel).exists());
        // every file back: the item's folders go
        std::fs::remove_file(root.join(rels[0])).unwrap();
        put_back(&root, &mut files[..2]);
        assert_eq!(files[0].location(), Location::Footage);
        assert_eq!(std::fs::read(root.join(rels[0])).unwrap(), rels[0].as_bytes());
        assert!(!root.join(BIN_DIR).join("it-1").exists() && root.join(BIN_DIR).is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_encoder_original_is_listed_under_its_clip_and_restores_once_the_copy_is_gone() {
        use std::os::unix::fs::MetadataExt;
        let c = crate::footage::testing::on_core("bin-orig");
        let car = std::fs::canonicalize(c.dir.join("footage/car")).unwrap();
        let ev = car.join("TeslaCam/SentryClips/2026-08-30_20-53-04");
        std::fs::create_dir_all(&ev).unwrap();
        let x = ev.join("2026-08-30_20-53-04-front.mp4");
        let backup = ev.join("BACKUP-2026-08-30_20-53-04-front.mp4");
        std::fs::write(&x, b"converted").unwrap();
        std::fs::write(&backup, b"original").unwrap();
        let st = std::fs::metadata(&backup).unwrap();
        // not the file that was checked: refused, nothing listed or moved
        let e = adopt_original(&c.app, &backup, &x, st.dev(), st.ino() + 1, &|| true).unwrap_err();
        assert_eq!(e, "it changed before it was moved");
        assert!(backup.exists() && c.app.core.db().bin_items(Some("car")).unwrap().is_empty());
        // outside every vehicle's folder: no Recycle Bin
        let elsewhere = c.dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let ew = std::fs::canonicalize(&elsewhere).unwrap();
        assert!(adopt_original(&c.app, &ew.join("BACKUP-a.mp4"), &ew.join("a.mp4"), 1, 1, &|| true).unwrap_err().contains("no Recycle Bin"));
        let told = || c.core.topics.lock().unwrap().iter().filter(|t| *t == "bin").count();
        let before = told();
        let id = adopt_original(&c.app, &backup, &x, st.dev(), st.ino(), &|| true).unwrap();
        assert!(!backup.exists());
        assert_eq!(told(), before + 1, "the open pages hear of it");
        let item = c.app.core.db().bin_item(&id).unwrap().unwrap();
        assert_eq!(item.reason, "encoder-backup");
        assert_eq!(item.label, "Original of 2026-08-30_20-53-04-front.mp4 (kept by the Encoder)");
        assert_eq!(item.category, "Sentry");
        assert_eq!(item.files.len(), 1);
        let f = &item.files[0];
        assert_eq!(f.rel, "TeslaCam/SentryClips/2026-08-30_20-53-04/2026-08-30_20-53-04-front.mp4");
        assert!(!f.pending && f.size == 8);
        assert_eq!(std::fs::metadata(car.join(&f.bin_rel)).unwrap().ino(), st.ino(), "the same file, moved");
        assert!(holds_original(&c.app, &x).unwrap() && !holds_original(&c.app, &ev.join("2026-08-30_20-53-04-back.mp4")).unwrap());
        // Restore: refused while the converted copy has the name, then the original back as the clip
        let report = restore(&c.app,&id).unwrap();
        assert_eq!([&report["restored"],&report["conflicts"],&report["remaining"],&report["failed"]],[&json!(0),&json!(1),&json!(1),&json!(0)]);
        assert_eq!(std::fs::read(&x).unwrap(), b"converted");
        std::fs::remove_file(&x).unwrap();
        let report = restore(&c.app,&id).unwrap();
        assert_eq!([&report["restored"],&report["conflicts"],&report["remaining"],&report["failed"]],[&json!(1),&json!(0),&json!(0),&json!(0)]);
        assert_eq!(std::fs::read(&x).unwrap(), b"original");
        assert!(c.app.core.db().bin_item(&id).unwrap().is_none());
        // and deleted for good
        std::fs::write(&backup, b"original two").unwrap();
        let st = std::fs::metadata(&backup).unwrap();
        let id = adopt_original(&c.app, &backup, &x, st.dev(), st.ino(), &|| true).unwrap();
        assert_eq!(delete_forever(&c.app, &id).unwrap(), 12);
        assert!(c.app.core.db().bin_item(&id).unwrap().is_none());
        assert_eq!(std::fs::read(&x).unwrap(), b"original", "the clip is untouched");
    }

    /// An item of one clip in the Recycle Bin: (its id, the clip's rel).
    fn binned(c: &crate::footage::testing::OnCore, clip: &str) -> (String, String) {
        let rel = format!("TeslaCam/RecentClips/{clip}-front.mp4");
        let file = c.dir.join("footage/car").join(&rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"clip").unwrap();
        // A scan started by the preceding Bin operation can predate this file.
        c.app.footage.scan_lock("car").restores.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let scanned = c.app.scan_fresh("car", false).unwrap();
        let ids: Vec<String> = scanned.recordings.iter().map(|r| r.id.clone()).collect();
        let moved = trash(&c.app, "car", &ids, "manual").unwrap();
        let id = c.app.core.db().bin_items(Some("car")).unwrap().into_iter()
            .find(|i| i.files.iter().any(|f| f.rel == rel))
            .unwrap_or_else(|| panic!("Missing {rel} after moving {ids:?}: {}", moved.json())).id;
        (id, rel)
    }

    #[test]
    fn an_item_whose_files_were_deleted_or_restored_already_comes_off_the_list() {
        let c = crate::footage::testing::on_core("bin-gone");
        let car = c.dir.join("footage/car");
        let listed = |id: &str| c.app.core.db().bin_item(id).unwrap().is_some();
        let rm = |id: &str| std::fs::remove_dir_all(car.join(BIN_DIR).join(id)).unwrap();
        // deleted, its row left: a restart drops it, or Delete does
        let (one, _) = binned(&c, "2020-01-01_08-00-00");
        rm(&one);
        assert_eq!(restore(&c.app, &one).unwrap_err().status, 409);
        assert!(listed(&one));
        assert_eq!(reconcile(&c.app, "car").unwrap(), (1, 0));
        assert!(!listed(&one) && bin_bytes(&c.app, "car").unwrap() == 0);
        assert_eq!(c.kept(&seen_key(&one)), None);
        let (two, _) = binned(&c, "2020-01-01_09-00-00");
        rm(&two);
        assert_eq!(delete_forever(&c.app, &two).unwrap(), 0);
        assert!(!listed(&two));
        // an item from before it was noted where its files are: kept, as it cannot be told
        let (old, rel) = binned(&c, "2020-01-01_10-00-00");
        c.app.core.db().del(&seen_key(&old)).unwrap();
        let held = c.dir.join("held");
        std::fs::rename(car.join(BIN_DIR).join(&old), &held).unwrap();
        assert_eq!(reconcile(&c.app, "car").unwrap(), (0, 0));
        assert_eq!(delete_forever(&c.app, &old).unwrap_err().status, 409);
        // its clip back at its name: restored, so off the list, and the clip stays
        std::fs::create_dir_all(car.join(&rel).parent().unwrap()).unwrap();
        std::fs::copy(held.join(format!("{rel}.binned")), car.join(&rel)).unwrap();
        // The same size (even the same bytes) alone cannot confirm a restore.
        assert_eq!(delete_forever(&c.app, &old).unwrap_err().status, 409);
        assert!(listed(&old));
        take_off_list(&c.app, &old).unwrap();
        assert!(!listed(&old));
        assert_eq!(std::fs::read(car.join(&rel)).unwrap(), b"clip");
        // a start notes where an older item's files are
        std::fs::remove_file(car.join(&rel)).unwrap();
        let (kept, _) = binned(&c, "2020-01-01_11-00-00");
        c.app.core.db().del(&seen_key(&kept)).unwrap();
        assert_eq!(reconcile(&c.app, "car").unwrap(), (0, 0));
        assert!(c.kept(&seen_key(&kept)).is_some());
        // a restore cut short after the files were back, before the list: restored
        let (cut, rel) = binned(&c, "2020-01-01_12-00-00");
        std::fs::rename(car.join(format!("{BIN_DIR}/{cut}/{rel}.binned")), car.join(&rel)).unwrap();
        let report = restore(&c.app, &cut).unwrap();
        for key in ["conflicts", "missing", "failed", "remaining"] { assert_eq!(report[key], 0); }
        assert_eq!(report["restored"], 1);
        assert!(!listed(&cut) && car.join(&rel).exists());
    }

    #[test]
    fn emptying_the_bin_deletes_only_the_items_the_question_named() {
        let c = crate::footage::testing::on_core("bin-asked");
        let who = crate::footage::ctx::Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let empty = |body: Value| match crate::footage::routes::handle(&c.app, &who, "POST", &["bin", "empty"], &HashMap::new(), Some(&body)).unwrap() {
            Ok(crate::footage::routes::Reply::Json(v)) => Ok(v),
            Ok(_) => panic!("not JSON"),
            Err(e) => Err(e.status),
        };
        let (one, _) = binned(&c, "2026-01-01_08-00-00");
        let (two, rel) = binned(&c, "2026-01-01_09-00-00");
        let listed = |id: &str| c.app.core.db().bin_item(id).unwrap().is_some();
        // nothing named, or no list at all where one is given: nothing goes
        let receipt = |n| json!({ "deleted": n, "failed": 0, "bytes": 4 * n, "remaining": 0, "error": null, "verification": {"metadata":n,"sha256":0} });
        assert_eq!(empty(json!({ "confirm": true, "ids": [] })).unwrap(), receipt(0));
        assert_eq!(empty(json!({ "confirm": true, "ids": null })), Err(400));
        assert_eq!(empty(json!({ "confirm": true, "ids": "x" })), Err(400));
        assert!(listed(&one) && listed(&two));
        // the second one came after the question
        assert_eq!(empty(json!({ "confirm": true, "vehicle": "car", "ids": [one, "gone-00000000"] })), Err(409));
        assert!(listed(&one) && listed(&two), "a stale selection must be confirmed again");
        assert_eq!(empty(json!({ "confirm": true, "vehicle": "car", "ids": [one] })).unwrap(), receipt(1));
        assert!(!listed(&one) && listed(&two));
        assert!(c.dir.join("footage/car").join(format!("{BIN_DIR}/{two}/{rel}.binned")).exists());
        // the vehicle asked for still counts
        let van = BinItem { id: "van-00000000".into(), vehicle_id: "van".into(), label: "v".into(), category: "Recent".into(), start_at: None, bytes: 1, files: vec![], trashed_at: 1.0, reason: "manual".into() };
        c.app.core.db().add_bin_item(&van).unwrap();
        assert_eq!(empty(json!({ "confirm": true, "vehicle": "car", "ids": ["van-00000000"] })), Err(409));
        assert!(listed("van-00000000"));
        c.app.core.db().remove_bin_item("van-00000000").unwrap();
        // This fork requires an explicit list even for the entire bin.
        assert_eq!(empty(json!({ "confirm": true })), Err(400));
        assert!(listed(&two));
        assert_eq!(empty(json!({ "confirm": true, "ids": [two] })).unwrap(), receipt(1));
        assert!(!listed(&two));
    }

    #[test]
    fn the_brief_list_has_the_count_and_the_taken_names_instead_of_every_path() {
        let c = crate::footage::testing::on_core("bin-brief");
        binned(&c, "2026-01-01_08-00-00");
        let file = |n: u32, conflict: bool| BinFile { rel: format!("TeslaCam/RecentClips/2028-01-01_08-0{n}-00-front.mp4"), bin_rel: format!("{BIN_DIR}/tkn-00000000/b{n}"), size: 1, pending: false, conflict, journal: None };
        // (moved here before its clip was recorded: the date is wrong, in both lists)
        let taken = BinItem { id: "tkn-00000000".into(), vehicle_id: "car".into(), label: "t".into(), category: "Recent".into(), start_at: None, bytes: 2, files: vec![file(0, false), file(1, true)], trashed_at: 1.0, reason: "manual".into() };
        c.app.core.db().add_bin_item(&taken).unwrap();
        let ask = |q: &[(&str, &str)]| {
            let who = crate::footage::ctx::Caller { user: None, client: "127.0.0.1".into(), admin_here: false, confirmed: false };
            let q: HashMap<String, String> = q.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            match crate::footage::routes::handle(&c.app, &who, "GET", &["bin"], &q, None).unwrap() {
                Ok(crate::footage::routes::Reply::Json(v)) => v["items"].as_array().unwrap().clone(),
                _ => panic!("not JSON"),
            }
        };
        let (full, brief) = (ask(&[]), ask(&[("brief", "1")]));
        assert_eq!((full.len(), brief.len()), (2, 2));
        for (f, b) in full.iter().zip(&brief) {
            let mut want = f.as_object().unwrap().clone();
            let files = want.remove("files").unwrap().as_array().unwrap().clone();
            want.insert("fileCount".into(), json!(files.len()));
            want.insert("conflict".into(), json!(files.iter().any(|x| x["conflict"] == true)));
            assert_eq!(b.as_object().unwrap(), &want);
        }
        let b = brief.iter().find(|b| b["id"] == "tkn-00000000").unwrap();
        assert_eq!((&b["fileCount"], &b["conflict"], &b["dateWrong"]), (&json!(2), &json!(true), &json!(true)));
        assert!(brief.iter().any(|b| b["conflict"] == json!(false) && b["fileCount"] == json!(1)));
    }

    #[test]
    fn items_restored_together_share_one_full_walk_that_began_after_them() {
        use std::sync::atomic::Ordering::SeqCst;
        let c = crate::footage::testing::on_core("bin-together");
        let items: Vec<(String, String)> = (1..=5).map(|d| binned(&c, &format!("2026-01-0{d}_08-00-00"))).collect();
        let lock = c.app.footage.scan_lock("car");
        let walks = || lock.done.load(SeqCst);
        let told = || c.core.topics.lock().unwrap().iter().filter(|t| *t == "inventory").count();
        for _ in 0..400 {
            if !c.app.jobs.busy("codecs:car") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        // a scan is running while all five are restored
        let running = lock.running.lock().unwrap();
        let (before, heard) = (walks(), told());
        for (id, _) in &items {
            assert_eq!(restore(&c.app, id).unwrap()["restored"], 1);
        }
        drop(running);
        for _ in 0..400 {
            if told() >= heard + 5 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(told() >= heard + 5, "each restore's scan is over");
        assert_eq!(walks(), before + 1, "one walk for the five");
        let st = c.app.state_of("car").unwrap();
        assert!(items.iter().all(|(_, rel)| st.file_list.contains_key(rel)), "all five are found");

        // one put back after the last walk began: walked again, once
        lock.restores.fetch_add(1, SeqCst);
        let before = walks();
        c.app.scan_fresh("car", false).unwrap();
        c.app.scan_fresh("car", false).unwrap();
        assert_eq!(walks(), before + 1);
        // a light scan after it is no answer: it may have skipped the folder
        lock.restores.fetch_add(1, SeqCst);
        let before = walks();
        c.app.scan_now("car", true).unwrap();
        c.app.scan_fresh("car", false).unwrap();
        assert_eq!(walks(), before + 2);
        // nor is one that failed
        let before = walks();
        *lock.failed.lock().unwrap() = Some((c.app.vehicle("car").unwrap().source_key(), Fail::new(503, "not this time")));
        c.app.scan_fresh("car", false).unwrap();
        assert_eq!(walks(), before + 1);
    }

    #[test]
    fn the_days_of_footage_in_the_bin_or_deleted_here_are_known() {
        let c = crate::footage::testing::on_core("bin-days");
        let days = || removed_days(&c.app, "car").unwrap();
        assert!(days().is_empty());
        let (one, _) = binned(&c, "2026-01-02_08-00-00");
        let (two, _) = binned(&c, "2026-01-01_09-00-00");
        binned(&c, "1970-01-01_00-01-00");
        assert_eq!(days(), ["2026-01-01", "2026-01-02"], "not the day of a clock that was not set");
        restore(&c.app, &two).unwrap();
        assert_eq!(days(), ["2026-01-02"]);
        delete_forever(&c.app, &one).unwrap();
        assert_eq!(days(), ["2026-01-02"], "deleted for good, however old the clip was");
        // an original the Encoder kept: the day's clip is still there
        let kept = BinItem { id: "enc-00000000".into(), vehicle_id: "car".into(), label: "o".into(), category: "Recent".into(), start_at: None, bytes: 1, files: vec![BinFile { rel: "TeslaCam/RecentClips/2026-01-05_08-00-00-front.mp4".into(), bin_rel: format!("{BIN_DIR}/enc-00000000/b"), size: 1, pending: false, conflict: false, journal: None }], trashed_at: 1.0, reason: ENCODER_BACKUP.into() };
        c.app.core.db().add_bin_item(&kept).unwrap();
        assert_eq!(days(), ["2026-01-02"]);
    }

    #[test]
    fn an_empty_thumb_png_in_the_bin_gives_the_clip_instead() {
        let c = crate::footage::testing::on_core("bin-thumb");
        let ev = c.dir.join("footage/car/TeslaCam/SentryClips/2020-01-01_08-00-00");
        std::fs::create_dir_all(&ev).unwrap();
        std::fs::write(ev.join("thumb.png"), b"").unwrap();
        std::fs::write(ev.join("2020-01-01_07-59-00-front.mp4"), b"clip").unwrap();
        c.app.scan_now("car", false).unwrap();
        let id = c.app.state_of("car").unwrap().recordings[0].id.clone();
        trash(&c.app, "car", &[id], "manual").unwrap();
        let item = c.app.core.db().bin_items(Some("car")).unwrap()[0].id.clone();
        let (kind, file) = thumbnail_source(&c.app, &item).unwrap().unwrap();
        assert!(kind == "clip" && file.to_string_lossy().ends_with("-front.mp4.binned"));
    }

    #[test]
    fn an_item_whose_files_are_not_in_this_folder_stays_listed_and_is_not_noted_deleted() {
        use std::os::unix::fs::MetadataExt;
        let c = crate::footage::testing::on_core("bin-elsewhere");
        let car = std::fs::canonicalize(c.dir.join("footage/car")).unwrap();
        let ev = car.join("TeslaCam/RecentClips");
        std::fs::create_dir_all(&ev).unwrap();
        let x = ev.join("2026-08-30_20-53-04-front.mp4");
        let backup = ev.join("BACKUP-2026-08-30_20-53-04-front.mp4");
        std::fs::write(&x, b"converted").unwrap();
        std::fs::write(&backup, b"original").unwrap();
        let st = std::fs::metadata(&backup).unwrap();
        let id = adopt_original(&c.app, &backup, &x, st.dev(), st.ino(), &|| true).unwrap();
        std::fs::remove_file(&x).unwrap();
        // the bin as it is in another folder now (the vehicle's folder changed, say)
        std::fs::rename(car.join(BIN_DIR), c.dir.join("old-bin")).unwrap();
        assert_eq!(restore(&c.app, &id).unwrap_err().status, 409);
        assert_eq!(delete_forever(&c.app, &id).unwrap_err().status, 409);
        assert!(c.app.core.db().bin_item(&id).unwrap().is_some(), "still listed");
        assert!(super::super::deleted_clips::list(c.app.core.db(), "car", super::super::js::now()).unwrap().is_empty(), "not noted as deleted for good");
        // taken off the list only when asked to, and not deleted: no file of it is here
        let item = c.app.core.db().bin_item(&id).unwrap().unwrap();
        let seen = c.kept(&seen_key(&id)).unwrap();
        take_off_list(&c.app, &id).unwrap();
        assert!(c.app.core.db().bin_item(&id).unwrap().is_none());
        assert!(super::super::deleted_clips::list(c.app.core.db(), "car", super::super::js::now()).unwrap().is_empty());
        c.app.core.db().add_bin_item(&item).unwrap();
        c.app.core.db().set(&seen_key(&id), &seen).unwrap();
        // (nor when another Recycle Bin is in this folder by now)
        std::fs::create_dir_all(car.join(BIN_DIR)).unwrap();
        assert_eq!(delete_forever(&c.app, &id).unwrap_err().status, 409);
        assert_eq!(reconcile(&c.app, "car").unwrap(), (0, 0));
        assert!(c.app.core.db().bin_item(&id).unwrap().is_some(), "still listed");
        std::fs::remove_dir(car.join(BIN_DIR)).unwrap();
        // back where it was: restored
        std::fs::rename(c.dir.join("old-bin"), car.join(BIN_DIR)).unwrap();
        assert_eq!(take_off_list(&c.app, &id).unwrap_err().status, 409, "its files are here");
        let report = restore(&c.app,&id).unwrap();
        assert_eq!([&report["restored"],&report["conflicts"],&report["remaining"],&report["failed"]],[&json!(1),&json!(0),&json!(0),&json!(0)]);
        assert_eq!(std::fs::read(&x).unwrap(), b"original");
    }
}
