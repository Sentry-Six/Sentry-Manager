//! The Recycle Bin (a port of server/recycleBin.js). "Move to trash" renames
//! a recording's files into <vehicle root>/.sentry-recycle-bin/<item>/<path>.binned,
//! a rename on the same share. Nothing here deletes on its own: files only
//! go when someone deletes them for good or empties the bin (or the policy's
//! "empty after N days" does).
//!
//! The same safety order as Node: the item is written to the database with
//! its files pending before the first file moves (a crash leaves a record
//! that `reconcile` settles); protection is read again under the vehicle's
//! lock right before a recording moves, and a clip a conversion has in hand
//! is refused; every folder is made and every file moved through safe_fs
//! (no symlink followed out of the share); whatever moved is put back when
//! one file fails, so a recording is never split.

use super::ctx::{Fail, Level, Res};
use super::mdb::{BinFile, BinItem, DbError, DbResult};
use super::safe_fs::{self, safe_join};
use super::share::errno_name;
use crate::app::{App, Vehicle};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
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

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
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
    pub skipped: Vec<Skip>,
    pub bytes: u64,
}

impl Trashed {
    pub fn json(&self) -> Value {
        json!({
            "moved": self.moved,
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
pub fn set_protected(app: &App, vid: &str, rels: &[String], on: bool) -> Res<()> {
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
    safe_join(root, &f.rel).is_ok_and(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() == f.size))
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
    if item.files.is_empty() || !item.files.iter().all(|f| safe_join(root, &f.bin_rel).is_ok_and(|p| surely_gone(&p))) {
        return None;
    }
    if item.files.iter().all(|f| is_back(root, f)) {
        return Some(Gone::Back);
    }
    let here = json!(bin_place(vehicle, root)?);
    (app.core.db().get(&seen_key(&item.id)).ok().flatten() == Some(here)).then_some(Gone::Deleted)
}

fn item_id() -> String {
    format!("{}-{}", crate::media::base36(super::js::now() as u64), super::random_hex(4))
}

/// Put the files a failed move took into a bin item back at their names, never over a file
/// that has the name now, then rmdir the item's folders left empty (never a file in them).
/// The files that could not go back, still in the bin (`pending` false).
fn put_back(root: &Path, planned: &[BinFile], moved: &[BinFile]) -> Vec<BinFile> {
    let mut stuck: Vec<BinFile> = moved
        .iter()
        .rev()
        .filter(|m| {
            let back = (|| -> std::io::Result<()> {
                let (from, to) = (safe_join(root, &m.bin_rel)?, safe_join(root, &m.rel)?);
                // (its folder removed meanwhile is made again)
                safe_fs::mkdirp_inside(root, to.parent().unwrap_or(root))?;
                safe_fs::rename_inside_noreplace(root, &from, &to)
            })();
            back.is_err()
        })
        .map(|m| BinFile { pending: false, ..m.clone() })
        .collect();
    stuck.reverse();
    let mut dirs: Vec<&str> = Vec::new();
    for f in planned {
        let mut d = dirname(&f.bin_rel);
        while d.starts_with(&format!("{BIN_DIR}/")) {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
            d = dirname(d);
        }
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.split('/').count()));
    for d in dirs {
        if let Ok(abs) = safe_join(root, d) {
            let _ = safe_fs::rmdir_inside(root, &abs);
        }
    }
    stuck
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
    let (vehicle, root, inv) = ready(app, vid)?;
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let recordings: Vec<_> = inv.recordings.iter().filter(|r| wanted.contains(r.id.as_str())).cloned().collect();
    let sizes: std::collections::HashMap<&str, u64> = inv.file_list.iter().map(|f| (f.rel.as_str(), f.size)).collect();
    let mut result = Trashed::default();
    // (nothing moves without its Activity row: no made-up job id)
    let job = app.core.job_start(if reason == "policy" { "policy" } else { "trash" }, Some(vid), &format!("Move {} recording(s) to the Recycle Bin", recordings.len())).map_err(Fail::internal)?;
    let real_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let mut gone: HashSet<String> = HashSet::new();
    // (manager.db failed: nothing more moves, and the run answers with the error)
    let mut db_failed: Option<DbError> = None;
    for rec in &recordings {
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
            let id = item_id();
            let planned: Vec<BinFile> = rels.iter().map(|rel| BinFile { rel: rel.clone(), bin_rel: format!("{BIN_DIR}/{id}/{rel}.binned"), size: sizes.get(rel.as_str()).copied().unwrap_or(0), pending: true, conflict: false }).collect();
            let label = format!("{} {}", rec.category, start.clone().unwrap_or_default()).trim().to_string();
            let record = BinItem {
                id: id.clone(), vehicle_id: vid.to_string(), label, category: rec.category.to_string(), start_at: start.clone(),
                bytes: planned.iter().map(|f| f.size).sum(), files: planned.clone(), trashed_at: super::js::now().trunc(), reason: reason.to_string(),
            };
            if let Err(e) = app.core.db().add_bin_item(&record) {
                db_failed = Some(e);
                return;
            }
            let mut moved: Vec<BinFile> = Vec::new();
            let step = |f: &BinFile, moved: &mut Vec<BinFile>| -> std::io::Result<()> {
                let from = safe_join(&root, &f.rel)?;
                let to = safe_join(&root, &f.bin_rel)?;
                safe_fs::mkdirp_inside(&root, to.parent().unwrap_or(&root))?;
                let size = match sizes.get(f.rel.as_str()) {
                    Some(s) => *s,
                    None => std::fs::symlink_metadata(&from).map_err(|e| std::io::Error::new(e.kind(), io_message(&e, "lstat", &from, None)))?.len(),
                };
                safe_fs::rename_inside(&root, &from, &to).map_err(|e| if safe_fs::is_escape(&e) { e } else { std::io::Error::new(e.kind(), io_message(&e, "rename", &from, Some(&to))) })?;
                moved.push(BinFile { rel: f.rel.clone(), bin_rel: f.bin_rel.clone(), size, pending: false, conflict: false });
                Ok(())
            };
            let failed = planned.iter().find_map(|f| step(f, &mut moved).err());
            if let Some(err) = failed {
                // put back whatever moved so a recording is never split
                let stuck = put_back(&root, &planned, &moved);
                if !stuck.is_empty() {
                    // (a file that could not go back stays in the bin, listed so it can be restored:
                    // never deleted)
                    let bytes = stuck.iter().map(|m| m.size).sum();
                    if let Err(e) = app.core.db().update_bin_files(&id, &stuck, bytes) {
                        db_failed = Some(e);
                    }
                    gone.extend(stuck.iter().map(|m| m.rel.clone()));
                    app.footage.scan_lock(vid).moved.lock().unwrap().extend(stuck.iter().map(|m| (inv.root.clone(), m.rel.clone())));
                    log(app, Level::Warn, &format!("{}: {} file(s) of a recording could not be put back after a failed move; they are in the Recycle Bin as item {id}: {}", vehicle.name, stuck.len(), stuck.iter().map(|m| m.rel.as_str()).collect::<Vec<_>>().join(", ")));
                    result.skipped.push(Skip { id: rec.id.clone(), reason: "error", message: Some(format!("{err}; {} file(s) could not be put back and are in the Recycle Bin", stuck.len())) });
                    return;
                }
                // (left listed, its files still to move: a restart's settling drops it)
                if let Err(e) = app.core.db().remove_bin_item(&id) {
                    db_failed = Some(e);
                }
                let missing = err.kind() == std::io::ErrorKind::NotFound;
                result.skipped.push(Skip { id: rec.id.clone(), reason: if missing { "missing" } else { "error" }, message: Some(err.to_string()) });
                return;
            }
            let bytes = moved.iter().map(|m| m.size).sum();
            // (the files moved either way; not kept, the item stays listed as still moving until a
            // restart's settling finds them in the bin)
            if let Err(e) = app.core.db().update_bin_files(&id, &moved, bytes) {
                db_failed = Some(e);
            }
            note_seen(app, &id, bin_place(&vehicle, &root).as_deref());
            gone.extend(moved.iter().map(|m| m.rel.clone()));
            // (a scan of this source walking now does not put them back)
            app.footage.scan_lock(vid).moved.lock().unwrap().extend(moved.iter().map(|m| (inv.root.clone(), m.rel.clone())));
            result.moved.push(rec.id.clone());
            result.bytes += bytes;
            remove_empty_dirs(&root, &rels, &is_kept_dir);
        });
        if db_failed.is_some() {
            break;
        }
    }
    // (rebuild_without leaves in a file restored while this ran)
    if !gone.is_empty() {
        app.rebuild_without(vid, &gone, &inv.root);
    }
    let failed = db_failed.is_some() || result.skipped.iter().any(|s| s.reason == "error");
    let skipped = if result.skipped.is_empty() { String::new() } else { format!(", {} skipped: {}", result.skipped.len(), skip_why(&result.skipped)) };
    let stopped = db_failed.as_ref().map(|e| format!(", stopped: {e}")).unwrap_or_default();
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
    app.core.job_finish(job, if failed { "failed" } else { "done" }, &format!("{} moved ({}){skipped}{stopped}{can_note}", result.moved.len(), format_bytes(result.bytes as f64)), Some(out));
    if !result.skipped.is_empty() {
        log(app, Level::Warn, &format!("{}: {} recording(s) not moved to the Recycle Bin: {}", vehicle.name, result.skipped.len(), skip_why(&result.skipped)));
    }
    if let Some(e) = db_failed {
        return Err(Fail::internal(format!("the Recycle Bin run stopped after {} recording(s): {e}", result.moved.len())));
    }
    log(app, Level::Info, &format!("{}: {} recording(s) moved to the Recycle Bin ({reason})", vehicle.name, result.moved.len()));
    Ok(result)
}

/// The vehicle whose folder (its real path) holds `path`, the deepest one if several do,
/// and that real folder.
fn vehicle_holding(app: &App, path: &Path) -> Option<(Vehicle, PathBuf)> {
    app.vehicles
        .list()
        .into_iter()
        .filter_map(|v| std::fs::canonicalize(&v.root).ok().map(|r| (v, r)))
        .filter(|(_, r)| path.starts_with(r) && path != r.as_path())
        .max_by_key(|(_, r)| r.components().count())
}

fn rel_below(real_root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(real_root).ok()?.to_str()?.to_string();
    (!rel.is_empty() && rel.split('/').all(|c| !c.is_empty() && c != "." && c != "..")).then_some(rel)
}

/// The Recycle Bin lists a file that was at `original` (a real path in a vehicle's folder).
pub fn holds_original(app: &App, original: &Path) -> bool {
    let Some((v, real_root)) = vehicle_holding(app, original) else { return false };
    let Some(rel) = rel_below(&real_root, original) else { return false };
    app.core.db().bin_items(Some(&v.id)).is_ok_and(|items| items.iter().any(|i| i.files.iter().any(|f| f.rel == rel)))
}

/// The Encoder's leftover original (BACKUP-<name>, still the file dev:ino) beside its
/// converted copy <name>: into the Recycle Bin as the original of <name>, so Restore puts
/// it back as <name> (refused as a conflict while the converted copy is there) and
/// "empty after N days" frees its space. The same order as `trash`: the item is listed
/// with its file pending first, the file is moved without following a link and without
/// replacing anything, then checked; a mismatch puts it back. Ok(item id), or why not
/// (the file is then where it was).
pub fn adopt_original(app: &App, backup: &Path, original: &Path, dev: u64, ino: u64) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;
    let (vehicle, real_root) = vehicle_holding(app, backup).ok_or("this folder has no Recycle Bin (it is not a vehicle's footage folder)")?;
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
        let category = if lower.contains("sentryclips") { "Sentry" } else if lower.contains("savedclips") { "Saved" } else if lower.contains("recentclips") { "Recent" } else { "Other" };
        let planned = BinFile { rel: rel.clone(), bin_rel: bin_rel.clone(), size: st.len(), pending: true, conflict: false };
        let record = BinItem {
            id: id.clone(), vehicle_id: vid.clone(), label: format!("Original of {name} (kept by the Encoder)"), category: category.into(), start_at: None,
            bytes: st.len(), files: vec![planned.clone()], trashed_at: super::js::now().trunc(), reason: "encoder-backup".into(),
        };
        app.core.db().add_bin_item(&record).map_err(|e| e.to_string())?;
        let to = real_root.join(&bin_rel);
        let undo = |why: String| -> Result<String, String> {
            if let Ok(dir) = safe_join(&real_root, &format!("{BIN_DIR}/{id}")) {
                let _ = safe_fs::rmrf_inside(&real_root, &dir);
            }
            let _ = app.core.db().remove_bin_item(&id);
            Err(why)
        };
        let moved = safe_fs::mkdirp_inside(&real_root, to.parent().unwrap_or(&real_root)).and_then(|_| safe_fs::rename_inside_noreplace(&real_root, backup, &to));
        if let Err(e) = moved {
            return undo(if safe_fs::is_escape(&e) { e.to_string() } else { io_message(&e, "rename", backup, Some(&to)) });
        }
        let landed = std::fs::symlink_metadata(&to);
        if !landed.as_ref().is_ok_and(|m| m.is_file() && m.dev() == dev && m.ino() == ino) {
            // (another file was there by then: back where it was, never over a name)
            if safe_fs::rename_inside_noreplace(&real_root, &to, backup).is_err() {
                let _ = app.core.db().update_bin_files(&id, &[BinFile { pending: false, ..planned }], st.len());
                return Err(format!("another file took its place while it moved; it is in the Recycle Bin as item {id}, check it by hand"));
            }
            return undo("another file took its place while it moved".into());
        }
        if let Err(e) = app.core.db().update_bin_files(&id, &[BinFile { pending: false, ..planned }], st.len()) {
            // (moved either way: a restart's settling lists it)
            log(app, Level::Warn, &format!("{}: the Encoder's original of {rel} is in the Recycle Bin (item {id}), its listing was not updated: {e}", vehicle.name));
        }
        note_seen(app, &id, bin_place(&vehicle, &real_root).as_deref());
        log(app, Level::Info, &format!("{}: the Encoder's original of {rel} moved to the Recycle Bin (item {id}); the clip itself is the converted copy", vehicle.name));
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
        return Some((if lower(f).ends_with("thumb.png") { "image" } else { "clip" }, abs));
    }
    None
}

/// The items, newest first. One whose date cannot be when it was moved here (the server's clock was
/// wrong then) says so as `dateWrong`, with what a cleanup counts its days from once it met it.
pub fn list(app: &App, vid: Option<&str>) -> Res<Vec<Value>> {
    let now = super::js::now();
    let items = app.core.db().bin_items(vid)?;
    let mut met: HashMap<&str, Value> = HashMap::new();
    let mut out = Vec::with_capacity(items.len());
    for item in &items {
        let mut v = item.json();
        if super::policies::wrong_date(item, now) {
            v["dateWrong"] = json!(true);
            if !met.contains_key(item.vehicle_id.as_str()) {
                met.insert(&item.vehicle_id, app.core.db().get(&super::policies::undated_key(&item.vehicle_id))?.unwrap_or(Value::Null));
            }
            if let Some(at) = met[item.vehicle_id.as_str()].get(&item.id).filter(|t| super::policies::met_in_time(t, item, now)) {
                v["countedFrom"] = at.clone();
            }
        }
        out.push(v);
    }
    Ok(out)
}

pub fn bin_bytes(app: &App, vid: &str) -> DbResult<u64> {
    Ok(app.core.db().bin_items(Some(vid))?.iter().map(|i| i.bytes).sum())
}

/// The binned files below an item's folder, and its folders (each after the ones in it). An error
/// when any part could not be read: what it holds is not known then, never "nothing".
fn walk_binned(root: &Path, rel_dir: &str, item_prefix: &str, out: &mut Vec<BinFile>, dirs: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let abs = safe_join(root, rel_dir)?;
    let mut entries = std::fs::read_dir(&abs)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = format!("{rel_dir}/{name}");
        let t = e.file_type()?;
        if t.is_dir() {
            walk_binned(root, &rel, item_prefix, out, dirs)?;
        } else if t.is_file() && name.ends_with(".binned") {
            let st = std::fs::symlink_metadata(safe_join(root, &rel)?)?;
            let orig = rel[item_prefix.len()..rel.len() - ".binned".len()].to_string();
            out.push(BinFile { rel: orig, bin_rel: rel.clone(), size: st.len(), pending: false, conflict: false });
        }
    }
    dirs.push(abs);
    Ok(())
}

/// A bin folder listed under a vehicle that was removed since (the same folder or share added
/// again under another name): its item and the clips that were protected there are this
/// vehicle's now. Whether it was; false when its vehicle is still there.
fn take_over(app: &App, vid: &str, item: &BinItem) -> DbResult<bool> {
    let db = app.core.db();
    if app.vehicles.try_list()?.iter().any(|v| v.id == item.vehicle_id) {
        return Ok(false);
    }
    // (protected first: a failure after it leaves more protected, never less)
    let kept: Vec<String> = db.protected_set(&item.vehicle_id)?.into_iter().collect();
    db.set_protected(vid, &kept, true)?;
    // (its folder is not listed between these two: if the second fails, the next settling lists it)
    db.remove_bin_item(&item.id)?;
    db.add_bin_item(&BinItem { vehicle_id: vid.to_string(), ..item.clone() })?;
    Ok(true)
}

fn adoptable(name: &str) -> bool {
    let Some((a, b)) = name.split_once('-') else { return false };
    !a.is_empty() && a.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) && b.len() == 8 && b.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// After a restart: finish items a crash interrupted (keep what moved, drop what did not),
/// drop those whose files were deleted or restored already, and list bin folders the database
/// does not know. (fixed, adopted)
pub fn reconcile(app: &App, vid: &str) -> Res<(usize, usize)> {
    let (vehicle, root) = root_of(app, vid)?;
    let db = app.core.db();
    with_lock(app, vid, || {
        let mut fixed = 0;
        let mut adopted = 0;
        let place = bin_place(&vehicle, &root);
        for item in db.bin_items(Some(vid))? {
            if !item.files.iter().any(|f| f.pending) {
                if let Some(why) = gone(app, &vehicle, &root, &item) {
                    unlist(app, &item.id)?;
                    log(app, Level::Info, &format!("Recycle Bin: {} taken off the list, its files were {} already", item.label, if why == Gone::Back { "restored" } else { "deleted" }));
                    fixed += 1;
                } else if item.files.iter().any(|f| safe_join(&root, &f.bin_rel).is_ok_and(|p| exists(&p))) {
                    note_seen(app, &item.id, place.as_deref());
                }
                continue;
            }
            // (a file that cannot be looked at now is not taken for one that did not move: later then)
            let unknown = item.files.iter().any(|f| safe_join(&root, &f.bin_rel).is_ok_and(|p| {
                std::fs::symlink_metadata(p).is_err_and(|e| !matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory))
            }));
            if unknown {
                continue;
            }
            let moved: Vec<BinFile> = item.files.iter().filter_map(|f| {
                let st = safe_join(&root, &f.bin_rel).ok().and_then(|p| std::fs::symlink_metadata(p).ok())?;
                st.is_file().then(|| BinFile { rel: f.rel.clone(), bin_rel: f.bin_rel.clone(), size: st.len(), pending: false, conflict: false })
            }).collect();
            if moved.is_empty() {
                db.remove_bin_item(&item.id)?;
            } else {
                db.update_bin_files(&item.id, &moved, moved.iter().map(|m| m.size).sum())?;
                note_seen(app, &item.id, place.as_deref());
            }
            fixed += 1;
        }
        // (a list that could not be read is not taken for an empty one: every folder would be adopted again)
        let known: HashSet<String> = db.bin_items(Some(vid))?.into_iter().map(|i| i.id).collect();
        let bin_root = safe_join(&root, BIN_DIR).unwrap_or_else(|_| root.join(BIN_DIR));
        let mut dirs: Vec<_> = std::fs::read_dir(&bin_root).map(|l| l.flatten().collect()).unwrap_or_default();
        dirs.sort_by_key(|e: &std::fs::DirEntry| e.file_name());
        for ent in dirs {
            let name = ent.file_name().to_string_lossy().into_owned();
            if !ent.file_type().is_ok_and(|t| t.is_dir()) || known.contains(&name) || !adoptable(&name) {
                continue;
            }
            // (one folder that fails never stops the others: it is tried again at the next settling)
            let listed = match db.bin_item(&name) {
                Ok(None) => Ok(None),
                Ok(Some(item)) => take_over(app, vid, &item).map(Some),
                Err(e) => Err(e),
            };
            match listed {
                Ok(None) => {}
                Ok(Some(taken)) => {
                    adopted += usize::from(taken);
                    continue;
                }
                Err(e) => {
                    log(app, Level::Warn, &format!("Recycle Bin: the item {name} of a removed vehicle was not listed here: {e}"));
                    continue;
                }
            }
            let (mut files, mut inner) = (Vec::new(), Vec::new());
            let prefix = format!("{BIN_DIR}/{name}/");
            if let Err(e) = walk_binned(&root, &format!("{BIN_DIR}/{name}"), &prefix, &mut files, &mut inner) {
                log(app, Level::Warn, &format!("Recycle Bin: the unlisted folder {name} could not be read and stays as it is: {e}"));
                continue;
            }
            if files.is_empty() {
                // (only empty folders go: rmdir refuses one with anything in it)
                for d in &inner {
                    let _ = safe_fs::rmdir_inside(&root, d);
                }
                continue;
            }
            let first = files[0].rel.to_lowercase();
            let category = if first.contains("sentryclips") { "Sentry" } else if first.contains("savedclips") { "Saved" } else if first.contains("recentclips") { "Recent" } else { "Other" };
            let added = db.add_bin_item(&BinItem {
                id: name.clone(), vehicle_id: vid.to_string(), label: format!("{category} (recovered after a restart)"), category: category.into(), start_at: None,
                bytes: files.iter().map(|f| f.size).sum(), files, trashed_at: super::js::now().trunc(), reason: "recovered".into(),
            });
            match added {
                Ok(()) => {
                    adopted += 1;
                    note_seen(app, &name, place.as_deref());
                }
                Err(e) => log(app, Level::Warn, &format!("Recycle Bin: the unlisted folder {name} was not listed: {e}")),
            }
        }
        if fixed > 0 || adopted > 0 {
            log(app, Level::Warn, &format!("Recycle Bin: settled {fixed} interrupted move(s), recovered {adopted} unlisted item(s)"));
        }
        Ok((fixed, adopted))
    })
}

fn not_in_bin() -> Fail {
    Fail::new(404, "Not in the Recycle Bin.")
}

fn still_moving() -> Fail {
    Fail::new(409, "This item is still being moved to the Recycle Bin.")
}

/// Whether none of the item's files (nor its folder) is in this folder's Recycle Bin: the
/// vehicle's folder or share changed since, most likely, and the files are in the old one's.
fn none_here(root: &Path, item: &BinItem) -> bool {
    let dir_here = safe_join(root, &format!("{BIN_DIR}/{}", item.id)).map_or(false, |d| exists(&d));
    !dir_here && !item.files.iter().any(|f| safe_join(root, &f.bin_rel).is_ok_and(|p| exists(&p)))
}

fn not_here(vehicle: &str) -> Fail {
    // (the pages know it by these words: web/footageDays.js, "Remove from the list")
    Fail::new(409, format!("This item's files are not in the Recycle Bin of {vehicle}'s current folder (was its folder or share changed?). It stays listed; set the folder back to reach them."))
}

fn deleted_already(vehicle: &str) -> Fail {
    Fail::new(409, format!("This item's files are no longer in the Recycle Bin of {vehicle}: they were deleted already, so they cannot be restored. Delete the item to take it off the list."))
}

/// Put an item back where it was; files whose spot is taken stay in the bin.
/// { restored, conflicts }; a full scan follows in the background.
pub fn restore(app: &Arc<App>, item_id: &str) -> Res<Value> {
    let item = app.core.db().bin_item(item_id)?.ok_or_else(not_in_bin)?;
    let vid = item.vehicle_id.clone();
    let (out, kept) = with_lock(app, &vid, || -> Res<(Value, DbResult<()>)> {
        let item = app.core.db().bin_item(item_id)?.ok_or_else(not_in_bin)?;
        if item.files.iter().any(|f| f.pending) {
            return Err(still_moving());
        }
        let (vehicle, root) = root_of(app, &item.vehicle_id)?;
        if !item.files.is_empty() && none_here(&root, &item) {
            match gone(app, &vehicle, &root, &item) {
                // (taken off the list below)
                Some(Gone::Back) => {}
                Some(Gone::Deleted) => return Err(deleted_already(&vehicle.name)),
                None => return Err(not_here(&vehicle.name)),
            }
        }
        let mut left: Vec<BinFile> = Vec::new();
        let mut missing = 0;
        let mut restored = 0;
        // (could not be moved back, a name taken aside: the first reason is told)
        let mut failed = 0;
        let mut error: Option<String> = None;
        let mut back: Vec<String> = Vec::new();
        for f in &item.files {
            let (Ok(from), Ok(to)) = (safe_join(&root, &f.bin_rel), safe_join(&root, &f.rel)) else {
                failed += 1;
                error.get_or_insert_with(|| format!("{} is not a name inside the vehicle's folder", f.rel));
                left.push(BinFile { conflict: false, ..f.clone() });
                continue;
            };
            // (a bin copy that is not there stays listed: it is not restored, nor forgotten)
            if !exists(&from) {
                // (a restore cut short put it back already)
                if surely_gone(&from) && is_back(&root, f) {
                    restored += 1;
                    back.push(f.rel.clone());
                    continue;
                }
                missing += 1;
                left.push(f.clone());
                continue;
            }
            if exists(&to) {
                left.push(BinFile { conflict: true, ..f.clone() });
                continue;
            }
            // following no symlink out of the share (safe_fs)
            let r = safe_fs::mkdirp_inside(&root, to.parent().unwrap_or(&root)).and_then(|_| safe_fs::rename_inside(&root, &from, &to));
            if let Err(e) = r {
                let why = if safe_fs::is_escape(&e) { e.to_string() } else { io_message(&e, "rename", &from, Some(&to)) };
                log(app, Level::Warn, &format!("Restore of {} refused: {why}", f.rel));
                failed += 1;
                error.get_or_insert(why);
                // (not a name taken: the file stays in the bin, to be restored again)
                left.push(BinFile { conflict: false, ..f.clone() });
                continue;
            }
            restored += 1;
            back.push(f.rel.clone());
        }
        // what cleanup moved (or would move again) is protected, still under the bin lock: else the
        // next cleanup takes it straight back, and later deletes it for good
        // (a policy that cannot be read may be one)
        let protect = !back.is_empty() && (item.reason == "policy" || super::policies::get(app, &item.vehicle_id).map_or(true, |p| super::policies::moves(&p)));
        let protected = if protect { app.core.db().set_protected(&item.vehicle_id, &back, true) } else { Ok(()) };
        // (the files are back either way: a list that was not updated is the answer once the rest is done)
        let kept = if left.is_empty() { unlist(app, item_id) } else { app.core.db().update_bin_files(item_id, &left, left.iter().map(|f| f.size).sum()) };
        let bin_rels: Vec<String> = item.files.iter().map(|f| f.bin_rel.clone()).collect();
        remove_empty_dirs(&root, &bin_rels, &|d| d == BIN_DIR || is_kept_dir(d));
        // (under the bin lock: a scan walking now does not leave them out as moved, and a scan that
        // walked before this restore is not taken as the answer by one that waited)
        let lock = app.footage.scan_lock(&item.vehicle_id);
        let source = vehicle.source_key();
        lock.moved.lock().unwrap().retain(|(s, r)| !(*s == source && back.contains(r)));
        lock.restores.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let taken = left.len() - missing - failed;
        let detail = format!(
            "{restored} file(s) restored{}{}{}",
            if taken == 0 { String::new() } else { format!(", {taken} could not (a file with that name exists)") },
            if missing == 0 { String::new() } else { format!(", {missing} not found in the Recycle Bin") },
            match &error {
                Some(e) if failed > 0 => format!(", {failed} could not be moved back: {e}"),
                _ => String::new(),
            }
        );
        // (the files are back either way: an Activity row that was not kept is only logged)
        match app.core.job_start("restore", Some(&item.vehicle_id), &format!("Restore {}", item.label)) {
            Ok(job) => app.core.job_finish(job, if left.is_empty() { "done" } else { "failed" }, &detail, None),
            Err(e) => log(app, Level::Warn, &format!("Restore of {} ({detail}): its Activity row was not kept: {e}", item.label)),
        }
        let mut out = json!({ "restored": restored, "conflicts": taken, "missing": missing, "failed": failed });
        if let Some(e) = error {
            out["error"] = json!(e);
        }
        if protect && protected.is_ok() {
            out["protected"] = json!(true);
        }
        Ok((out, kept.and(protected)))
    })?;
    // the files are back: a full scan (as inventory.scan(id)), in the background, that walks after
    // they are (not one that began before)
    let a = app.clone();
    let v = vid.clone();
    std::thread::spawn(move || {
        let _ = a.scan_fresh(&v, false);
        a.core.announce("inventory");
    });
    kept?;
    Ok(out)
}

/// Delete one item for good (someone's action, or the bin emptied after N days). { bytes }
pub fn delete_forever(app: &App, item_id: &str) -> Res<u64> {
    let (bytes, kept) = delete_files(app, item_id)?;
    kept?;
    Ok(bytes)
}

/// delete_forever's work: the bytes freed once the files are gone, and whether the bin's list
/// was then written (an error there leaves the item listed, its files gone).
pub fn delete_files(app: &App, item_id: &str) -> Res<(u64, DbResult<()>)> {
    let item = app.core.db().bin_item(item_id)?.ok_or_else(not_in_bin)?;
    let vid = item.vehicle_id.clone();
    with_lock(app, &vid, || {
        let item = app.core.db().bin_item(item_id)?.ok_or_else(not_in_bin)?;
        if item.files.iter().any(|f| f.pending) {
            return Err(still_moving());
        }
        let (vehicle, root) = root_to_delete(app, &item.vehicle_id)?;
        let why = gone(app, &vehicle, &root, &item);
        // (restored already: only the list goes, never the files back at their names)
        if why == Some(Gone::Back) {
            let bin_rels: Vec<String> = item.files.iter().map(|f| f.bin_rel.clone()).collect();
            remove_empty_dirs(&root, &bin_rels, &|d| d == BIN_DIR || is_kept_dir(d));
            return Ok((0, unlist(app, item_id)));
        }
        // (nothing of it here: its files are elsewhere, and are not forgotten as deleted)
        if why.is_none() && !item.files.is_empty() && none_here(&root, &item) {
            return Err(not_here(&vehicle.name));
        }
        let mut bytes = 0;
        for f in &item.files {
            let target = safe_join(&root, &f.bin_rel).map_err(|e| Fail::internal(e.to_string()))?;
            match safe_fs::unlink_inside(&root, &target) {
                Ok(()) => bytes += f.size,
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {}
                Err(e) if safe_fs::is_escape(&e) => return Err(Fail::new(403, e.to_string())),
                Err(e) => return Err(Fail::internal(io_message(&e, "unlink", &target, None))),
            }
        }
        let dir = safe_join(&root, &format!("{BIN_DIR}/{item_id}")).map_err(|e| Fail::internal(e.to_string()))?;
        safe_fs::rmrf_inside(&root, &dir).map_err(|e| Fail::internal(e.to_string()))?;
        let kept = unlist(app, item_id);
        let rels: Vec<String> = item.files.iter().map(|f| f.rel.clone()).collect();
        // (a note not kept: the footage check may count these clips as missing from the archive)
        if let Err(e) = super::deleted_clips::add(app.core.db(), &item.vehicle_id, &rels, super::js::now()) {
            log(app, Level::Warn, &format!("{}: the clips deleted for good were not noted: {e}", item.label));
        }
        // every delete for good comes here (by hand, emptying the bin, the bin emptied after N days)
        app.core.on_deleted(&item.vehicle_id, &item.json());
        Ok((bytes, kept))
    })
}

/// Take an item off the list whose files are for sure not in this vehicle's Recycle Bin. No file is
/// touched, and nothing is noted as deleted: in the folder or share they were in they stay, and a
/// vehicle set back to it lists them again (`reconcile`). Refused while any file is here, or when
/// that cannot be told.
pub fn take_off_list(app: &App, item_id: &str) -> Res<()> {
    let item = app.core.db().bin_item(item_id)?.ok_or_else(not_in_bin)?;
    with_lock(app, &item.vehicle_id, || {
        let item = app.core.db().bin_item(item_id)?.ok_or_else(not_in_bin)?;
        if item.files.iter().any(|f| f.pending) {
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

/// Empty the bin (of one vehicle, or all): { deleted, failed, bytes }
pub fn empty(app: &App, vid: Option<&str>) -> Res<Value> {
    let items = app.core.db().bin_items(vid)?;
    let job = app.core.job_start("empty-bin", vid, &format!("Empty the Recycle Bin ({} item(s))", items.len())).map_err(Fail::internal)?;
    let mut bytes = 0;
    let mut failed = 0;
    // (manager.db failed: what is left stays in the bin, files and list alike)
    let mut stopped = None;
    for item in &items {
        match delete_files(app, &item.id) {
            Ok((b, kept)) => {
                bytes += b;
                if let Err(e) = kept {
                    stopped = Some(e);
                    break;
                }
            }
            Err(e) => {
                failed += 1;
                log(app, Level::Warn, &format!("Could not delete {}: {}", item.label, e.message));
            }
        }
    }
    let detail = format!("{} freed{}{}", format_bytes(bytes as f64), if failed > 0 { format!(", {failed} failed") } else { String::new() }, stopped.as_ref().map(|e| format!(", stopped: {e}")).unwrap_or_default());
    app.core.job_finish(job, if failed > 0 || stopped.is_some() { "failed" } else { "done" }, &detail, None);
    if let Some(e) = stopped {
        return Err(e.into());
    }
    Ok(json!({ "deleted": items.len() - failed, "failed": failed, "bytes": bytes }))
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
        let files: Vec<BinFile> = rels.iter().map(|r| BinFile { rel: r.to_string(), bin_rel: format!("{BIN_DIR}/it-1/{r}.binned"), size: 4, pending: false, conflict: false }).collect();
        // a and b moved (c failed); the event folder was removed meanwhile and a new file has a's name
        for f in &files[..2] {
            std::fs::create_dir_all(root.join(&f.bin_rel).parent().unwrap()).unwrap();
            std::fs::write(root.join(&f.bin_rel), f.rel.as_bytes()).unwrap();
        }
        std::fs::create_dir_all(root.join("TeslaCam/SentryClips/ev")).unwrap();
        std::fs::write(root.join(rels[0]), b"newcomer").unwrap();
        let stuck = put_back(&root, &files, &files[..2]);
        assert_eq!(stuck.iter().map(|f| f.rel.as_str()).collect::<Vec<_>>(), vec![rels[0]]);
        assert_eq!(std::fs::read(root.join(rels[0])).unwrap(), b"newcomer", "never over a file that has the name");
        assert_eq!(std::fs::read(root.join(&files[0].bin_rel)).unwrap(), rels[0].as_bytes(), "kept in the bin");
        assert_eq!(std::fs::read(root.join(rels[1])).unwrap(), rels[1].as_bytes(), "put back");
        assert!(!root.join(&files[1].bin_rel).exists());
        // every file back: the item's folders go
        std::fs::remove_file(root.join(rels[0])).unwrap();
        assert!(put_back(&root, &files, &stuck).is_empty());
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
        let e = adopt_original(&c.app, &backup, &x, st.dev(), st.ino() + 1).unwrap_err();
        assert_eq!(e, "it changed before it was moved");
        assert!(backup.exists() && c.app.core.db().bin_items(Some("car")).unwrap().is_empty());
        // outside every vehicle's folder: no Recycle Bin
        let elsewhere = c.dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let ew = std::fs::canonicalize(&elsewhere).unwrap();
        assert!(adopt_original(&c.app, &ew.join("BACKUP-a.mp4"), &ew.join("a.mp4"), 1, 1).unwrap_err().contains("no Recycle Bin"));
        let id = adopt_original(&c.app, &backup, &x, st.dev(), st.ino()).unwrap();
        assert!(!backup.exists());
        let item = c.app.core.db().bin_item(&id).unwrap().unwrap();
        assert_eq!(item.reason, "encoder-backup");
        assert_eq!(item.label, "Original of 2026-08-30_20-53-04-front.mp4 (kept by the Encoder)");
        assert_eq!(item.category, "Sentry");
        assert_eq!(item.files.len(), 1);
        let f = &item.files[0];
        assert_eq!(f.rel, "TeslaCam/SentryClips/2026-08-30_20-53-04/2026-08-30_20-53-04-front.mp4");
        assert!(!f.pending && f.size == 8);
        assert_eq!(std::fs::metadata(car.join(&f.bin_rel)).unwrap().ino(), st.ino(), "the same file, moved");
        assert!(holds_original(&c.app, &x) && !holds_original(&c.app, &ev.join("2026-08-30_20-53-04-back.mp4")));
        // Restore: refused while the converted copy has the name, then the original back as the clip
        assert_eq!(restore(&c.app, &id).unwrap(), json!({ "restored": 0, "conflicts": 1, "missing": 0, "failed": 0 }));
        assert_eq!(std::fs::read(&x).unwrap(), b"converted");
        std::fs::remove_file(&x).unwrap();
        assert_eq!(restore(&c.app, &id).unwrap(), json!({ "restored": 1, "conflicts": 0, "missing": 0, "failed": 0 }));
        assert_eq!(std::fs::read(&x).unwrap(), b"original");
        assert!(c.app.core.db().bin_item(&id).unwrap().is_none());
        // and deleted for good
        std::fs::write(&backup, b"original two").unwrap();
        let st = std::fs::metadata(&backup).unwrap();
        let id = adopt_original(&c.app, &backup, &x, st.dev(), st.ino()).unwrap();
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
        c.app.scan_now("car", false).unwrap();
        let ids: Vec<String> = c.app.state_of("car").unwrap().recordings.iter().map(|r| r.id.clone()).collect();
        trash(&c.app, "car", &ids, "manual").unwrap();
        let id = c.app.core.db().bin_items(Some("car")).unwrap().into_iter().find(|i| i.files.iter().any(|f| f.rel == rel)).unwrap().id;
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
        assert_eq!(delete_forever(&c.app, &old).unwrap(), 0);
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
        assert_eq!(restore(&c.app, &cut).unwrap(), json!({ "restored": 1, "conflicts": 0, "missing": 0, "failed": 0 }));
        assert!(!listed(&cut) && car.join(&rel).exists());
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
        let id = adopt_original(&c.app, &backup, &x, st.dev(), st.ino()).unwrap();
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
        // (one taken off the list before that is listed again from its folder)
        c.app.core.db().remove_bin_item(&id).unwrap();
        assert_eq!(reconcile(&c.app, "car").unwrap(), (0, 1));
        assert!(c.app.core.db().bin_item(&id).unwrap().is_some());
        assert_eq!(restore(&c.app, &id).unwrap(), json!({ "restored": 1, "conflicts": 0, "missing": 0, "failed": 0 }));
        assert_eq!(std::fs::read(&x).unwrap(), b"original");
    }
}
