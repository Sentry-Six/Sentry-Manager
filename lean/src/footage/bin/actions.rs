use super::*;

pub(super) fn check_storage(vehicle: &Vehicle, item: &BinItem) -> Res<journal::Root> {
    if item.files.is_empty() || item.files.iter().any(|f| f.journal.is_none()) {
        return Err(Fail::new(
            409,
            "Manager can't confirm where this item's files are, so it won't restore or delete it. It stays in the Recycle Bin untouched.",
        ));
    }
    let anchor = journal::Root::open(vehicle).map_err(|e| Fail::new(503, issue(&e, "check storage", &vehicle.root)))?;
    if item.files.iter().any(|f| f.journal.as_ref().unwrap().storage != anchor.store) {
        return Err(not_here(&vehicle.name));
    }
    Ok(anchor)
}

pub fn restore(app: &Arc<App>, id: &str) -> Res<Value> {
    restore_as(app, id, false)
}

fn alternate_name(item: &str, rel: &str) -> String {
    let path = Path::new(rel);
    path.parent()
        .unwrap()
        .join(format!("Restored-{item}"))
        .join(path.file_name().unwrap())
        .to_string_lossy()
        .into_owned()
}

// Called with the bin lock held, before retiring the last journal entry.
pub(super) fn protect_restored(app: &App, item: &BinItem, paths: &[String]) -> Res<bool> {
    let protect = !paths.is_empty() && (item.reason == "policy" ||
        super::super::policies::get(app, &item.vehicle_id).map_or(true, |p| super::super::policies::moves(&p)));
    if protect {
        app.core.db().set_protected(&item.vehicle_id, paths, true)?;
    }
    Ok(protect)
}

pub fn restore_as(app: &Arc<App>, id: &str, alternate: bool) -> Res<Value> {
    let vid = app.core.db().bin_item(id)?.ok_or_else(not_in_bin)?.vehicle_id;
    let out = with_lock(app, &vid, || -> Res<Value> {
        let mut item = app.core.db().bin_item(id)?.ok_or_else(not_in_bin)?;
        let (v, root) = root_of(app, &vid)?;
        let anchor = check_storage(&v, &item)?;
        let destinations: Vec<_> = item
            .files
            .iter()
            .map(|f| {
                if let Some(Intent::Restore { to }) = f.journal.as_ref().map(|j| &j.intent) {
                    if !alternate {
                        return to.clone();
                    }
                }
                if alternate {
                    alternate_name(id, &f.rel)
                } else {
                    f.rel.clone()
                }
            })
            .collect();
        let paths: Vec<_> = destinations
            .iter()
            .chain(item.files.iter().map(|f| &f.rel))
            .map(|p| root.join(p).to_string_lossy().into_owned())
            .collect();
        let tx = app.core.bin_converter().map_err(|e| Fail::new(409, e))?;
        let names: Vec<_> = paths.iter().map(String::as_str).collect();
        let busy = app.core.busy_paths();
        let _hold = match tx.as_ref().map(|tx| tx.try_hold(&names)) {
            Some(None) => return Err(Fail::new(409, "The Encoder is using this recording.")),
            h if paths.iter().all(|p| !busy.contains(Path::new(p))) => h,
            _ => return Err(Fail::new(409, "The Encoder is using this recording.")),
        };
        let root = &anchor.path;
        let already_back = gone(app, &v, root, &item) == Some(Gone::Back);
        if !already_back && none_here(&root, &item)?
            && item
                .files
                .iter()
                .all(|f| matches!(f.journal.as_ref().unwrap().intent, Intent::Idle))
        {
            return Err(not_here(&v.name));
        }
        if item.files.iter().any(|f| f.pending) {
            recovery::prepare_interrupted_restore(app, &v, root, &mut item)?;
        }
        let mut paths = Vec::new();
        let mut conflicts = 0;
        let mut missing = 0;
        let mut failed = 0;
        let mut access_errors = 0;
        let mut alternate_available = false;
        let mut copies = Vec::new();
        let mut error = None;
        for (i, to) in destinations.into_iter().enumerate() {
            let f = &item.files[i];
            let j = f.journal.as_ref().unwrap();
            if j.intent == Intent::Inspect {
                failed += 1;
                error.get_or_insert_with(|| "Manager couldn't confirm where this item's files went. It stays in the Recycle Bin untouched.".into());
                continue;
            }
            if matches!(j.intent, Intent::Claim { .. } | Intent::Unlink { .. }) {
                return Err(Fail::new(
                    409,
                    "A deletion was interrupted. Check the item and retry Delete forever.",
                ));
            }
            if matches!(j.location, Location::Deleted | Location::Footage) && j.intent == Intent::Idle {
                if j.location == Location::Footage && j.proof.require(root, &j.origin, true).is_err() {
                    let j = item.files[i].journal.as_mut().unwrap();
                    j.location = Location::Unknown;
                    j.hold = true;
                    missing += 1;
                    checkpoint(app, &item)?;
                }
                continue;
            }
            let from = f.bin_rel.clone();
            let mut proof = j.proof.clone();
            if j.location == Location::Both || matches!(j.intent, Intent::Restore { .. }) {
                if let Ok(rebound) = proof.at_moved_name(root, &from) { proof = rebound; }
            }
            let replay_to = if already_back {
                Some(f.rel.clone())
            } else if let Intent::Restore { to } = &j.intent {
                Some(to.clone())
            } else {
                None
            };
            let observed = proof.inspect(&root, &from, true);
            if matches!(observed, Ok(Seen::Absent)) {
                if let Some(prior) = replay_to.filter(|p| proof.at_moved_name(root, p).is_ok()) {
                    let j = item.files[i].journal.as_mut().unwrap();
                    if !journal::sole_landing(root, &prior).unwrap_or(false) {
                        j.hold_unconfirmed();
                        failed += 1;
                        error.get_or_insert_with(|| "A restore was interrupted and Manager can't confirm its files. The item stays in the Recycle Bin untouched.".into());
                        checkpoint(app, &item)?;
                        continue;
                    }
                    j.location = Location::Footage;
                    j.intent = Intent::Idle;
                    j.proof = proof.at_moved_name(root, &prior)?;
                    j.origin = prior.clone();
                    paths.push(prior);
                } else {
                    missing += 1;
                    item.files[i].journal.as_mut().unwrap().location = Location::Unknown;
                }
                checkpoint(app, &item)?;
                continue;
            }
            if replay_to.as_ref().is_some_and(|prior| prior != &to && prior != &f.rel
                && proof.inspect(root, prior, true).ok() == Some(Seen::Match)) {
                failed += 1;
                error.get_or_insert_with(|| "The previous restore already published an alternate name. Both files remain held.".into());
                continue;
            }
            let retry_two_names = j.location == Location::Both || replay_to.as_ref() == Some(&to);
            item.files[i].journal.as_mut().unwrap().intent = Intent::Restore { to: to.clone() };
            checkpoint(app, &item)?;
            let to_path = root.join(&to);
            let mut attempted_publish = false;
            let mut r = (|| -> io::Result<()> {
                proof.require(&root, &from, true)?;
                safe_fs::mkdirp_inside(&root, to_path.parent().unwrap())?;
                attempted_publish = true;
                proof.move_to(root, &from, &to)
            })();
            item.files[i].journal.as_mut().unwrap().proof = proof.clone();
            let mut location = locate(&root, &item.files[i], &to);
            if retry_two_names && location == Location::Both && r.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::AlreadyExists) {
                r = proof.withdraw_bin_link(root, &from, &to);
                item.files[i].journal.as_mut().unwrap().proof = proof.clone();
                location = locate(root, &item.files[i], &to);
            }
            if location == Location::Both {
                alternate_available = true;
            }
            let fallback = r.as_ref().err().is_some_and(|e| {
                matches!(
                    e.raw_os_error(),
                    Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS | libc::EPERM | libc::EACCES | libc::EXDEV)
                )
            });
            if attempted_publish
                && fallback
                && location == Location::Bin
                && safe_fs::writable_dir(root, to_path.parent().unwrap()).is_ok()
            {
                alternate_available = true;
                if alternate {
                    let j = item.files[i].journal.as_mut().unwrap();
                    j.copy_to = Some(to.clone());
                    j.location = Location::Bin;
                    j.hold = true;
                    j.intent = Intent::Idle;
                    item.files[i].conflict = false;
                    checkpoint(app, &item)?;
                    match proof.copy_new(root, &from, &to) {
                        Ok(()) => copies.push(to),
                        Err(e) => {
                            failed += 1;
                            if e.kind() == io::ErrorKind::PermissionDenied {
                                access_errors += 1;
                            }
                            error.get_or_insert_with(|| issue(&e, "write alternate copy", &to_path));
                        }
                    }
                    continue;
                }
            }
            let f = &mut item.files[i];
            let j = f.journal.as_mut().unwrap();
            j.location = location;
            f.conflict = false;
            match (r, location) {
                (Err(e), _) if journal::is_unconfirmed(&e) => {
                    j.hold_unconfirmed();
                    failed += 1;
                    error.get_or_insert_with(|| issue(&e, "verify restored file", &to_path));
                }
                (_, Location::Footage) => {
                    j.origin = to.clone();
                    paths.push(to);
                    j.intent = Intent::Idle;
                }
                (Err(e), place) if (matches!(place, Location::Bin | Location::Both) && e.kind() == io::ErrorKind::AlreadyExists)
                    || (place == Location::Both && e.raw_os_error() == Some(libc::ESTALE)) => {
                    conflicts += 1;
                    f.conflict = true;
                    j.intent = Intent::Idle;
                }
                (result, _) => {
                    let e = result
                        .err()
                        .unwrap_or_else(|| io::Error::other("The two names could not be verified after restore."));
                    if matches!(e.kind(), io::ErrorKind::PermissionDenied) || safe_fs::is_escape(&e) {
                        access_errors += 1;
                    }
                    failed += 1;
                    j.hold = true;
                    error.get_or_insert_with(|| {
                        format!(
                            "{}; bin member {}",
                            issue(&e, "restore to folder", to_path.parent().unwrap()),
                            from
                        )
                    });
                }
            }
            checkpoint(app, &item)?;
        }
        let remaining = item
            .files
            .iter()
            .filter(|f| !matches!(f.location(), Location::Footage | Location::Deleted))
            .count();
        let protected = protect_restored(app, &item, &paths)?;
        prune_bin(&root, &item.files);
        if remaining == 0 {
            unlist(app, id)?;
        }
        let lock = app.footage.scan_lock(&vid);
        lock.moved
            .lock()
            .unwrap()
            .retain(|(s, r)| !(s == &v.source_key() && paths.contains(r)));
        lock.restores.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let detail = format!("{} file(s) restored, {remaining} remaining", paths.len());
        if let Ok(job) = app.core.job_start("restore", Some(&vid), &format!("Restore {}", item.label)) {
            app.core
                .job_finish(job, if remaining == 0 { "done" } else { "failed" }, &detail, None);
        }
        let mut out = json!({"restored":paths.len(),"paths":paths,"remaining":remaining,"conflicts":conflicts,"missing":missing,"failed":failed,"accessErrors":access_errors,"alternateAvailable":alternate_available,"copies":copies});
        if protected { out["protected"] = json!(true); }
        if let Some(error) = error {
            out["error"] = json!(error);
        }
        Ok(out)
    });
    // A checkpoint can fail after the file reached Footage. Scan even on that error.
    let a = app.clone();
    std::thread::spawn(move || {
        let _ = a.scan_fresh(&vid, false);
        a.core.announce("inventory");
    });
    out
}

pub(super) fn claim_parent_changed(root: &Path, claim: &str, saved: Option<(u64, u64)>) -> bool {
    saved.is_none() || safe_fs::directory_id(root, root.join(claim).parent().unwrap()).ok() != saved
}

#[derive(Default, serde::Serialize)]
pub(super) struct Verification {
    pub metadata: usize,
    pub sha256: usize,
}

#[derive(Default)]
pub(super) struct Removed {
    pub bytes: u64,
    pub verification: Verification,
    pub reader_held: usize,
}

pub fn delete_forever(app: &App, id: &str) -> Res<u64> {
    Ok(delete_report(app, id)?.bytes)
}

pub(super) fn delete_report(app: &App, id: &str) -> Res<Removed> {
    let (out, kept) = delete_checked(app, id)?;
    kept?;
    Ok(out)
}

pub fn delete_files(app: &App, id: &str) -> Res<(u64, DbResult<()>)> {
    delete_checked(app, id).map(|(r, kept)| (r.bytes, kept))
}

pub(super) fn delete_checked(app: &App, id: &str) -> Res<(Removed, DbResult<()>)> {
    let vid = app.core.db().bin_item(id)?.ok_or_else(not_in_bin)?.vehicle_id;
    with_lock(app, &vid, || delete_locked(app, &vid, id, false))
}

/// Call under the vehicle lock. Expiry rechecks eligibility on the exact row being changed.
pub(super) fn delete_locked(app: &App, vid: &str, id: &str, expiry: bool) -> Res<(Removed, DbResult<()>)> {
    let mut item = app.core.db().bin_item(id)?.ok_or_else(not_in_bin)?;
    if item.vehicle_id != vid || (expiry && item.held()) {
        return Err(Fail::new(409, "This item is held from expiry."));
    }
    let (v, _) = root_to_delete(app, vid)?;
    let anchor = check_storage(&v, &item)?;
    let root = &anchor.path;
    if item.files.iter().any(|f| f.pending) {
        return Err(still_moving());
    }
    if let Some(why) = gone(app, &v, root, &item) {
        if why == Gone::Back {
            protect_restored(app, &item, &item.files.iter().map(|f| f.rel.clone()).collect::<Vec<_>>())?;
        }
        return Ok((Removed::default(), unlist(app, id)));
    }
    if none_here(&root, &item)? {
        return Err(not_here(&v.name));
    }
    let mut out = Removed::default();
    let mut removed = Vec::new();
    for i in 0..item.files.len() {
        let from = item.files[i].bin_rel.clone();
        let shfs = journal::on_shfs(root.join(&from).parent().unwrap());
        let intent = &item.files[i].journal.as_ref().unwrap().intent;
        if (shfs && matches!(intent, Intent::Claim { .. } | Intent::Unlink { .. }))
            || matches!(intent, Intent::Unlink { witness: true, .. }) {
            // A fresh unlink needs a live reader witness. Recover a surviving
            // claim first so a retry starts from the verified bin name.
            recovery::recover_claim(root, &from, item.files[i].journal.as_mut().unwrap());
            checkpoint(app, &item)?;
            if item.files[i].journal.as_ref().unwrap().intent != Intent::Idle {
                return Err(Fail::new(409, "A delete was interrupted and Manager can't confirm what was removed. The item stays in the Recycle Bin untouched."));
            }
        }
        let f = &item.files[i];
        let j = f.journal.as_ref().unwrap();
        if matches!(j.location, Location::Footage | Location::Deleted) && j.intent == Intent::Idle {
            continue;
        }
        let continuing_claim = matches!(j.intent, Intent::Claim { .. } | Intent::Unlink { .. });
        if matches!(j.intent, Intent::Restore { .. } | Intent::Trash | Intent::Inspect)
            || (matches!(j.location, Location::Both | Location::Unknown) && !continuing_claim)
        {
            return Err(Fail::new(
                409,
                "The file locations are uncertain. The item stays in the Recycle Bin.",
            ));
        }
        if expiry
            && j.companion
                .as_ref()
                .is_some_and(|copy| copy.require(root, &f.rel, true).is_err())
        {
            item.files[i].journal.as_mut().unwrap().hold = true;
            checkpoint(app, &item)?;
            return Err(Fail::new(
                409,
                "The verified converted copy is unavailable. The Encoder original is held from expiry.",
            ));
        }
        let mut proof = j.proof.clone();
        let claim = match &j.intent {
            Intent::Claim { name } | Intent::Unlink { name, .. } => name.clone(),
            _ => format!("{}/.delete-{}", dirname(&from), super::super::random_hex(16)),
        };
        let recorded_unlink = matches!(j.intent, Intent::Unlink { .. });
        let failure = |e: io::Error| {
            let waiting = if out.reader_held > 0 { " Space used by open files returns when the last reader closes." } else { "" };
            Fail::new(
                if safe_fs::is_escape(&e) { 403 } else { 409 },
                format!(
                    "{} file(s) removed this time. {}. The remaining files stay listed.{waiting}",
                    removed.len(),
                    issue(&e, "delete bin member", &root.join(&from))
                ),
            )
        };
        if continuing_claim && claim_parent_changed(root, &claim, j.claim_parent) {
            return Err(failure(io::Error::from_raw_os_error(libc::ESTALE)));
        }
        if continuing_claim && !recorded_unlink {
            if let Ok(rebound) = proof.at_moved_name(root, &claim) { proof = rebound; }
        }
        let claimed = proof.inspect(&root, &claim, true).map_err(failure)?;
        if claimed == Seen::Other
            || (claimed == Seen::Absent && proof.inspect(root,&from,false).map_err(failure)? != if recorded_unlink {Seen::Absent} else {Seen::Match})
        {
            let j = item.files[i].journal.as_mut().unwrap();
            j.location = Location::Unknown;
            j.hold = true;
            checkpoint(app, &item)?;
            return Err(failure(io::Error::from_raw_os_error(libc::ESTALE)));
        }
        let mut shfs_claim = None;
        if claimed == Seen::Absent && !recorded_unlink {
            let parent = safe_fs::directory_id(root, root.join(&claim).parent().unwrap()).map_err(failure)?;
            let j = item.files[i].journal.as_mut().unwrap();
            j.claim_parent = Some(parent);
            j.intent = Intent::Claim { name: claim.clone() };
            checkpoint(app, &item)?;
            if shfs {
                let source = safe_fs::pinned(root, &root.join(&from)).map_err(failure)?;
                let target = source.path.with_file_name(Path::new(&claim).file_name().unwrap());
                let removal = proof.claim_shfs(&source.path, &target).map_err(failure)?;
                shfs_claim = Some((source, target, removal));
            } else {
                proof.move_to(root, &from, &claim).map_err(failure)?;
            }
        }
        if claim_parent_changed(root, &claim, item.files[i].journal.as_ref().unwrap().claim_parent) {
            return Err(failure(io::Error::from_raw_os_error(libc::ESTALE)));
        }
        if !recorded_unlink || claimed == Seen::Match {
            // A denied source unlink may leave both private names. A retry can
            // withdraw the bin name only when the persisted claim is its exact link.
            if continuing_claim && !recorded_unlink && claimed == Seen::Match && proof.inspect(root, &from, true).map_err(failure)? == Seen::Match {
                proof.withdraw_bin_link(root, &from, &claim).map_err(failure)?;
            }
            if proof.inspect(&root, &from, false).map_err(failure)? != Seen::Absent {
                return Err(failure(io::Error::other(
                    "The original bin name is occupied after claiming the file",
                )));
            }
            proof.require(root, &claim, false).map_err(failure)?;
            let j = item.files[i].journal.as_mut().unwrap();
            j.proof = proof.clone();
            j.intent = Intent::Unlink { name: claim.clone(), witness: shfs_claim.is_some() };
            checkpoint(app, &item)?;
            if let Some((source, target, removal)) = shfs_claim {
                proof.require_pinned(&target).map_err(failure)?;
                let reader = removal.unlink(&source.path, &target).map_err(failure)?;
                out.reader_held += usize::from(reader);
                if reader {
                    log(app, Level::Info, &format!("Removed {from}. Its space returns when the last reader closes."));
                }
            } else {
                let pinned = safe_fs::pinned(root, &root.join(&claim)).map_err(failure)?;
                proof.require_pinned(&pinned.path).map_err(failure)?;
                std::fs::remove_file(&pinned.path).map_err(failure)?;
            }
            out.bytes += proof.size;
            if proof.has_digest() { out.verification.sha256 += 1; } else { out.verification.metadata += 1; }
        }
        let f = &mut item.files[i];
        removed.push(f.rel.clone());
        let j = f.journal.as_mut().unwrap();
        j.location = Location::Deleted;
        j.intent = Intent::Idle;
        checkpoint(app, &item)?;
    }
    prune_bin(&root, &item.files);
    let kept = unlist(app, id);
    if let Err(e) = super::super::deleted_clips::add(app.core.db(), vid, &removed, super::super::js::now()) {
        log(app, Level::Warn, &format!("Could not record deleted clips: {e}"));
    }
    let mut deleted = item.clone();
    deleted.files.retain(|f| f.location() == Location::Deleted);
    app.core.on_deleted(vid, &deleted.json());
    Ok((out, kept))
}
