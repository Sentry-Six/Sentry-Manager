use super::*;

#[derive(Default)]
struct Walk {
    files: Vec<BinFile>,
    dirs: Vec<String>,
    incomplete: bool,
}

fn walk_binned(root: &Path, id: &str, store: &str) -> Walk {
    let mut walk = Walk::default();
    let prefix = format!("{BIN_DIR}/{id}/");
    let mut todo = vec![format!("{BIN_DIR}/{id}")];
    let mounts = crate::converter::mount_place::Table::read();
    while let Some(rel) = todo.pop() {
        let dir = root.join(&rel);
        let Ok(fd) = safe_fs::open_dir_inside(root, &dir, false) else {
            walk.incomplete = true;
            continue;
        };
        let Ok(list) = std::fs::read_dir(format!("/proc/self/fd/{}", fd.as_raw_fd())) else {
            walk.incomplete = true;
            continue;
        };
        let real_dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        let unstable = journal::unstable_inodes(mounts.as_ref(), &real_dir);
        walk.dirs.push(rel.clone());
        for ent in list {
            let Ok(ent) = ent else {
                walk.incomplete = true;
                continue;
            };
            let Ok(name) = ent.file_name().into_string() else {
                walk.incomplete = true;
                continue;
            };
            if journal::managed(&name) {
                continue;
            }
            let bin_rel = format!("{rel}/{name}");
            let Ok(kind) = ent.file_type() else {
                walk.incomplete = true;
                continue;
            };
            if kind.is_dir() {
                todo.push(bin_rel);
                continue;
            }
            let path = &bin_rel[prefix.len()..];
            let origin = path.strip_suffix(".binned").unwrap_or(path);
            if !journal::footage_name(origin) || !kind.is_file() {
                walk.incomplete = true;
                continue;
            }
            let Ok(m) = std::fs::symlink_metadata(ent.path()) else {
                walk.incomplete = true;
                continue;
            };
            let proof = Proof::from_stat(&m, unstable);
            if proof.is_err() {
                walk.incomplete = true;
            }
            let member = proof.ok().map(|p| Member {
                location: Location::Bin,
                intent: Intent::Idle,
                hold: true,
                ..Member::planned(store, origin, p)
            });
            walk.files.push(BinFile {
                rel: origin.into(),
                size: m.len(),
                bin_rel,
                pending: false,
                conflict: false,
                journal: member,
            });
        }
    }
    walk.files.sort_by(|a, b| a.bin_rel.cmp(&b.bin_rel));
    walk
}

fn withdraw_trash_link(app: &App, vehicle: &Vehicle, root: &Path, rel: &str, bin: &str, j: &mut Member) -> io::Result<()> {
    if app.core.db().protected_set(&vehicle.id).map_err(io::Error::other)?.contains(rel) {
        return Err(io::Error::other("The recording is protected."));
    }
    let names = [vehicle.root.join(rel), vehicle.root.join(&j.origin)];
    let busy = app.core.busy_paths();
    if names.iter().any(|p| busy.contains(p) || p.canonicalize().is_ok_and(|real| busy.contains(&real))) {
        return Err(io::Error::other("The Encoder is using the recording."));
    }
    let tx = app.core.bin_converter().map_err(io::Error::other)?;
    let keys = names.each_ref().map(|p| p.to_string_lossy());
    let _hold = match &tx {
        Some(tx) => Some(tx.try_hold(&[&keys[0], &keys[1]]).ok_or_else(|| io::Error::other("The Encoder is using the recording."))?),
        None => None,
    };
    j.proof.withdraw_bin_link(root, &j.origin, bin)
}

fn settle_members(app: &App, vehicle: &Vehicle, root: &Path, item: &mut BinItem, finish_trash_links: bool) {
    let trash = item
        .files
        .iter()
        .any(|f| f.pending || matches!(f.journal.as_ref().unwrap().intent, Intent::Trash));
    for f in &mut item.files {
        let j = f.journal.as_ref().unwrap();
        if j.intent == Intent::Inspect { continue; }
        let origin = match &j.intent {
            Intent::Restore { to } => to.clone(),
            _ => j.origin.clone(),
        };
        let uncertain = j.intent == Intent::Idle && matches!(j.location, Location::Unknown | Location::Both);
        let landing = match &j.intent {
            Intent::Trash if matches!(j.location, Location::Footage | Location::Both) => Some(f.bin_rel.as_str()),
            Intent::Restore { to } => Some(to.as_str()),
            _ => None,
        };
        let rebound = landing.and_then(|rel| j.proof.at_moved_name(root, rel).ok());
        if let Some(proof) = rebound { f.journal.as_mut().unwrap().proof = proof; }
        let j = f.journal.as_ref().unwrap();
        let located = if trash || uncertain || matches!(j.intent, Intent::Restore { .. }) {
            Some(locate(root, f, &origin))
        } else {
            None
        };
        let j = f.journal.as_mut().unwrap();
        let replayed = match (&j.intent, located) {
            (Intent::Trash, Some(Location::Bin)) if j.location != Location::Bin => Some(&f.bin_rel),
            (Intent::Restore { to }, Some(Location::Footage)) => Some(to),
            _ => None,
        };
        if replayed.is_some_and(|rel| !journal::sole_landing(root, rel).unwrap_or(false)) {
            j.hold_unconfirmed();
            f.pending = false;
            continue;
        }
        if finish_trash_links && located == Some(Location::Both) && j.intent == Intent::Trash {
            // Only this write-ahead direction authorizes withdrawing the Footage
            // name. An idle two-name hold or a restore may authorize the opposite.
            if j.proof.stable_on(root.join(&origin).parent().unwrap())
                && j.proof.stable_on(root.join(&f.bin_rel).parent().unwrap()) {
                match withdraw_trash_link(app, vehicle, root, &f.rel, &f.bin_rel, j) {
                    Ok(()) => {
                        j.location = Location::Bin;
                        j.intent = Intent::Idle;
                        j.hold = false;
                        f.pending = false;
                        continue;
                    }
                    Err(e) if journal::is_unconfirmed(&e) => {
                        j.hold_unconfirmed();
                        f.pending = false;
                        continue;
                    }
                    Err(_) => {}
                }
            }
            j.location = Location::Both;
            j.hold = true;
            f.pending = false;
        } else if let Some(location) = located {
            j.location = location;
            if location == Location::Footage {
                j.origin = origin;
            }
            if trash || location == Location::Footage {
                j.intent = Intent::Idle;
            }
            if !trash && location != Location::Footage {
                j.hold = true;
            }
            f.pending = false;
        } else if matches!(j.intent, Intent::Claim { .. } | Intent::Unlink { .. }) {
            recover_claim(root, &f.bin_rel, j);
        }
        if j.location == Location::Footage && j.proof.inspect(root, &j.origin, true).ok() != Some(Seen::Match) {
            j.location = Location::Unknown;
            j.hold = true;
        }
    }
    // Explicit put-back must also hold an entirely landed item if the first
    // restore checkpoint fails. Only forward reconciliation can release it.
    if trash && (!finish_trash_links || !item.files.iter().all(|f| f.location() == Location::Bin)) {
        for f in &mut item.files {
            f.journal.as_mut().unwrap().hold = true;
        }
    }
}

/// The caller holds the vehicle and Encoder reservations. Preserve a surviving
/// Footage link when the user has explicitly asked to put the item back.
pub(super) fn prepare_interrupted_restore(app: &App, vehicle: &Vehicle, root: &Path, item: &mut BinItem) -> Res<()> {
    if item.files.iter().any(|f| f.journal.as_ref().unwrap().intent != Intent::Trash) {
        return Err(still_moving());
    }
    settle_members(app, vehicle, root, item, false);
    Ok(checkpoint(app, item)?)
}

fn recover_item(app: &App, vehicle: &Vehicle, root: &Path, store: &str, item: &mut BinItem) -> Res<bool> {
    if item.files.is_empty()
        || item
            .files
            .iter()
            .any(|f| f.journal.as_ref().is_none_or(|j| j.storage != store))
    {
        return Ok(false);
    }
    if let Some(why) = gone(app, vehicle, root, item) {
        if why == Gone::Back {
            actions::protect_restored(app, item, &item.files.iter().map(|f| f.rel.clone()).collect::<Vec<_>>())?;
        }
        unlist(app, &item.id)?;
        return Ok(true);
    }
    if item.files.iter().any(|f| f.journal.as_ref().is_some_and(|j| {
        matches!(j.proof.inspect(root, &f.bin_rel, false), Ok(Seen::Match))
    })) {
        note_seen(app, &item.id, bin_place(vehicle, root).as_deref());
    }
    let working = item.files.iter().any(|f| {
        let j = f.journal.as_ref().unwrap();
        f.pending
            || j.intent != Intent::Idle
            || matches!(j.location, Location::Unknown | Location::Both | Location::Deleted)
    });
    if !working && !item.files.iter().all(|f| f.location() == Location::Footage) {
        return Ok(false);
    }
    let previous = item.files.clone();
    settle_members(app, vehicle, root, item, true);
    if item
        .files
        .iter()
        .all(|f| matches!(f.location(), Location::Footage | Location::Deleted))
    {
        let mut deleted = item.clone();
        deleted.files.retain(|f| f.location() == Location::Deleted);
        if !deleted.files.is_empty() {
            let rels = deleted.files.iter().map(|f| f.rel.clone()).collect::<Vec<_>>();
            note_deleted(app, item, &rels)?;
            app.core.on_deleted(&item.vehicle_id, &deleted.json());
        }
        prune_bin(root, &item.files);
        let restored: Vec<_> = item.files.iter().filter_map(|f| f.journal.as_ref()
            .filter(|j| j.location == Location::Footage).map(|j| j.origin.clone())).collect();
        actions::protect_restored(app, item, &restored)?;
        unlist(app, &item.id)?;
        return Ok(true);
    }
    if item.files != previous {
        checkpoint(app, item)?;
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn recover_claim(root: &Path, bin: &str, j: &mut Member) {
    let (name, committed, needs_witness) = match &j.intent {
        Intent::Claim { name } => (name, false, false),
        Intent::Unlink { name, witness } => (name, true, *witness),
        _ => return,
    };
    j.hold = true;
    j.location = Location::Unknown;
    if actions::claim_parent_changed(root, name, j.claim_parent) { return; }
    if !committed || needs_witness {
        if let Ok(rebound) = j.proof.at_moved_name(root, name) { j.proof = rebound; }
    }
    match (j.proof.inspect(root, name, true), j.proof.inspect(root, bin, true)) {
        (Ok(Seen::Absent), Ok(Seen::Absent)) if committed && !needs_witness => j.location = Location::Deleted,
        (Ok(Seen::Absent), Ok(Seen::Match)) => j.location = Location::Bin,
        (Ok(Seen::Match), Ok(Seen::Match)) if !committed => {
            if j.proof.withdraw_bin_link(root, name, bin).is_err() { return; }
            j.location = Location::Bin;
        }
        (Ok(Seen::Match), Ok(Seen::Absent)) => {
            if j.proof.move_to(root, name, bin).is_err() { return; }
            j.location = Location::Bin;
        }
        _ => return,
    }
    j.intent = Intent::Idle;
}

/// Keep a single recovery path for journal claims, interrupted moves and ordinary items.
/// Only settled rows can wait until after the first inventory scan.
fn settled(item: &BinItem) -> bool {
    item.files.iter().all(|f| !f.pending && f.journal.as_ref().is_some_and(|j| j.intent == Intent::Idle && j.location == Location::Bin))
}

pub fn reconcile(app: &Arc<App>, vid: &str) -> Res<(usize, usize)> {
    let (fixed, adopted) = settle(app, vid)?;
    Ok((fixed + check_listed(app, vid)?, adopted))
}

/// Check for settled items already restored or deleted. Re-read under
/// the lock because an item may have changed since the first pass.
pub fn check_listed(app: &Arc<App>, vid: &str) -> Res<usize> {
    let fixed = with_lock(app, vid, || -> Res<usize> {
        let (v, _) = root_of(app, vid)?;
        let anchor = journal::Root::open(&v)?;
        if let Err(e) = super::super::deleted_clips::note_days(app.core.db(), vid, &[], super::super::js::now()) {
            log(app, Level::Warn, &format!("The days of clips deleted earlier were not noted: {e}"));
        }
        let mut fixed = 0;
        for mut item in app.core.db().bin_items(Some(vid))?.into_iter().filter(settled) {
            if recover_item(app, &v, &anchor.path, &anchor.store, &mut item)? {
                fixed += 1;
            } else {
                proof_worker::enqueue(app, &item);
            }
        }
        Ok(fixed)
    })?;
    if fixed > 0 {
        // A restored recording may have regained its protection after the scan.
        app.rebuild(vid, None);
        app.core.announce("inventory");
    }
    Ok(fixed)
}

/// Complete proven journaled moves. Permanent deletion needs a separate authorization.
pub fn settle(app: &Arc<App>, vid: &str) -> Res<(usize, usize)> {
    with_lock(app, vid, || {
        let (v, _) = root_of(app, vid)?;
        let anchor = journal::Root::open(&v)?;
        let (root, store) = (&anchor.path, &anchor.store);
        let db = app.core.db();
        let mut fixed = 0;
        let mut adopted = 0;
        for mut item in db.bin_items(Some(vid))?.into_iter().filter(|i| !settled(i)) {
            if recover_item(app, &v, &root, &store, &mut item)? {
                fixed += 1;
            }
            proof_worker::enqueue(app, &item);
        }
        let dir = root.join(BIN_DIR);
        let fd = match safe_fs::open_dir_inside(&root, &dir, false) {
            Ok(fd) => fd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((fixed, 0)),
            Err(e) => return Err(Fail::new(503, issue(&e, "inspect bin folder", &dir))),
        };
        let known: std::collections::HashMap<_, _> = db.bin_items(None)?.into_iter().map(|i| (i.id.clone(), i)).collect();
        for ent in std::fs::read_dir(format!("/proc/self/fd/{}", fd.as_raw_fd()))? {
            let ent = ent?;
            if !ent.file_type()?.is_dir() {
                continue;
            }
            let Ok(id) = ent.file_name().into_string() else { continue };
            // Also surface manually named item folders. Only generated item IDs are
            // eligible for automatic pruning when an orphan is already empty.
            if !journal::relative(&id) || journal::managed(&id) {
                continue;
            }
            if let Some(item) = known.get(&id) {
                if item.vehicle_id != vid {
                    // A different vehicle can take over the same storage only after
                    // its previous registration is gone and the journal agrees.
                    if !item.files.is_empty() && item.files.iter().all(|f| f.journal.as_ref().is_some_and(|j|
                        &j.storage == store && matches!(j.proof.inspect(root, &f.bin_rel, true), Ok(Seen::Match))))
                        && !app.vehicles.try_list()?.iter().any(|v| v.id == item.vehicle_id)
                    {
                        let kept: Vec<String> = db.protected_set(&item.vehicle_id)?.into_iter().collect();
                        db.set_protected(vid, &kept, true)?;
                        if db.reassign_bin_item(&id, &item.vehicle_id, vid)? { adopted += 1; }
                        continue;
                    }
                    log(
                        app,
                        Level::Warn,
                        &format!("Bin folder {id} belongs to another vehicle record. Kept for inspection."),
                    );
                    continue;
                }
                let other_storage = item.files.iter().filter_map(|f| f.journal.as_ref()).any(|j| &j.storage != store);
                if item.reason != "recovered" || other_storage {
                    continue;
                }
            }
            let walk = walk_binned(&root, &id, &store);
            // Never adopt or prune an incomplete inventory. A later scan
            // can retry when the directory is readable again.
            if walk.incomplete { continue; }
            if walk.files.is_empty() && !known.contains_key(&id) {
                if !adoptable(&id) {
                    continue;
                }
                for d in walk.dirs.iter().rev() {
                    let _ = safe_fs::rmdir_inside(&root, &root.join(d));
                }
                continue;
            }
            if let Some(item) = known.get(&id) {
                let mut updated = item.clone();
                for f in walk.files {
                    if !updated.files.iter().any(|m| m.bin_rel == f.bin_rel) {
                        updated.files.push(f);
                    }
                }
                if item.files != updated.files {
                    checkpoint(app, &updated)?;
                }
                continue;
            }
            let first = walk.files.first().map_or(String::new(), |f| f.rel.to_lowercase());
            let category = if first.contains("sentryclips") {
                "Sentry"
            } else if first.contains("savedclips") {
                "Saved"
            } else if first.contains("recentclips") {
                "Recent"
            } else {
                "Other"
            };
            let note = if walk.incomplete {
                "incomplete listing; check folder access"
            } else {
                "recovered after a restart"
            };
            let item = BinItem {
                id: id.clone(),
                vehicle_id: vid.into(),
                label: format!("{category} ({note})"),
                category: category.into(),
                start_at: None,
                bytes: walk.files.iter().map(|f| f.size).sum(),
                files: walk.files,
                trashed_at: super::super::js::now(),
                reason: "recovered".into(),
            };
            if let Err(e) = db.add_bin_item(&item) {
                if db.bin_item(&id)?.is_some() {
                    continue;
                }
                return Err(e.into());
            }
            adopted += 1;
        }
        Ok((fixed, adopted))
    })
}
