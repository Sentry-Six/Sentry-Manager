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
        let unstable = !mounts
            .as_ref()
            .and_then(|t| t.permission_mount(&real_dir))
            .is_some_and(|(fs, _)| matches!(fs, "ext2" | "ext3" | "ext4" | "xfs" | "btrfs" | "tmpfs" | "zfs" | "fuse.shfs"));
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
            let proof = Proof::capture(root, &bin_rel, &m, unstable);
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

fn recover_item(app: &App, root: &Path, store: &str, item: &mut BinItem) -> Res<bool> {
    if item.files.is_empty()
        || item
            .files
            .iter()
            .any(|f| f.journal.as_ref().is_none_or(|j| j.storage != store))
    {
        return Ok(false);
    }
    let working = item.files.iter().any(|f| {
        let j = f.journal.as_ref().unwrap();
        f.pending
            || j.intent != Intent::Idle
            || (!j.verified && !j.hold)
            || matches!(j.location, Location::Unknown | Location::Both | Location::Deleted)
    });
    if !working && !item.files.iter().all(|f| f.location() == Location::Footage) {
        return Ok(false);
    }
    let previous = item.files.clone();
    let trash = item
        .files
        .iter()
        .any(|f| f.pending || matches!(f.journal.as_ref().unwrap().intent, Intent::Trash));
    for f in &mut item.files {
        let j = f.journal.as_ref().unwrap();
        let origin = match &j.intent {
            Intent::Restore { to } => to.clone(),
            _ => j.origin.clone(),
        };
        let uncertain = j.intent == Intent::Idle && matches!(j.location, Location::Unknown | Location::Both);
        let located = if trash || uncertain || matches!(j.intent, Intent::Restore { .. }) {
            Some(locate(root, f, &origin))
        } else {
            None
        };
        let j = f.journal.as_mut().unwrap();
        if let Some(location) = located {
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
        } else if let Intent::Claim { name } | Intent::Unlink { name } = &j.intent {
            let committed_unlink = matches!(j.intent, Intent::Unlink { .. });
            j.hold = true;
            if actions::claim_parent_changed(root, name, j.claim_parent) {
                j.location = Location::Unknown;
                continue;
            }
            match (j.proof.inspect(root, name, true), j.proof.inspect(root, &f.bin_rel, true)) {
                (Ok(Seen::Absent), Ok(Seen::Absent)) if committed_unlink => {
                    j.location = Location::Deleted;
                    j.intent = Intent::Idle;
                }
                (Ok(Seen::Absent), Ok(Seen::Match)) => {
                    j.location = Location::Bin;
                    j.intent = Intent::Idle;
                }
                (Ok(Seen::Match), Ok(Seen::Match)) if !committed_unlink => {
                    if j.proof.withdraw_bin_link(root, name, &f.bin_rel).is_ok() {
                        j.location = Location::Bin;
                        j.intent = Intent::Idle;
                    } else {
                        j.location = Location::Unknown;
                    }
                }
                (Ok(Seen::Match), Ok(Seen::Absent)) => {
                    // Return the verified claim to its listed name so Restore is available again.
                    if safe_fs::rename_inside_noreplace(root, &root.join(name), &root.join(&f.bin_rel)).is_ok()
                        && j.proof.require(root, &f.bin_rel, true).is_ok()
                    {
                        j.location = Location::Bin;
                        j.intent = Intent::Idle;
                    }
                }
                _ => j.location = Location::Unknown,
            }
        }
        if j.location == Location::Footage && j.proof.inspect(root, &j.origin, true).ok() != Some(Seen::Match) {
            j.location = Location::Unknown;
            j.hold = true;
        }
        if !j.verified && j.location == Location::Bin && j.intent == Intent::Idle {
            match j.proof.inspect(root, &f.bin_rel, true) {
                Ok(Seen::Match) => j.verified = true,
                Ok(_) => {
                    j.location = Location::Unknown;
                    j.hold = true;
                }
                Err(_) => {} // A later writable pass retries the read.
            }
        }
    }
    if item
        .files
        .iter()
        .all(|f| matches!(f.location(), Location::Footage | Location::Deleted))
    {
        let mut deleted = item.clone();
        deleted.files.retain(|f| f.location() == Location::Deleted);
        if !deleted.files.is_empty() {
            let rels = deleted.files.iter().map(|f| f.rel.clone()).collect::<Vec<_>>();
            super::super::deleted_clips::add(app.core.db(), &item.vehicle_id, &rels, super::super::js::now())?;
            app.core.on_deleted(&item.vehicle_id, &deleted.json());
        }
        prune_bin(root, &item.files);
        app.core.db().remove_bin_item(&item.id)?;
        return Ok(true);
    }
    if trash && !item.files.iter().all(|f| f.location() == Location::Bin) {
        for f in &mut item.files {
            f.journal.as_mut().unwrap().hold = true;
        }
    }
    if item.files != previous {
        checkpoint(app, item)?;
        return Ok(true);
    }
    Ok(false)
}

/// Observational replay. A recovered intent never initiates a new permanent delete.
pub fn reconcile(app: &App, vid: &str) -> Res<(usize, usize)> {
    with_lock(app, vid, || {
        let (v, _) = root_of(app, vid)?;
        let anchor = journal::Root::open(&v)?;
        let (root, store) = (&anchor.path, &anchor.store);
        let db = app.core.db();
        let mut fixed = 0;
        let mut adopted = 0;
        for mut item in db.bin_items(Some(vid))? {
            if recover_item(app, &root, &store, &mut item)? {
                fixed += 1;
            }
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
            if !walk.incomplete && walk.files.is_empty() && !known.contains_key(&id) {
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
