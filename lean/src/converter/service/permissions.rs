//! Folder inventory is advisory. Admission and retries use the folders of the
//! actual clips, and a permission pause is persisted only after workers drain.
use super::*;
use super::super::{folder_access::{self, Ask, FolderChecks, Report}, jobstore::Item};
use std::collections::HashSet;

const FOLDER_RESCAN: std::time::Duration = std::time::Duration::from_secs(300);

fn folder_wait(item: &Item) -> bool {
    item.state() == ItemState::Skipped && item.str("resultCode").as_deref() == Some("folder-not-writable")
}

fn retry_wait(item: &Item) -> bool {
    folder_wait(item) || (item.state() == ItemState::Skipped && item.str("resultCode").as_deref() == Some("clip-in-use"))
}

fn warning(report: &Report) -> Value {
    if report.has_warning() || report.storage.is_some() { json!(report) } else { Value::Null }
}

pub(super) struct FolderPart {
    id: String,
    pub(super) run: String,
    config: Value,
    waits: Vec<Arc<Item>>,
}

impl Service {
    /// Completed parts with outstanding permission waits keep the original
    /// item ids and ownership journals. A new part never adopts their files.
    pub(super) fn folder_parts(&self, config: &Value, run: Option<&str>) -> SResult<Vec<FolderPart>> {
        if run.is_none() && config["autoConvert"] != true { return Ok(Vec::new()); }
        let mut parts = Vec::new();
        for job in self.0.o.store.summaries().map_err(Fail::from)? {
            let Some(owner) = job["folderWaitRun"].as_str() else { continue };
            if job["state"] != "completed" { continue; }
            if let Some(run) = run {
                if run != owner { continue; }
            } else if job["config"]["autoConvert"] != true
                || super::super::auto_convert::setup_key(&job["config"]) != super::super::auto_convert::setup_key(config) {
                continue;
            }
            let id = job["id"].as_str().ok_or_else(|| service_error("INVALID_MANIFEST"))?;
            let page = self.0.o.store.load(id).map_err(Fail::from)?.ok_or_else(|| service_error("JOB_NOT_FOUND"))?;
            if page.state() != JobState::Completed || page.str("folderWaitRun") != Some(owner)
                || (page.config()["autoConvert"] == true) != (config["autoConvert"] == true)
                || super::super::auto_convert::setup_key(page.config()) != super::super::auto_convert::setup_key(config) {
                continue;
            }
            // A later automatic run can use different verification settings.
            // Never reopen an older Quick job to do work now requested as Full.
            if config["autoConvert"] == true && (page.config().get("verifyByGroup") != config.get("verifyByGroup")
                || page.config()["verifyMode"] != config["verifyMode"]) {
                continue;
            }
            let waits = page.items.iter().filter(|i| folder_wait(i)).cloned().collect::<Vec<_>>();
            if !waits.is_empty() {
                parts.push(FolderPart { id: id.to_owned(), run: owner.to_owned(), config: page.config().clone(), waits });
            }
        }
        Ok(parts)
    }

    pub(super) fn reserved_folder_paths(parts: &[FolderPart]) -> HashSet<String> {
        parts.iter().flat_map(|p| &p.waits).filter_map(|i| i.str("relativePath")).collect()
    }

    fn ready_part<'a>(&self, parts: &'a [FolderPart]) -> SResult<Option<&'a FolderPart>> {
        for part in parts {
            let mut checks = FolderChecks::default();
            for item in &part.waits {
                if self.can_release(&part.config, &item.value(), &mut checks) {
                    if ownership_of(&item.value()).paths.is_empty() { return Ok(Some(part)); }
                    let rt = self.ensure_runtime(&part.id)?;
                    let cleaned = self.clean_folder_wait(&rt, item)?;
                    self.forget_finished(&rt);
                    if cleaned { return Ok(Some(part)); }
                }
            }
        }
        Ok(None)
    }

    /// After forward discovery has drained, return to a part that can retry.
    /// If every remaining folder is still locked, one part owns the ordinary
    /// permission pause and observes repairs in the other parts on Resume.
    pub(super) fn resume_folder_part(&self, config: &Value, parts: &[FolderPart], report: &Report) -> SResult<Option<String>> {
        let Some(first) = parts.first() else { return Ok(None) };
        let known = Self::reserved_folder_paths(parts);
        if self.undiscovered_folder_work(config, &known)? == Some(true) { return Ok(None); }
        let page = self.ready_part(parts)?.unwrap_or(first);
        let rt = self.ensure_runtime(&page.id)?;
        self.wait_idle(&rt);
        let rt = self.live_runtime(&page.id)?;
        let ready = self.ready_folder_items(&rt, &rt.manifest(), &mut FolderChecks::default(), &HashSet::new())?;
        let reopen = Patch::new().state(JobState::Waiting).set("summary", Value::Null)
            .set("folderRetryPass", json!(rt.manifest().revision() + 1))
            .set("summaryDismissed", json!(false)).set("moreAfter", config["resumeAfter"].clone());
        self.release_folder_items(&rt, &ready, report, reopen)?;
        self.relaunch_async(&rt);
        self.emit(&rt, "resumed", vec![]);
        Ok(Some(page.id.clone()))
    }

    fn work_outside_page(&self, m: &Manifest, parts: &[FolderPart]) -> SResult<Option<bool>> {
        if self.ready_part(parts)?.is_some() { return Ok(Some(true)); }
        let mut config = m.config().clone();
        if let Some(after) = m.str("moreAfter") { config["resumeAfter"] = json!(after); }
        else if m.get("discoveryComplete") != Some(&Value::Bool(false))
            && !(m.str("folderWaitRun").is_some() && config["autoConvert"] == true) { return Ok(None); }
        let mut known = Self::reserved_folder_paths(parts);
        known.extend(m.items.iter().filter_map(|i| i.str("relativePath")));
        self.undiscovered_folder_work(&config, &known)
    }

    fn undiscovered_folder_work(&self, config: &Value, known: &HashSet<String>) -> SResult<Option<bool>> {
        folder_access::discovery_access(&folder_access::job_eligibility(config), |clip| {
            known.contains(clip.value["relativePath"].as_str().unwrap_or(""))
                || self.0.o.skip_discovered.as_ref().is_some_and(|skip| skip(config, &clip.value))
                || self.0.o.converted_index.as_ref().is_some_and(|index| {
                    let mut item = clip.value.clone();
                    item["ino"] = json!(clip.ino);
                    index.has(&item).is_some()
                })
        })
    }

    pub(super) fn start_folder_report(&self, config: &Value, parts: &[FolderPart]) -> SResult<Report> {
        let report = folder_access::job_report(config, Ask::Sample);
        if let Some(error) = report.storage_refusal() { return Err(error); }
        if report.root_blocked || (parts.is_empty() && report.has_warning() && self.undiscovered_folder_work(config, &HashSet::new())? == Some(false)) {
            return Err(report.refusal());
        }
        Ok(report)
    }

    pub(super) fn recheck_run_storage(&self, rt: &Arc<Runtime>, config: &Value) -> SResult<()> {
        if let Some(report) = folder_access::recheck_storage(config) {
            self.record_folder_warning(rt, &report)?;
            if let Some(error) = report.storage_refusal() { return Err(error); }
        }
        Ok(())
    }

    fn record_folder_warning(&self, rt: &Arc<Runtime>, report: &Report) -> SResult<()> {
        let value = warning(report);
        self.update(rt, |s| {
            (s.manifest.get("folderWarning").unwrap_or(&Value::Null) != &value)
                .then(|| Patch::new().set("folderWarning", value))
        })?;
        Ok(())
    }

    pub(super) fn refresh_folder_warning(&self, rt: &Arc<Runtime>, denied: bool) -> SResult<()> {
        let Ok(mut last) = rt.folder_scan_at.try_lock() else { return Ok(()) };
        if last.elapsed() >= FOLDER_RESCAN || (denied && !folder_access::names_folders(rt.lock().manifest.get("folderWarning"))) {
            let config = rt.lock().manifest.config().clone();
            self.record_folder_warning(rt, &folder_access::job_report(&config, Ask::Nothing))?;
            *last = std::time::Instant::now();
        }
        Ok(())
    }

    pub(super) fn folder_preflight(&self, rt: &Arc<Runtime>, item: &Value) -> SResult<()> {
        self.refresh_folder_warning(rt, false)?;
        let config = rt.lock().manifest.config().clone();
        folder_access::try_item(&config, item)
    }

    /// Select only repaired skips, in manifest order. Completed and otherwise
    /// skipped items keep their original records, counters and index entries.
    fn ready_folder_items(&self, rt: &Arc<Runtime>, m: &Manifest, checks: &mut FolderChecks, tried: &HashSet<String>) -> SResult<HashSet<String>> {
        let mut ready = HashSet::new();
        for item in m.items.iter().filter(|i| retry_wait(i) && !tried.contains(i.id())) {
            if self.can_release(m.config(), &item.value(), checks) && self.clean_folder_wait(rt, item)? {
                ready.insert(item.id().to_owned());
            }
        }
        Ok(ready)
    }

    // Permission can be lost after a proved share copy was prepared. Its
    // journal and snapshot remain authoritative until guarded cleanup succeeds.
    fn clean_folder_wait(&self, rt: &Arc<Runtime>, item: &Item) -> SResult<bool> {
        let before = ownership_of(&item.value());
        if before.paths.is_empty() { return Ok(true); }
        let paths: Vec<_> = before.paths.values().filter_map(Value::as_str).collect();
        let _held = self.0.o.staging.hold(&paths);
        let cleanup = self.cleanup_ownership(rt, item.id(), Some(&before), None, true);
        let after = cleanup.own;
        self.update(rt, |s| {
            let items = with_item(&s.manifest, item.id(), |v| merge(v, &vec![
                ("ownedPaths", Some(Value::Object(after.paths.clone()))),
                ("ownedArtifacts", Some(Value::Object(after.arts.clone()))),
                ("publicationArtifact", after.publication.clone()),
            ]));
            Some(patch_terminal_ownership(Patch::new().items(items), &s.manifest, &before, &after))
        })?;
        Self::set_ownership(rt, item.id(), None);
        Ok(cleanup.cleaned)
    }

    fn can_release(&self, config: &Value, item: &Value, checks: &mut FolderChecks) -> bool {
        // The worker applies changed automatic keep rules before admission.
        (config["autoConvert"] == true && self.0.o.skip_discovered.as_ref().is_some_and(|skip| skip(config, item)))
            || checks.allows(config, item)
    }

    // Old builds blamed young folders even when another batch was writable.
    // Refresh the persisted warning on startup without claiming the scheduler's
    // window, requeueing an item, or touching any interrupted publication.
    pub(super) fn refresh_recovered_folder_pause(&self, rt: &Arc<Runtime>, m: &Manifest) -> SResult<()> {
        if m.config()["autoConvert"] != true || !folder_access::scoped(m.config()) { return Ok(()); }
        let mut report = folder_access::job_report(m.config(), Ask::Refused);
        let mut checks = FolderChecks::default();
        let runnable = !report.root_blocked && report.storage_refusal().is_none() &&
            (m.items.iter().any(|i| (retry_wait(i) || i.state().is_in_flight()) && self.can_release(m.config(), &i.value(), &mut checks))
                || self.work_outside_page(m, &[]).ok().flatten() == Some(true));
        // (with what a share's server refused in the checks just now)
        if !runnable && !report.has_warning() { report = folder_access::job_report(m.config(), Ask::Nothing); }
        let block = if runnable { Value::Null } else { json!(&report) };
        let reason = if runnable { json!(FOLDER_WORK_READY) } else { Value::Null };
        let warning = warning(&report);
        self.update(rt, |s| {
            let changed = [("permissionBlock", &block), ("pauseReason", &reason), ("folderWarning", &warning)].iter()
                .any(|(field, value)| s.manifest.get(field).unwrap_or(&Value::Null) != *value);
            changed.then(|| Patch::new().set("permissionBlock", block).set("pauseReason", reason).set("folderWarning", warning))
        })?;
        Ok(())
    }

    fn release_folder_items(&self, rt: &Arc<Runtime>, ready: &HashSet<String>, report: &Report, patch: Patch) -> SResult<()> {
        let value = warning(report);
        let mut queued = vec![];
        self.update(rt, |s| {
            if patch.top.is_empty() && ready.is_empty() && s.manifest.get("permissionBlock").is_none() && s.manifest.str("pauseReason") != Some(FOLDER_WORK_READY)
                && s.manifest.get("folderWarning").unwrap_or(&Value::Null) == &value { return None; }
            let mut patch = patch.set("permissionBlock", Value::Null).set("folderWarning", value);
            if s.manifest.str("pauseReason") == Some(FOLDER_WORK_READY) { patch = patch.set("pauseReason", Value::Null); }
            if !ready.is_empty() {
                let pass = patch.top.get("folderRetryPass").or(s.manifest.get("folderRetryPass")).cloned();
                patch = patch.items(s.manifest.items.iter().map(|item| {
                    if retry_wait(item) && ready.contains(item.id()) {
                        queued.push(item.id().to_owned());
                        ItemIn::Raw(merge(&item.value(), &vec![("state", Some(ItemState::Queued.into())), ("failure", None),
                            ("resultCode", None), ("folderRetryPass", pass.clone())]))
                    } else { ItemIn::Trusted(item.clone()) }
                }).collect());
            }
            Some(patch)
        })?;
        let mut s = rt.lock();
        if s.running { s.queue.extend(queued); }
        Ok(())
    }

    pub(super) fn prepare_folder_resume(&self, rt: &Arc<Runtime>) -> SResult<()> {
        let m = rt.manifest();
        let mut report = folder_access::job_report(m.config(), Ask::Refused);
        if let Some(error) = report.storage_refusal() {
            self.record_folder_warning(rt, &report)?;
            return Err(error);
        }
        let mut checks = FolderChecks::default();
        let ready = self.ready_folder_items(rt, &m, &mut checks, &HashSet::new())?;
        let mut blocked = report.root_blocked;
        if !blocked && ready.is_empty() && (report.has_warning() || m.items.iter().any(|i| folder_wait(i))) {
            let remaining = m.items.iter().filter(|i| i.state().is_in_flight());
            let mut access = m.items.iter().any(|i| folder_wait(i)).then_some(false);
            for item in remaining {
                let allowed = self.can_release(m.config(), &item.value(), &mut checks);
                access = Some(allowed);
                if allowed { break; }
            }
            if access != Some(true) {
                let parts = self.folder_parts(m.config(), Some(m.str("folderWaitRun").unwrap_or(m.id())))?;
                access = self.work_outside_page(&m, &parts)?.or(access);
            }
            blocked = access == Some(false);
        }
        if blocked {
            if !report.has_warning() { report = folder_access::job_report(m.config(), Ask::Nothing); }
            let value = warning(&report);
            self.update(rt, |s| {
                let mut patch = Patch::new().set("folderWarning", value.clone());
                let was_ready = s.manifest.str("pauseReason") == Some(FOLDER_WORK_READY);
                if was_ready || s.manifest.get("permissionBlock").is_some() {
                    patch = patch.set("permissionBlock", json!(&report)).set("pauseReason", Value::Null);
                }
                (was_ready || s.manifest.get("folderWarning") != Some(&value) ||
                    s.manifest.get("permissionBlock").is_some_and(|v| v != &json!(&report))).then_some(patch)
            })?;
            return Err(report.refusal());
        }
        *rt.folder_scan_at.lock().unwrap() = std::time::Instant::now();
        self.release_folder_items(rt, &ready, &report, Patch::new())
    }

    /// Recheck waits at the drain boundary. A folder may already have been
    /// repaired while workers were busy elsewhere.
    pub(super) fn retry_repaired_at_drain(&self, rt: &Arc<Runtime>) -> SResult<()> {
        // A filesystem can reject a write despite its access check. Retry each
        // clip at most once per run, including repairs made during other retries.
        let mut tried = HashSet::new();
        loop {
            let m = rt.manifest();
            {
                let s = rt.lock();
                if s.stopped() || s.pause_requested || s.recovery_required || s.halted || m.state().is_terminal() { return Ok(()); }
            }
            let ready = self.ready_folder_items(rt, &m, &mut FolderChecks::default(), &tried)?;
            if ready.is_empty() { return Ok(()); }
            let report = folder_access::job_report(m.config(), Ask::Nothing);
            if report.root_blocked || report.storage_refusal().is_some() { return Ok(()); }
            self.release_folder_items(rt, &ready, &report, Patch::new())?;
            tried.extend(ready);
            self.consume(rt)?;
        }
    }

    fn folder_continuation(&self, m: &Manifest, waiting: bool, user_paused: bool) -> SResult<Option<Patch>> {
        let run = m.str("folderWaitRun").unwrap_or(m.id());
        let parts = self.folder_parts(m.config(), Some(run))?;
        if !waiting || (!user_paused && self.work_outside_page(m, &parts)? == Some(true)) {
            let mut patch = Patch::new().set("folderWaitRun", if waiting { json!(run) } else { Value::Null });
            // A final forward page still has an earlier wait page to revisit.
            // The ordinary next-part path handles scheduling and window rules.
            if (waiting || !parts.is_empty()) && m.str("moreAfter").is_none() {
                let cursor = m.items.last().and_then(|i| i.str("relativePath")).or(m.config()["resumeAfter"].as_str().map(String::from));
                if let Some(cursor) = cursor { patch = patch.set("moreAfter", json!(cursor)); }
            } else if !waiting && parts.is_empty() && m.str("moreAfter").is_some() && self.work_outside_page(m, &parts)? != Some(true) {
                patch = patch.set("moreAfter", Value::Null);
            }
            return Ok(Some(patch));
        }
        Ok(None)
    }

    pub(super) fn finish_folder_wait(&self, rt: &Arc<Runtime>, m: &Manifest) -> SResult<Option<Patch>> {
        let waiting = m.items.iter().any(|i| folder_wait(i));
        if !waiting && m.str("folderWaitRun").is_none() { return Ok(Some(Patch::new())); }
        let user_paused = rt.lock().pause_requested;
        match self.folder_continuation(m, waiting, user_paused) {
            Ok(Some(next)) => return Ok(Some(next)),
            Ok(None) => {}
            // A missing manifest or an offline share cannot prove the run is
            // finished. Keep the cursor and every permission wait for Resume.
            Err(error) => log_line(format!("[CONVERTER] Job {} could not check remaining folder work: {error}", m.id())),
        }
        let report = folder_access::job_report(m.config(), Ask::Nothing);
        self.update(rt, |s| {
            let mut patch = Patch::new().state(JobState::Paused).set("activeItemId", Value::Null)
                .set("folderWarning", warning(&report));
            // A pause already claimed by the user must wait for their Resume.
            if !s.pause_requested { patch = patch.set("permissionBlock", json!(&report)); }
            Some(patch)
        })?;
        self.emit(rt, "paused", vec![]);
        Ok(None)
    }
}
