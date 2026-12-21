//! The landed journal, not the catalog, drives content reads. A single low-priority
//! job key serializes them across vehicles. A completed member is its own checkpoint.
use super::*;

fn pending(f: &BinFile) -> bool {
    !f.pending
        && !f.conflict
        && f.journal.as_ref().is_some_and(|j| {
            j.location == Location::Bin
                && j.intent == Intent::Idle
                && !j.hold
                && (!j.proof.ready_for_expiry() || (!j.verified && j.proof.has_digest()))
        })
}

pub(super) fn enqueue(app: &Arc<App>, item: &BinItem) {
    if item.reason != "recovered"
        && item.files.iter().any(pending)
        && app.footage.proof_items.lock().unwrap().insert(item.id.clone())
    {
        schedule(app);
    }
}

fn schedule(app: &Arc<App>) {
    let worker = app.clone();
    app.jobs.submit("bin-content-proof", crate::jobs::Priority::Low, move || {
        let id = worker.footage.proof_items.lock().unwrap().pop_first();
        if let Some(id) = id {
            if let Err(e) = prove_item(&worker, &id) {
                log(&worker, Level::Warn, &format!("Recycle Bin proof for {id}: {}", e.message));
            }
        }
        // Let queued scans and codec probes run between recordings.
        if !worker.footage.proof_items.lock().unwrap().is_empty() {
            schedule(&worker);
        }
    });
}

fn prove_item(app: &App, id: &str) -> Res<()> {
    let Some(item) = app.core.db().bin_item(id)? else { return Ok(()) };
    let vid = &item.vehicle_id;
    for (index, member) in item.files.iter().enumerate().filter(|(_, f)| pending(f)) {
        let original = &member.journal.as_ref().unwrap().proof;
        let opened = with_lock(app, vid, || -> Res<_> {
            let Some(current) = app.core.db().bin_item(id)? else { return Ok(None) };
            if current.vehicle_id != *vid || current.files.get(index) != Some(member) {
                return Ok(None);
            }
            let (vehicle, _) = root_of(app, vid)?;
            let anchor = actions::check_storage(&vehicle, &current)?;
            Ok(Some(original.open_landed(&anchor.path, &member.bin_rel)))
        })?;
        let Some(opened) = opened else { continue };
        // With the member and parent pinned, release the vehicle lock for the read.
        // A concurrent restore or manual delete invalidates this candidate's checkpoint.
        let result = opened.and_then(|held| original.prove_landed(held));
        let saved = with_lock(app, vid, || -> Res<bool> {
            let Some(mut current) = app.core.db().bin_item(id)? else { return Ok(false) };
            if current.vehicle_id != *vid || current.files.get(index) != Some(member) {
                return Ok(false);
            }
            let (v, _) = root_of(app, vid)?;
            let mounted = actions::check_storage(&v, &current)?;
            let j = current.files[index].journal.as_mut().unwrap();
            match result.and_then(|proof| {
                proof.require(&mounted.path, &member.bin_rel, false)?;
                Ok(proof)
            }) {
                Ok(proof) => {
                    j.proof = proof;
                    j.verified = true;
                }
                Err(e) if e.raw_os_error() == Some(libc::ESTALE) || e.kind() == io::ErrorKind::NotFound => {
                    j.location = Location::Unknown;
                    j.hold = true;
                }
                Err(e) => return Err(Fail::new(503, issue(&e, "read landed file", &mounted.path.join(&member.bin_rel)))),
            }
            checkpoint(app, &current)?;
            Ok(true)
        });
        match saved {
            Ok(true) => app.core.announce("bin"),
            Ok(false) => {}
            Err(e) if e.status == 503 => log(app, Level::Warn, &e.message),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
