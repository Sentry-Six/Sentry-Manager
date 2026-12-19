//! runtime.js createConverterRuntime, for the server: the job store in
//! `<data>/converter-jobs`, the private temp folder `<temp>/sentry-six-converter`
//! (its real path), the verified-snapshot registry, the staging area and
//! the job service; start() recovers every unfinished job (deferred, then
//! all of them, none waiting for another to end) and shutdown() stops them so a
//! restart carries on.

use super::error::{CError, CResult};
use super::jobstore::JobStore;
use super::service::tools::{RealTools, Tools};
use super::service::{Options, Service};
use super::snapshot::Registry;
use super::staging::{self, Tx};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const ACTIVE_RECOVERY_STATES: [&str; 10] = ["discovering", "waiting", "staging", "encoding", "writing-telemetry", "verifying", "copying", "replacing", "paused", "paused_network"];
pub const STAGING_CHUNK_BYTES: usize = 16 * 1024 * 1024;

pub struct RuntimeOptions {
    pub data_path: PathBuf,
    pub temp_path: PathBuf,
    pub ffmpeg: String,
    pub ffprobe: String,
    /// the Sentry USB checksum hook (staging beforeReplaceOriginal)
    pub before_replace_original: Option<staging::BeforeReplaceFn>,
    /// the tools (tests stand in their own); RealTools otherwise
    pub tools: Option<Arc<dyn Tools>>,
    /// changes to the service's options (tests: backoff, intervals)
    pub tune: Option<Box<dyn FnOnce(&mut Options)>>,
    /// kill points around job-file writes (the crash tests)
    pub hooks: Option<Arc<dyn super::jobstore::StoreHooks>>,
    /// the encoder planner behind the device list (tests: a fake probe)
    pub encoders: Option<Arc<dyn super::devices::Encoders>>,
    /// where the GPUs are found (tests: a fake /dev and /sys)
    pub discovery: Option<super::devices::Discovery>,
    /// GPU decode (Node's gpuDecode; false: the CPU decodes)
    pub gpu_decode: bool,
    /// clips the host holds back for now (Sentry USB copies in progress)
    pub hold_discovered: Option<Arc<dyn Fn(&Value, &Value) -> bool + Send + Sync>>,
    /// energy per benchmark level (the stats engine's RAPL reading)
    pub power_meter: Option<Arc<dyn super::benchmark::PowerMeter>>,
    /// the cheapest electricity rate is in force now (automatic conversion's off-peak window)
    pub is_cheap_now: Option<Arc<dyn Fn(i64) -> Option<bool> + Send + Sync>>,
    /// automatic conversion ticks on its own (false in tests)
    pub auto_timer: bool,
    /// the helper servers (nodes::main_side::Nodes): their devices as lanes,
    /// remote encodes, trust, slots and each one's vehicles first
    pub nodes: Option<Arc<dyn super::service::lanes::NodeLanes>>,
    /// the Recycle Bin, for an original a replace left beside its converted copy
    /// (leftovers.rs case c); None: such an original is kept and reported
    pub originals_bin: Option<Arc<dyn super::leftovers::OriginalsBin>>,
    /// whether a source folder is read-only for this server (AutoOptions::read_only)
    pub read_only: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    /// the vehicles' folders that moved (AutoOptions::moved_folders)
    pub moved_folders: Option<super::auto_convert::MovedFolders>,
    /// the free space beside an original (tests; None: asked of its share)
    pub replacement_free_space: Option<super::staging::FreeSpaceFn>,
    /// a helper server is being benchmarked: automatic conversion starts and resumes nothing
    pub node_benchmark: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl RuntimeOptions {
    pub fn new(data_path: PathBuf, temp_path: PathBuf, ffmpeg: &str, ffprobe: &str) -> RuntimeOptions {
        RuntimeOptions { data_path, temp_path, ffmpeg: ffmpeg.into(), ffprobe: ffprobe.into(), before_replace_original: None, tools: None, tune: None, hooks: None, encoders: None, discovery: None, gpu_decode: true, hold_discovered: None, power_meter: None, is_cheap_now: None, auto_timer: true, nodes: None, originals_bin: None, read_only: None, moved_folders: None, replacement_free_space: None, node_benchmark: None }
    }
}

pub struct Converter {
    pub service: Service,
    pub store: Arc<JobStore>,
    pub staging: Arc<Tx>,
    pub registry: Arc<Registry>,
    pub temp_path: PathBuf,
    started: Mutex<Option<Vec<Value>>>,
    pub converted_index: Arc<super::converted_index::ConvertedIndex>,
    /// the encoding devices (the `converter:devices` channel, lanes)
    pub devices: Arc<super::devices::Registry>,
    /// automatic conversion (the auto channels)
    pub auto: Arc<super::auto_convert::Auto>,
    /// the service's options, for the benchmark's isolated services
    template: Options,
    ffprobe: String,
    power_meter: Option<Arc<dyn super::benchmark::PowerMeter>>,
    bench: Arc<Bench>,
    shut: AtomicBool,
    /// the Encoder's Hardware panel's memory across polls (encoderStats.js)
    pub encoder_stats: super::stats::EncoderStats,
}

/// The benchmark running now (one at a time) and its services.
#[derive(Default)]
pub struct Bench {
    pub cancel: Mutex<Option<Arc<AtomicBool>>>,
    pub services: Mutex<Vec<Service>>,
}

impl Bench {
    pub fn active(&self) -> bool {
        self.cancel.lock().unwrap().is_some()
    }
}

/// hasActiveJob({ manualOnly })
pub fn has_active_job(service: &Service, manual_only: bool) -> bool {
    active_job(service, manual_only).is_some()
}

/// The first job that is not finished (its summary).
fn active_job(service: &Service, manual_only: bool) -> Option<Value> {
    service.list_summaries().unwrap_or_default().into_iter().find(|j| {
        !["completed", "failed", "cancelled"].contains(&j["state"].as_str().unwrap_or(""))
            && !(j["state"] == "paused" && j["recovery"]["action"] == "manual-intervention")
            && !(manual_only && (j["autoConvert"] == true || j["config"]["autoConvert"] == true))
    })
}

/// Once: the copies earlier versions made in a separate folder, from the job records (the newest
/// job first), so one whose original was replaced since is made again too.
pub(super) fn remember_earlier_copies(service: &Service, copies: &super::separate_copies::SeparateCopies, jobs: &[Arc<Value>]) {
    if copies.seeded() {
        return;
    }
    let mut list: Vec<&Arc<Value>> = jobs.iter().filter(|j| j["config"]["outputMode"] == "separate").collect();
    list.sort_by_key(|j| std::cmp::Reverse(j["updatedAt"].as_i64().unwrap_or(0)));
    for id in list.iter().filter_map(|j| j["id"].as_str()) {
        if service.0.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let Ok(Some(m)) = service.0.o.store.load(id) else { continue };
        for item in m.items.iter().filter(|i| i.state() == super::jobstore::states::ItemState::Completed) {
            let v = item.value();
            if v["kind"] != "video" || !v["outputPath"].is_string() {
                continue;
            }
            if let (Some(source), Some(size)) = (v["sourceBytes"].as_u64(), v["outputBytes"].as_u64().filter(|n| *n > 0)) {
                copies.seed(&super::service::output_path(m.config(), &v), source, size);
            }
        }
    }
    copies.seeding_done();
}

impl Converter {
    pub fn open(o: RuntimeOptions) -> CResult<Converter> {
        if !o.data_path.is_absolute() || !o.temp_path.is_absolute() {
            return Err(CError::type_error("userDataPath and tempPath must be absolute"));
        }
        let jobs_root = o.data_path.join("converter-jobs");
        std::fs::create_dir_all(&jobs_root)?;
        let temp_path = std::fs::canonicalize(&o.temp_path)?;
        let temp_root = temp_path.join("sentry-six-converter");
        std::fs::create_dir_all(&temp_root)?;
        let registry = Arc::new(Registry::new(temp_path.clone()));
        let store = JobStore::new(&jobs_root)?;
        let store = Arc::new(match o.hooks {
            Some(h) => store.with_hooks(h),
            None => store,
        });
        let staging = Arc::new(
            Tx::new(
                staging::Options { temp_root: temp_root.clone(), chunk_size: STAGING_CHUNK_BYTES, max_active_leases: super::contracts::CONCURRENCY_MAX as usize, before_replace_original: o.before_replace_original, replacement_free_space: o.replacement_free_space },
                registry.clone(),
            )
            .map_err(|e| CError::new(&e.code, e.message))?,
        );
        let planner = Arc::new(super::planner::Planner::new(super::process::BoundedRunner::host(), "linux", &o.ffmpeg));
        let planner_for_pictures: Arc<dyn super::devices::Encoders> = match &o.encoders {
            Some(e) => e.clone(),
            None => planner.clone(),
        };
        let tools: Arc<dyn Tools> = match o.tools {
            Some(t) => t,
            None => Arc::new(RealTools::with_planner(&o.ffmpeg, &o.ffprobe, registry.clone(), planner.clone())),
        };
        let encoders: Arc<dyn super::devices::Encoders> = o.encoders.unwrap_or(planner);
        let mut discovery = o.discovery.unwrap_or_else(|| super::devices::Discovery::new(Some(Arc::new(super::process::BoundedRunner::host()))));
        if discovery.name_of.is_none() {
            discovery.name_of = Some(super::devices::stats_name_of());
        }
        let mut reg = super::devices::Registry::new(discovery, encoders);
        if let Some(n) = o.nodes.clone() {
            reg.remote_nodes = Some(Arc::new(move || n.list_checked()));
        }
        let devices = Arc::new(reg);
        // clips known to be converted already (an optimisation only)
        let converted_index = super::converted_index::ConvertedIndex::new(super::converted_index::Options::new(o.data_path.join("converter-index").join("converted-clips.json")));
        converted_index.load();
        let mut so = Options::new(store.clone(), staging.clone(), tools);
        so.converted_index = Some(converted_index.clone());
        so.separate_copies = Some(Arc::new(super::separate_copies::SeparateCopies::new(o.data_path.join("converter-index").join("separate-copies.jsonl"))));
        so.originals_bin = o.originals_bin.clone();
        let d2 = devices.clone();
        so.resolve_device = Some(Arc::new(move |id: &str| d2.resolve_device(id)));
        let d3 = devices.clone();
        so.default_device = Some(Arc::new(move |codec: &str| d3.default_device(codec)));
        if o.gpu_decode {
            so.decode_accel = Some(Arc::new(|encoder: &str, zero_copy: bool, device: Option<&super::planner::Device>| super::planner::decode_accel_args(encoder, "linux", None, zero_copy, device).ok().flatten()));
        }
        if let Some(n) = o.nodes.clone() {
            so.remote_nodes = Some(n.clone());
            let n2 = n.clone();
            so.set_node_slots = Some(Arc::new(move |id: &str, slots: &Value| n2.set_slots(id, slots)));
            // the pictures of a node's encode, decoded on this server's GPU when it has one
            let planner2 = planner_for_pictures.clone();
            let ffmpeg = o.ffmpeg.clone();
            let gpu = o.gpu_decode;
            so.compare_picture = Some(Arc::new(move |source: &str, candidate: &str, cancel: &Arc<AtomicBool>, duration: Option<f64>| {
                let accel: Option<Arc<dyn Fn() -> Option<Vec<String>> + Send + Sync>> = if gpu {
                    let p = planner2.clone();
                    Some(Arc::new(move || {
                        let e = p.select("h265", true).ok().flatten().filter(|e| e.hardware)?;
                        let dev = e.device.as_ref().filter(|d| d.kind != "cpu");
                        super::planner::decode_accel_args(&e.codec, "linux", None, false, dev).ok().flatten()
                    }))
                } else {
                    None
                };
                let decode = crate::nodes::picture::ffmpeg_decoder(crate::nodes::picture::ffmpeg_runner(ffmpeg.clone(), std::time::Duration::from_secs(30 * 60)), accel);
                let signal = crate::nodes::cancel::Cancel::new();
                let (c2, s2, done) = (cancel.clone(), signal.clone(), Arc::new(AtomicBool::new(false)));
                let d2 = done.clone();
                std::thread::spawn(move || {
                    while !d2.load(Ordering::SeqCst) {
                        if c2.load(Ordering::SeqCst) {
                            s2.abort();
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                });
                // fresh secure randomness for each window, drawn now that the node's output is back
                let mut random = crate::nodes::picture::unpredictable_fraction;
                let r = crate::nodes::picture::compare_pictures(Path::new(source), Path::new(candidate), &signal, &decode, duration, &mut random);
                done.store(true, Ordering::SeqCst);
                r
            }));
        }
        // skipDiscovered: clips an earlier automatic run handled, and clips the host holds back
        let hold = o.hold_discovered.clone();
        let auto_cell: Arc<std::sync::OnceLock<Arc<super::auto_convert::Auto>>> = Arc::new(std::sync::OnceLock::new());
        let held = move |c: &Value, d: &Value| hold.as_ref().is_some_and(|h| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(c, d))).unwrap_or(false));
        let held = Arc::new(held);
        let (cell, h2) = (auto_cell.clone(), held.clone());
        so.skip_discovered = Some(Arc::new(move |c: &Value, d: &Value| cell.get().is_some_and(|a| a.is_known(c, d)) || h2(c, d)));
        if let Some(t) = o.tune {
            t(&mut so);
        }
        let template = so.clone();
        let service = Service::new(so);
        let bench = Arc::new(Bench::default());
        let (s2, b2) = (service.clone(), bench.clone());
        *devices.encoding_now.lock().unwrap() = Some(Arc::new(move || b2.active() || !s2.active_encodes().is_empty()));
        // automatic conversion (its own jobs are not in the way: one per vehicle)
        let mut ao = super::auto_convert::AutoOptions::new(Arc::new(service.clone()), super::auto_convert::real_scanner(), o.data_path.join("converter-auto"));
        let (b3, node_benchmark) = (bench.clone(), o.node_benchmark.clone());
        let benchmarking: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || b3.active() || node_benchmark.as_ref().is_some_and(|f| f()));
        ao.benchmarking = benchmarking.clone();
        let (s3, b3) = (service.clone(), benchmarking.clone());
        ao.is_busy = Arc::new(move || b3() || has_active_job(&s3, true));
        let s5 = service.clone();
        ao.busy_with = Some(Arc::new(move || match active_job(&s5, true) {
            _ if benchmarking() => json!({ "why": "benchmark" }),
            Some(j) => json!({ "why": "busy", "sourceRoot": j["config"]["sourceRoot"], "state": j["state"] }),
            None => json!({ "why": "busy" }),
        }));
        let s6 = service.clone();
        ao.copy_outdated = Some(Arc::new(move |c: &Value, d: &Value| s6.copy_outdated(c, d)));
        ao.devices = Some(auto_devices(devices.clone()));
        let h3 = held.clone();
        ao.hold_discovered = Some(Arc::new(move |c: &Value, d: &Value| h3(c, d)));
        if let Some(n) = o.nodes.clone() {
            ao.node_priorities = Some(Arc::new(move || n.priorities()));
        }
        ao.is_cheap_now = o.is_cheap_now.clone();
        ao.read_only = o.read_only.clone();
        ao.moved_folders = o.moved_folders.clone();
        ao.timer = o.auto_timer;
        let auto = super::auto_convert::Auto::new(ao);
        let _ = auto_cell.set(auto.clone());
        // each verified clip leaves its empty snapshot folder: removed once a job ends
        let (s4, b4, t4) = (service.clone(), bench.clone(), temp_path.clone());
        let a4 = Arc::downgrade(&auto);
        // (at the start it is done once the jobs were listed, wire/converter.rs)
        let tidied = Arc::new(std::sync::atomic::AtomicU64::new(super::jobstore::now_ms()));
        service.subscribe(Arc::new(move |e: &super::service::Event| {
            if e["type"] == "snapshot" && ["completed", "failed", "cancelled"].contains(&e["snapshot"]["state"].as_str().unwrap_or("")) {
                // an automatic job that ended: the next one starts now, not at the next tick
                if let (Some(a), Some(id)) = (a4.upgrade(), e["jobId"].as_str()) {
                    a.job_ended(id);
                }
                let (s, b, t, last) = (s4.clone(), b4.clone(), t4.clone(), tidied.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    // (not once the converter has stopped)
                    if !s.0.shutting_down.load(Ordering::SeqCst) {
                        sweep_empty_snapshot_folders(&s, &b, &t);
                        // once a day: the records of old finished jobs
                        let now = super::jobstore::now_ms();
                        if last.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |at| (now.saturating_sub(at) >= 86_400_000).then_some(now)).is_ok() {
                            s.tidy_old_jobs();
                        }
                    }
                });
            }
        }));
        Ok(Converter { service, store, staging, registry, temp_path, started: Mutex::new(None), converted_index, devices, auto, template, ffprobe: o.ffprobe.clone(), power_meter: o.power_meter.clone(), bench, shut: AtomicBool::new(false), encoder_stats: Default::default() })
    }

    /// start(): every unfinished job reconciled, then recovered, each on its own thread; the
    /// jobs recovered, each as its snapshot without "items"
    pub fn start(&self) -> CResult<Vec<Value>> {
        let mut started = self.started.lock().unwrap();
        if let Some(r) = &*started {
            return Ok(r.clone());
        }
        let summaries = self.store.summaries()?;
        self.sweep_unreferenced_snapshot_folders(&summaries);
        let mut recovered = Vec::new();
        // (one job that cannot be recovered now, say its share is still reconnecting, does not hold
        // up the others or the converter: it is tried again in the background until it can be)
        let mut retry = Vec::new();
        for m in summaries.iter() {
            if !ACTIVE_RECOVERY_STATES.contains(&m["state"].as_str().unwrap_or("")) {
                continue;
            }
            let id = m["id"].as_str().unwrap_or("").to_string();
            match self.service.recover_snap(&id, true) {
                // (each job as recovered, without its clips: a 40,000-clip job's copy was kept for
                // the life of the app)
                Ok(snap) => recovered.push(Value::Object(snap.head().clone())),
                Err(e) => {
                    let code = e.code.as_deref().unwrap_or("RECOVERY_FAILED").to_string();
                    eprintln!("[CONVERTER] The interrupted job {id} could not be recovered yet ({code}); it is tried again");
                    // (the job file as it was left: once anything changes it, a Resume, Cancel or
                    // Discard by the user, it is no longer this thread's to recover)
                    let revision = self.store.load(&id).ok().flatten().map(|m| m.revision());
                    retry.push((id, revision));
                }
            }
        }
        // automatic conversion's settings and index before any automatic job resumes discovering
        // (the recovered jobs are held until continue_recovery)
        self.auto.start();
        let service = self.service.clone();
        let ids: Vec<String> = recovered.iter().filter_map(|s| s["id"].as_str().map(str::to_string)).collect();
        std::thread::spawn(move || {
            // (none waits for another to end: that can take days, or never come while it is paused
            // or its share is offline)
            for id in ids {
                let _ = service.continue_recovery(&id);
            }
            retry_recoveries(&service, retry);
        });
        let (service, jobs) = (self.service.clone(), summaries.clone());
        std::thread::spawn(move || {
            if let Some(copies) = service.0.o.separate_copies.clone() {
                remember_earlier_copies(&service, &copies, &jobs);
            }
        });
        sweep_empty_snapshot_folders(&self.service, &self.bench, &self.temp_path);
        self.sweep_leftover_snapshot_folders(&summaries);
        self.sweep_leftover_encodes(&summaries);
        *started = Some(recovered.clone());
        Ok(recovered)
    }

    /// every path a saved job (its summary) still names
    fn owned_paths(jobs: &[Arc<Value>]) -> Vec<PathBuf> {
        let mut owned = vec![];
        for job in jobs {
            let mut collect = |holder: &Value| {
                for v in holder.get("ownedPaths").and_then(Value::as_object).into_iter().flat_map(|o| o.values()) {
                    if let Some(p) = v.as_str() {
                        owned.push(super::owned::resolve(Path::new(p)));
                    }
                }
                for v in holder.get("ownedArtifacts").and_then(Value::as_object).into_iter().flat_map(|o| o.values()) {
                    if let Some(p) = v.get("path").and_then(Value::as_str) {
                        owned.push(super::owned::resolve(Path::new(p)));
                    }
                }
                if let Some(p) = holder.get("publicationArtifact").and_then(|a| a.get("path")).and_then(Value::as_str) {
                    owned.push(super::owned::resolve(Path::new(p)));
                }
            };
            collect(job);
            for item in job.get("items").and_then(Value::as_array).into_iter().flatten() {
                collect(item);
            }
        }
        owned
    }

    fn snapshot_folders(&self, older_than_ms: Option<u64>) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(&self.temp_path) else { return vec![] };
        let cutoff = older_than_ms.map(|ms| super::jobstore::now_ms().saturating_sub(ms) as f64);
        rd.filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(super::snapshot::SNAPSHOT_PREFIX))
            .filter(|e| {
                let Ok(st) = std::fs::symlink_metadata(e.path()) else { return false };
                st.is_dir() && !st.file_type().is_symlink() && cutoff.map_or(true, |c| super::jobstore::mtime_ms(&st) <= c)
            })
            .map(|e| e.path())
            .collect()
    }

    /// sweepUnreferencedSnapshotFolders: at startup nothing converts yet, so
    /// a verification folder no saved job records is a leftover
    fn sweep_unreferenced_snapshot_folders(&self, jobs: &[Arc<Value>]) {
        let owned = Self::owned_paths(jobs);
        let mut removed = 0;
        for folder in self.snapshot_folders(None) {
            let f = super::owned::resolve(&folder);
            if owned.iter().any(|o| *o == f || o.starts_with(&f)) {
                continue;
            }
            if std::fs::remove_dir_all(&folder).is_ok() {
                removed += 1;
            }
        }
        if removed > 0 {
            eprintln!("[CONVERTER] Removed {removed} leftover verification folder(s) from before the restart");
        }
    }

    /// sweepLeftoverSnapshotFolders: with no unfinished job, folders older than an hour
    fn sweep_leftover_snapshot_folders(&self, jobs: &[Arc<Value>]) {
        if jobs.iter().any(|j| !["completed", "failed", "cancelled"].contains(&j["state"].as_str().unwrap_or(""))) {
            return;
        }
        let owned = Self::owned_paths(jobs);
        let mut removed = 0;
        for folder in self.snapshot_folders(Some(60 * 60_000)) {
            let f = super::owned::resolve(&folder);
            if owned.iter().any(|o| *o == f || o.starts_with(&f)) {
                continue;
            }
            if std::fs::remove_dir_all(&folder).is_ok() {
                removed += 1;
            }
        }
        if removed > 0 {
            eprintln!("[CONVERTER] Removed {removed} leftover work folder(s) from an earlier session");
        }
    }

    /// sweepLeftoverEncodes: partial encodes no job names, older than an hour
    fn sweep_leftover_encodes(&self, jobs: &[Arc<Value>]) {
        let owned = Self::owned_paths(jobs);
        let root = self.staging.temp_root().to_path_buf();
        let Ok(rd) = std::fs::read_dir(&root) else { return };
        let cutoff = super::jobstore::now_ms().saturating_sub(60 * 60_000) as f64;
        let mut removed = 0;
        for e in rd.filter_map(|e| e.ok()) {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !["-encoded.mp4", "-encoded.mkv", "-encoded.mov"].iter().any(|x| name.ends_with(x)) {
                continue;
            }
            let file = super::owned::resolve(&e.path());
            if owned.contains(&file) {
                continue;
            }
            let Ok(st) = std::fs::symlink_metadata(&file) else { continue };
            if !st.is_file() || super::jobstore::mtime_ms(&st) > cutoff {
                continue;
            }
            if std::fs::remove_file(&file).is_ok() {
                removed += 1;
            }
        }
        if removed > 0 {
            eprintln!("[CONVERTER] Removed {removed} partial encode(s) left from an earlier stop");
        }
    }

    pub fn shutdown(&self) {
        self.shut.store(true, Ordering::SeqCst);
        self.auto.stop();
        self.cancel_benchmark();
        self.service.shutdown();
        self.converted_index.close();
    }

    /// every ffmpeg encoding right now, a benchmark's included (benchmark: true)
    pub fn active_encodes(&self) -> Vec<Value> {
        let mut out = self.service.active_encodes();
        for s in self.bench.services.lock().unwrap().iter() {
            for mut e in s.active_encodes() {
                e["benchmark"] = json!(true);
                out.push(e);
            }
        }
        out
    }

    /// something converts here right now (a GPU test encode then waits)
    pub fn encoding_now(&self) -> bool {
        self.bench.active() || !self.service.active_encodes().is_empty()
    }

    /// a benchmark runs now
    pub fn benchmark_running(&self) -> bool {
        self.bench.active()
    }

    pub fn cancel_benchmark(&self) {
        if let Some(c) = self.bench.cancel.lock().unwrap().as_ref() {
            c.store(true, Ordering::SeqCst);
        }
    }

    /// encoderBlock for GET /api/stats (OpsCtx::encoder_block): the jobs as
    /// this process holds them (summaries), every live encode, the slots
    pub fn encoder_block(&self, snapshot: &Value, energy: &Value) -> Value {
        let jobs = self.service.list_summaries().unwrap_or_default();
        let workers = self.active_encodes();
        let service = self.service.clone();
        let slots = move |id: &str| service.slots_of(id).map(|n| n as i64);
        self.encoder_stats.encoder_block(snapshot, &jobs, &workers, energy, Some(&slots))
    }

    /// devices(): the `converter:devices` answer
    pub fn devices_answer(&self) -> Result<Value, String> {
        let mut v = self.devices.devices()?;
        // how many CPU encodes run at once here, and why no more (service/cpu_gate.rs): the
        // pages say so under "Clips at once" when it is below the setting
        if let Value::Object(m) = &mut v {
            m.insert("cpuLimits".into(), self.service.cpu_limits());
        }
        Ok(v)
    }

    /// The owner set how many clips a node converts at once: the saved settings first (later jobs),
    /// then the jobs under way. An error when the settings could not be saved.
    pub fn set_node_count(&self, ids: &[String], n: i64) -> Result<(), String> {
        let kept = self.auto.set_node_count(ids, n);
        self.service.set_node_count(ids, n);
        kept
    }

    pub fn jobs_root(&self) -> &Path {
        self.store.root()
    }
}

/// sweepEmptySnapshotFolders: empty verification folders (older than a
/// minute) removed while nothing converts; rmdir never removes one that
/// still holds a file
pub fn sweep_empty_snapshot_folders(service: &Service, bench: &Bench, temp_path: &Path) {
    static SWEEPING: AtomicBool = AtomicBool::new(false);
    if SWEEPING.swap(true, Ordering::SeqCst) {
        return;
    }
    if !(has_active_job(service, false) || bench.active()) {
        if let Ok(rd) = std::fs::read_dir(temp_path) {
            let cutoff = super::jobstore::now_ms() as f64 - 60_000.0;
            for e in rd.filter_map(|e| e.ok()) {
                if !e.file_name().to_string_lossy().starts_with(super::snapshot::SNAPSHOT_PREFIX) {
                    continue;
                }
                let Ok(st) = std::fs::metadata(e.path()) else { continue };
                if !st.is_dir() || super::jobstore::mtime_ms(&st) > cutoff {
                    continue;
                }
                let _ = std::fs::remove_dir(e.path());
            }
        }
    }
    SWEEPING.store(false, Ordering::SeqCst);
}

// ---- the benchmark (runtime.js runBenchmark)

/// The Encoder benchmark's search for original clips (findBenchmarkClips)
pub const BENCHMARK_SCAN_LIMIT: usize = 500_000;
pub const BENCHMARK_HEADER_CHECKS: usize = 20_000;

/// What runBenchmark is asked (after the channel's checks).
#[derive(Debug, Clone)]
pub struct BenchRequest {
    pub codecs: Vec<String>,
    pub profile_id: String,
    pub bitrate_kbps: Option<Value>,
    pub quality_level: Option<Value>,
    pub verify_mode: String,
    pub source_root: Option<String>,
}

impl Converter {
    /// findBenchmarkClips(sourceRoot): originals left anywhere in a mostly
    /// converted archive, newest first by name, the largest inspected; at most 8
    pub fn find_benchmark_clips(&self, source_root: Option<&str>, cancel: &Arc<AtomicBool>) -> Vec<(PathBuf, String)> {
        let Some(root) = source_root.filter(|r| !r.is_empty()) else { return vec![] };
        let mut found: Vec<Value> = vec![];
        let r = super::scanner::scan(&json!({ "sourceRoot": root }), Some(cancel), None, &mut |d| {
            if d.value["kind"] == "video" {
                found.push(d.value);
            }
            found.len() < BENCHMARK_SCAN_LIMIT
        });
        if r.is_err() {
            return vec![];
        }
        let base = |v: &Value| Path::new(v["sourcePath"].as_str().unwrap_or("")).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        // (localeCompare, newest first; Tesla names hold only [a-z0-9_-])
        found.sort_by(|a, b| super::jobstore::locale_cmp(&base(b), &base(a)));
        let mut originals: Vec<Value> = vec![];
        let mut seen = std::collections::HashSet::new();
        let mut checked = 0;
        let mut at = 0;
        while at < found.len() && originals.len() < 24 && checked < BENCHMARK_HEADER_CHECKS {
            if cancel.load(Ordering::SeqCst) {
                return vec![];
            }
            let batch = &found[at..(at + 16).min(found.len())];
            checked += batch.len();
            let codecs: Vec<Option<&'static str>> = std::thread::scope(|s| {
                let hs: Vec<_> = batch
                    .iter()
                    .map(|item| {
                        s.spawn(move || {
                            let o = super::mp4_header::ReadOptions { size: item["sourceBytes"].as_u64(), cancel: Some(cancel), ..Default::default() };
                            super::mp4_header::read_mp4_video_codec(Path::new(item["sourcePath"].as_str().unwrap_or("")), &o).ok().flatten()
                        })
                    })
                    .collect();
                hs.into_iter().map(|h| h.join().ok().flatten()).collect()
            });
            for (i, item) in batch.iter().enumerate() {
                let n = base(item);
                if codecs[i] == Some("h264") && seen.insert(n) {
                    originals.push(item.clone());
                }
            }
            at += 16;
        }
        originals.sort_by(|a, b| b["sourceBytes"].as_f64().unwrap_or(0.0).partial_cmp(&a["sourceBytes"].as_f64().unwrap_or(0.0)).unwrap());
        let mut clips = vec![];
        for item in originals.iter().take(64) {
            let p = item["sourcePath"].as_str().unwrap_or("");
            match self.template.tools.inspect_video(p, cancel) {
                Ok(i) if i.codec == "h264" => {}
                _ => continue,
            }
            clips.push((PathBuf::from(p), base(item)));
            if clips.len() >= 8 {
                break;
            }
        }
        clips
    }

    fn count_frames(&self, target: &Path) -> i64 {
        let args: Vec<String> = ["-v", "error", "-select_streams", "v:0", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0"].iter().map(|s| s.to_string()).chain([target.to_string_lossy().to_string()]).collect();
        use super::process::Runner;
        let r = super::process::BoundedRunner::host().run(&self.ffprobe, &args, &super::process::RunOptions { timeout_ms: Some(60_000), ..Default::default() });
        r.ok().and_then(|r| r.stdout.trim().parse::<i64>().ok()).filter(|n| *n > 0).unwrap_or(0)
    }

    /// benchmarkLevelRunner: one level in an isolated job store, staging area and output folder
    fn run_level(&self, codec: &str, req: &BenchRequest, device: Option<&Value>, l: &super::benchmark::LevelRequest, cancel: &Arc<AtomicBool>) -> Result<Value, String> {
        let io = |e: std::io::Error| super::owned::code_of(&e).to_string();
        let staging_root = l.work_root.join("staging");
        std::fs::create_dir_all(&staging_root).map_err(io)?;
        std::fs::create_dir_all(l.work_root.join("output")).map_err(io)?;
        let store = Arc::new(JobStore::new(&l.work_root.join("jobs")).map_err(|e| e.code)?);
        let staging = Arc::new(Tx::new(staging::Options { temp_root: staging_root, chunk_size: STAGING_CHUNK_BYTES, max_active_leases: super::contracts::CONCURRENCY_MAX as usize, before_replace_original: None, replacement_free_space: None }, self.registry.clone()).map_err(|e| e.code)?);
        let mut so = self.template.clone();
        so.store = store;
        so.staging = staging;
        // (the benchmark converts temporary copies: never in the index)
        so.converted_index = None;
        so.separate_copies = None;
        so.skip_discovered = None;
        if let Some(d) = device.cloned() {
            // the GPU under test and no other
            so.resolve_device = Some(Arc::new(move |id: &str| if d["id"] == id { Some(d.clone()) } else { None }));
        }
        let svc = Service::new(so);
        self.bench.services.lock().unwrap().push(svc.clone());
        let mut config = json!({
            "sourceRoot": l.source_root, "destinationRoot": l.work_root.join("output"), "codec": codec, "profileId": req.profile_id
        });
        if req.profile_id == "custom" {
            config["bitrateKbps"] = req.bitrate_kbps.clone().unwrap_or(Value::Null);
        }
        if req.profile_id == "quality" {
            config["qualityLevel"] = req.quality_level.clone().unwrap_or(Value::Null);
        }
        let rest = json!({ "verifyMode": l.verify_mode.unwrap_or(&req.verify_mode), "networkMode": "direct", "outputMode": "separate", "includedGroups": ["RecentClips", "SavedClips", "SentryClips"], "replacementConfirmed": false, "concurrency": l.level });
        for (k, v) in rest.as_object().unwrap() {
            config[k] = v.clone();
        }
        if let Some(d) = device {
            config["lanes"] = json!([{ "device": d["id"], "concurrency": l.level }]);
        }
        let r = (|| -> Result<Value, String> {
            let id = svc.start(&config).map_err(|e| e.code.unwrap_or_else(|| "BENCHMARK_FAILED".into()))?;
            // a cancel of the benchmark cancels the level's job
            let done = Arc::new(AtomicBool::new(false));
            let (s2, c2, d2, id2) = (svc.clone(), cancel.clone(), done.clone(), id.clone());
            let watch = std::thread::spawn(move || {
                while !d2.load(Ordering::SeqCst) {
                    if c2.load(Ordering::SeqCst) {
                        let _ = s2.cancel(&id2);
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            });
            let out = svc.when_idle(&id).map_err(|e| e.code.unwrap_or_else(|| "BENCHMARK_FAILED".into()));
            done.store(true, Ordering::SeqCst);
            let _ = watch.join();
            out
        })();
        svc.shutdown();
        self.bench.services.lock().unwrap().retain(|s| !Arc::ptr_eq(&s.0, &svc.0));
        r
    }

    /// runBenchmark(request, onProgress): each requested codec in turn; with
    /// two or more GPUs every GPU by itself in turn
    pub fn run_benchmark(&self, req: &BenchRequest, on_progress: &(dyn Fn(Value) + Sync)) -> Result<Value, String> {
        if self.shut.load(Ordering::SeqCst) {
            return Err("SERVICE_SHUTDOWN".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut b = self.bench.cancel.lock().unwrap();
            if b.is_some() {
                return Err("BENCHMARK_ACTIVE".into());
            }
            if has_active_job(&self.service, false) {
                return Err("JOB_ACTIVE".into());
            }
            *b = Some(cancel.clone());
        }
        let r = self.run_benchmark_inner(req, on_progress, &cancel);
        let mut b = self.bench.cancel.lock().unwrap();
        if b.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
            *b = None;
        }
        r
    }

    fn run_benchmark_inner(&self, req: &BenchRequest, on_progress: &(dyn Fn(Value) + Sync), cancel: &Arc<AtomicBool>) -> Result<Value, String> {
        on_progress(json!({ "step": "scan" }));
        let clips = self.find_benchmark_clips(req.source_root.as_deref(), cancel);
        if clips.is_empty() {
            return Err("BENCHMARK_SOURCE_REQUIRED".into());
        }
        let total = req.codecs.len();
        let run_codecs = |select: &dyn Fn(&str) -> Option<super::planner::Selected>, device: Option<&Value>, progress: Value| -> Result<Vec<Value>, String> {
            let mut runs = vec![];
            for (index, current) in req.codecs.iter().enumerate() {
                let encoder = select(current);
                let Some(encoder) = encoder.filter(|e| device.is_none() || e.hardware) else {
                    runs.push(json!({ "codec": current, "error": "UNSUPPORTED", "encoder": null, "results": [], "best": null, "clips": 0 }));
                    continue;
                };
                let shown = json!({ "family": encoder.family, "codec": encoder.codec, "hardware": encoder.hardware });
                let level = |l: &super::benchmark::LevelRequest, c: &Arc<AtomicBool>| self.run_level(current, req, device, l, c);
                let progress = |step: Value| {
                    let mut m = step.as_object().cloned().unwrap_or_default();
                    m.insert("codec".into(), json!(current));
                    m.insert("codecIndex".into(), json!(index + 1));
                    m.insert("codecTotal".into(), json!(total));
                    for (k, v) in progress.as_object().into_iter().flatten() {
                        m.insert(k.clone(), v.clone());
                    }
                    on_progress(Value::Object(m));
                };
                let now = || super::jobstore::now_ms() as f64;
                let count = |p: &Path| self.count_frames(p);
                let out = super::benchmark::run_converter_benchmark(&super::benchmark::BenchOptions {
                    clips: clips.clone(),
                    run_level: &level,
                    count_frames: &count,
                    encoder: shown.clone(),
                    temp_root: self.staging.temp_root().to_path_buf(),
                    cancel: cancel.clone(),
                    on_progress: &progress,
                    now: &now,
                    power_meter: self.power_meter.clone(),
                    compare_verify_modes: vec!["quick".into(), "full".into()],
                });
                match out {
                    Ok(r) => {
                        let mut m = serde_json::Map::new();
                        m.insert("codec".into(), json!(current));
                        for (k, v) in r.as_object().unwrap() {
                            m.insert(k.clone(), v.clone());
                        }
                        runs.push(Value::Object(m));
                    }
                    Err(e) if e == "CANCELLED" || cancel.load(Ordering::SeqCst) => return Err(e),
                    Err(e) => runs.push(json!({ "codec": current, "error": e, "encoder": shown, "results": [], "best": null, "clips": 0 })),
                }
            }
            Ok(runs)
        };
        // Smallest (CPU only) encodes on this server's CPU, so that is what it measures
        let cpu_only = req.profile_id == super::contracts::SMALLEST_PROFILE_ID;
        // this server's own GPUs only: a helper server is not benchmarked from here
        let gpus: Vec<Value> = if cpu_only { vec![] } else { self.devices.look_up().unwrap_or_else(|_| self.devices.local_devices()).into_iter().filter(|d| d["kind"] != "cpu" && d["kind"] != "node").collect() };
        if cancel.load(Ordering::SeqCst) {
            return Err("CANCELLED".into());
        }
        if gpus.len() < 2 {
            let tools = self.template.tools.clone();
            let runs = run_codecs(&|c: &str| if cpu_only { tools.select_cpu_fallback(c).ok() } else { tools.select(c).ok() }, None, json!({}))?;
            let first = runs.iter().find(|r| r.get("error").is_none()).or(runs.first()).cloned().unwrap_or(json!({}));
            let mut m = first.as_object().cloned().unwrap_or_default();
            m.insert("codecs".into(), Value::Array(runs));
            return Ok(Value::Object(m));
        }
        let mut devices = vec![];
        for (i, gpu) in gpus.iter().enumerate() {
            let named = json!({ "id": gpu["id"], "name": gpu["name"] });
            let enc = self.devices.encoders.clone();
            let dev = super::devices::device_of(gpu);
            let codecs = run_codecs(&|c: &str| enc.select_for(c, &dev, true).ok().flatten(), Some(gpu), json!({ "device": named, "deviceIndex": i + 1, "deviceTotal": gpus.len() }))?;
            devices.push(json!({ "device": named, "codecs": codecs }));
        }
        Ok(json!({ "devices": devices }))
    }
}

/// The converter as a helper server's worker uses it (nodes::ctx::WorkerRuntime):
/// the encoder this server uses for a codec, the CPU encoder, its own
/// devices and the encoder one of them proves, whether it encodes now.
impl crate::nodes::ctx::WorkerRuntime for Converter {
    fn select_encoder(&self, family: &str) -> Result<Option<super::planner::Selected>, String> {
        self.devices.encoders.select(family, true)
    }
    fn cpu_encoder(&self, family: &str) -> Result<super::planner::Selected, String> {
        self.devices.encoders.select_cpu_fallback(family)
    }
    fn local_devices(&self) -> Option<Result<Vec<super::planner::Device>, String>> {
        Some(Ok(self.devices.local_devices().iter().map(super::devices::device_of).collect()))
    }
    fn select_encoder_for(&self, family: &str, device: &super::planner::Device, probe: bool) -> Option<Result<Option<super::planner::Selected>, String>> {
        Some(self.devices.encoders.select_for(family, device, probe))
    }
    fn encoding_now(&self) -> bool {
        Converter::encoding_now(self)
    }
}

/// The devices automatic jobs are planned on: this server's own when the paired nodes cannot be
/// read (logged by the nodes), as a job finds its devices, so a database error pauses no local job
/// (allocate takes a list it could not get as none, as Node does).
pub(crate) fn auto_devices(d: Arc<super::devices::Registry>) -> Arc<dyn Fn() -> Result<Vec<Value>, String> + Send + Sync> {
    Arc::new(move || Ok(d.recent_or_local()))
}

/// The interrupted jobs start() could not recover, tried again with a growing wait until each is
/// recovered and resumed, or the converter stops. Only a job whose paths cannot be inspected yet (a
/// share still reconnecting) is tried again; any other refusal is final and the job waits for the
/// user (Resume, Cancel or Discard), as it is.
fn retry_recoveries(service: &Service, mut ids: Vec<(String, Option<i64>)>) {
    let mut delay = service.0.o.backoff_initial_ms.saturating_mul(5).max(1);
    let max = service.0.o.backoff_max_ms.saturating_mul(10).max(delay);
    while !ids.is_empty() {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(delay);
        while std::time::Instant::now() < end {
            if service.0.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(delay.min(100)));
        }
        let mut still = Vec::new();
        for (id, revision) in ids {
            if service.0.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            // only the job as start() left it: not one the user has resumed, paused, cancelled or
            // discarded meanwhile (its recovery is theirs then)
            let left = match service.0.o.store.load(&id) {
                Ok(Some(m)) => revision.is_some_and(|r| r == m.revision()) && ACTIVE_RECOVERY_STATES.contains(&m.state().as_str()),
                Ok(None) => false,
                // (the job file not readable now: tried again later)
                Err(_) => {
                    still.push((id, revision));
                    continue;
                }
            };
            if !left {
                eprintln!("[CONVERTER] The interrupted job {id} changed since the restart; it is no longer tried again");
                continue;
            }
            match service.recover_snap(&id, true) {
                Ok(_) => {
                    eprintln!("[CONVERTER] The interrupted job {id} is recovered and carries on");
                    let _ = service.continue_recovery(&id);
                }
                Err(e) if e.code.as_deref() == Some("INSPECTION_FAILED") => still.push((id, revision)),
                Err(e) => eprintln!("[CONVERTER] The interrupted job {id} could not be recovered ({}); it waits for Resume, Cancel or Discard", e.code.as_deref().unwrap_or("RECOVERY_FAILED")),
            }
        }
        ids = still;
        delay = (delay.saturating_mul(2)).min(max);
    }
}
