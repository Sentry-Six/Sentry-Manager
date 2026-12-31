//! test/lanes.test.js (with test/fixtures/lanesHarness.js): which GPU each
//! clip encodes on, how many run at once per GPU, lanes changed live, the
//! decode tiers per GPU, and the runtime's device list. ffmpeg is a small
//! shell script the test controls (hold an encode, finish it, fail it); the
//! encoder planner is the real one over a fake probe runner.

use super::super::devices::{Discovery, Encoders, Registry};
use super::super::planner::{Device, Planner, Selected};
use super::super::process::{ProcResult, RunOptions, Runner};
use super::super::runtime::{Converter, RuntimeOptions};
use super::super::testutil::{tempdir, TempDir};
use super::tools::{Inspected, Tools, VerifyRequest};
use super::Service;
use crate::converter::error::{CError, CResult};
use crate::converter::timeline::Timeline;
use crate::converter::verifier::Verdict;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub fn arc() -> Value {
    json!({ "id": "pci:0000:03:00.0", "kind": "dri", "vendor": "intel", "name": "Intel Arc A380", "node": "/dev/dri/renderD129", "index": null, "pci": "0000:03:00.0" })
}
pub fn uhd() -> Value {
    json!({ "id": "pci:0000:00:02.0", "kind": "dri", "vendor": "intel", "name": "Intel UHD Graphics 770", "node": "/dev/dri/renderD128", "index": null, "pci": "0000:00:02.0" })
}
pub fn t400() -> Value {
    json!({ "id": "pci:0000:01:00.0", "kind": "nvidia", "vendor": "nvidia", "name": "NVIDIA T400", "node": null, "index": 0, "pci": "0000:01:00.0" })
}
pub fn cpu() -> Value {
    super::super::devices::cpu_device()
}
const MISSING: &str = "pci:0000:09:00.0";
const ADVERTISED: [&str; 8] = ["libx265", "libsvtav1", "hevc_nvenc", "av1_nvenc", "hevc_qsv", "av1_qsv", "hevc_vaapi", "av1_vaapi"];
const ARC_NODE: &str = "/dev/dri/renderD129";
const UHD_NODE: &str = "/dev/dri/renderD128";

/// gpuOf(args): a render node, an NVIDIA index or none
pub fn gpu_of(args: &[String]) -> Option<String> {
    let at = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    if let Some(g) = at("-gpu") {
        return Some(format!("nvidia{g}"));
    }
    if let Some(d) = at("-init_hw_device") {
        if let Some(c) = d.split(',').find_map(|p| p.strip_prefix("child_device=")) {
            return Some(c.to_string());
        }
    }
    at("-vaapi_device")
}

pub type Works = Arc<dyn Fn(&str, &[String]) -> Option<bool> + Send + Sync>;
pub type OnVerify = Arc<dyn Fn(&VerifyRequest) + Send + Sync>;

/// desktopWorks: QSV on the Arc and (H.265 only) on the UHD 770, also the
/// default GPU without device arguments; NVENC on the T400. No VA-API.
pub fn desktop_works() -> Works {
    Arc::new(|encoder: &str, args: &[String]| {
        if encoder.starts_with("lib") {
            return Some(true);
        }
        let gpu = gpu_of(args);
        if encoder.ends_with("_qsv") {
            if gpu.as_deref() == Some(ARC_NODE) {
                return Some(true);
            }
            if gpu.as_deref() == Some(UHD_NODE) || gpu.is_none() {
                return Some(encoder == "hevc_qsv");
            }
            return Some(false);
        }
        if encoder.ends_with("_nvenc") {
            return Some(gpu.as_deref() == Some("nvidia0"));
        }
        Some(false)
    })
}

/// The probe runner the planner uses (None from `works`: a timeout).
pub struct FakeProbe {
    pub works: Works,
    pub calls: AtomicUsize,
    /// what ffmpeg -encoders lists (ADVERTISED when None)
    pub advertised: Option<Vec<String>>,
}
impl Runner for FakeProbe {
    fn run(&self, _c: &str, args: &[String], _o: &RunOptions) -> Result<ProcResult, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if args.iter().any(|a| a == "-encoders") {
            let list: Vec<String> = self.advertised.clone().unwrap_or_else(|| ADVERTISED.iter().map(|s| s.to_string()).collect());
            return Ok(ProcResult { status: Some(0), stdout: list.iter().map(|n| format!(" V..... {n}  x")).collect::<Vec<_>>().join("\n"), ..Default::default() });
        }
        let enc = args.iter().position(|a| a == "-c:v").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
        Ok(match (self.works)(&enc, args) {
            None => ProcResult { status: None, timed_out: true, ..Default::default() },
            Some(true) => ProcResult { status: Some(0), ..Default::default() },
            Some(false) => ProcResult { status: Some(1), stderr: "not here".into(), ..Default::default() },
        })
    }
}

impl Runner for Arc<FakeProbe> {
    fn run(&self, c: &str, a: &[String], o: &RunOptions) -> Result<ProcResult, String> {
        (**self).run(c, a, o)
    }
}

fn sample_timeline() -> Timeline {
    static T: OnceLock<Timeline> = OnceLock::new();
    T.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("lean-lanes-clip-{}.mp4", std::process::id()));
        let r = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=12:duration=0.5", "-c:v", "libx264", "-bf", "0", "-pix_fmt", "yuv420p", "-use_editlist", "0"]).arg(&d).output().unwrap();
        assert!(r.status.success());
        let t = crate::converter::timeline::extract(&fs::read(&d).unwrap()).unwrap();
        let _ = fs::remove_file(&d);
        t
    })
    .clone()
}

/// The service's tools: every clip H.264, every encode verified ok or not as
/// the test says (a clip that begins with "hevc" is H.265), the encoder chosen by the real planner.
pub struct FakeTools {
    pub planner: Arc<Planner<Arc<FakeProbe>>>,
    pub ffmpeg: String,
    pub verify_ok: bool,
    pub on_verify: Option<OnVerify>,
    /// the snapshot registry a passing verdict records its snapshot in
    pub registry: OnceLock<Arc<crate::converter::snapshot::Registry>>,
    pub verified: Mutex<Vec<String>>,
    /// every clip's timeline (None: sample_timeline's)
    pub timeline: Option<Timeline>,
    /// the clips whose header was read while clips were searched for
    pub header_reads: Arc<Mutex<Vec<String>>>,
}
impl Tools for FakeTools {
    fn video_dimensions(&self,_s:&str,_c:&Arc<AtomicBool>)->Option<(u64,u64)> {Some((2896,1876))}
    fn inspect_video(&self, s: &str, _c: &Arc<AtomicBool>) -> CResult<Inspected> {
        // (a clip that cannot be read fails as ffprobe says it, without the share's error)
        let bytes = fs::read(s).map_err(|_| CError::code("VIDEO_INSPECTION_FAILED"))?;
        Ok(Inspected { codec: if bytes.starts_with(b"hevc") { "h265" } else { "h264" }.into(), duration_seconds: 2.0 })
    }
    fn read_timeline(&self, _s: &str, _c: &AtomicBool) -> CResult<Timeline> {
        Ok(self.timeline.clone().unwrap_or_else(sample_timeline))
    }
    fn write_telemetry(&self, _codec: &str, _p: &str, _t: &Timeline, _c: &AtomicBool) -> CResult<()> {
        Ok(())
    }
    fn verify(&self, _r: &VerifyRequest) -> Verdict {
        if let Some(f) = &self.on_verify { f(_r); }
        self.verified.lock().unwrap().push(_r.candidate.to_string());
        let fail = Verdict { ok: false, reason: Some("decode-failed"), retryable: false, source_bytes: None, output_bytes: None, details: json!({}), publication_artifact: None, same_seconds: false, same_frame_times: false };
        if !self.verify_ok || fs::read(_r.candidate).map_or(true, |b| b.is_empty() || b == b"bad") {
            return fail;
        }
        // a passing verdict: the candidate adopted into a snapshot, as the verifier does
        let bytes = fs::read(_r.candidate).unwrap();
        let sha = crate::converter::tesla_sei::hex(&<sha2::Sha256 as sha2::Digest>::digest(&bytes));
        let Some(reg) = self.registry.get() else { return fail };
        let Ok(mut snap) = reg.create(&bytes, &sha, Some(Path::new(_r.candidate)), true) else { return fail };
        if snap.transfer().is_err() {
            return fail;
        }
        let artifact = crate::converter::snapshot::Artifact { path: snap.path.to_string_lossy().into_owned(), token: snap.token.clone(), sha256: sha, size: bytes.len() as u64 };
        Verdict { ok: true, reason: None, retryable: false, source_bytes: Some(4000), output_bytes: Some(bytes.len() as u64), details: json!({}), publication_artifact: Some(artifact), same_seconds: false, same_frame_times: false }
    }
    fn select(&self, codec: &str) -> CResult<Selected> {
        match self.planner.select(codec, true) {
            Ok(Some(s)) => Ok(s),
            Ok(None) => self.select_cpu_fallback(codec),
            Err(e) => Err(CError::new("ENCODER_UNAVAILABLE", e)),
        }
    }
    fn select_cpu_fallback(&self, codec: &str) -> CResult<Selected> {
        self.planner.select_cpu_fallback(codec).map_err(|e| CError::new("ENCODER_UNAVAILABLE", e))
    }
    fn select_for(&self, codec: &str, d: &Device) -> CResult<Selected> {
        match self.planner.select_for(codec, d, true) {
            Ok(Some(s)) => Ok(s),
            Ok(None) => self.select_cpu_fallback(codec),
            Err(e) => Err(CError::new("ENCODER_UNAVAILABLE", e)),
        }
    }
    fn read_video_codec(&self, source: &str, size: u64, cancel: &AtomicBool) -> std::io::Result<Option<String>> {
        self.header_reads.lock().unwrap().push(source.to_string());
        if fs::read(source)?.starts_with(b"hvc1") {
            return Ok(Some("h265".into()));
        }
        let o = crate::converter::mp4_header::ReadOptions { size: Some(size), cancel: Some(cancel), ..Default::default() };
        Ok(crate::converter::mp4_header::read_mp4_video_codec(Path::new(source), &o)?.map(str::to_string))
    }
    fn ffmpeg_path(&self) -> &str {
        &self.ffmpeg
    }
}

const SCRIPT: &str = r#"#!/bin/sh
CTL="$(dirname "$0")"
for last; do :; done
printf '%s\n' "$@" > "$CTL/spawned/$$.tmp" && mv "$CTL/spawned/$$.tmp" "$CTL/spawned/$$"
trap 'touch "$CTL/done/$$"; exit 143' TERM
if [ -e "$CTL/hold" ]; then
  while [ ! -e "$CTL/release/$$" ] && [ ! -e "$CTL/release-all" ]; do sleep 0.01; done
fi
code=0
if [ -e "$CTL/fail-if" ]; then
  pat="$(cat "$CTL/fail-if")"
  case "$*" in *"$pat"*) code=1 ;; esac
fi
printf 'fps=100\nprogress=end\n'
[ ! -e "$CTL/stderr" ] || cat "$CTL/stderr" >&2
if [ -e "$CTL/oom-once" ]; then printf '[CUDA] CUDA_ERROR_OUT_OF_MEMORY\nError submitting packet to decoder\n' >&2; rm "$CTL/oom-once"; fi
[ "$code" = 0 ] && printf 'encoded' > "$last"
touch "$CTL/done/$$"
exit $code
"#;

pub struct Spawned {
    pub pid: String,
    pub args: Vec<String>,
    pub gpu: Option<String>,
}

pub struct Harness {
    pub dir: TempDir,
    pub conv: Converter,
    pub ctl: PathBuf,
    pub probe: Arc<FakeProbe>,
    pub resolved: Arc<Mutex<Vec<String>>>,
    pub header_reads: Arc<Mutex<Vec<String>>>,
}

pub struct HarnessOptions {
    pub gpu_memory: Option<Arc<super::super::gpu_memory::Gate>>,
    pub clips: usize,
    pub devices: Vec<Value>,
    pub works: Works,
    pub hold: bool,
    pub default_device: Option<Option<String>>,
    pub verify_ok: bool,
    pub on_verify: Option<OnVerify>,
    pub nodes: Option<Arc<dyn super::lanes::NodeLanes>>,
    pub compare: Option<Arc<dyn Fn(&str, &str, &Arc<AtomicBool>, Option<f64>) -> Value + Send + Sync>>,
    pub hold_discovered: Option<Arc<dyn Fn(&Value, &Value) -> bool + Send + Sync>>,
    pub timeline: Option<Timeline>,
    /// while set, every node is listed as one that cannot be reached
    pub nodes_away: Option<Arc<AtomicBool>>,
    /// while set, no node is listed (removed)
    pub nodes_removed: Option<Arc<AtomicBool>>,
    /// the nodes that cannot be reached now, by id
    pub away: Arc<Mutex<Vec<String>>>,
    /// the free space beside the originals
    pub free_space: Option<u64>,
    pub clip_limit: Option<usize>,
    pub known_originals: Option<super::KnownOriginals>,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        HarnessOptions { gpu_memory: None, clips: 6, devices: vec![arc(), uhd(), cpu()], works: desktop_works(), hold: true, default_device: None, verify_ok: false, on_verify: None, nodes: None, compare: None, hold_discovered: None, timeline: None, nodes_away: None, nodes_removed: None, away: Default::default(), free_space: None, clip_limit: None, known_originals: None }
    }
}

fn clip_name(i: usize) -> String {
    format!("2026-10-20_07-{:02}-{:02}-front.mp4", 10 + i / 60, i % 60)
}

impl Harness {
    pub fn new(o: HarnessOptions) -> Harness {
        let dir = tempdir().unwrap();
        let ctl = dir.path().join("ctl");
        for d in ["spawned", "done", "release"] {
            fs::create_dir_all(ctl.join(d)).unwrap();
        }
        let ffmpeg = ctl.join("ffmpeg");
        fs::write(&ffmpeg, SCRIPT).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();
        if o.hold {
            fs::write(ctl.join("hold"), "").unwrap();
        }
        let rc = dir.path().join("footage/RecentClips");
        fs::create_dir_all(&rc).unwrap();
        for i in 0..o.clips {
            fs::write(rc.join(clip_name(i)), vec![0u8; 4000]).unwrap();
        }
        for d in ["data", "temp", "out"] {
            fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        let probe = Arc::new(FakeProbe { works: o.works.clone(), calls: AtomicUsize::new(0), advertised: None });
        let planner = Arc::new(Planner::new(probe.clone(), "linux", "ffmpeg"));
        let header_reads = Arc::new(Mutex::new(vec![]));
        let tools = Arc::new(FakeTools { planner: planner.clone(), ffmpeg: ffmpeg.to_string_lossy().to_string(), verify_ok: o.verify_ok, on_verify: o.on_verify, registry: OnceLock::new(), verified: Mutex::new(vec![]), timeline: o.timeline.clone(), header_reads: header_reads.clone() });
        let tools2 = tools.clone();
        let devices = o.devices.clone();
        let resolved = Arc::new(Mutex::new(vec![]));
        let r2 = resolved.clone();
        let default = o.default_device.clone().unwrap_or_else(|| devices.iter().any(|d| d["id"] == uhd()["id"]).then(|| uhd()["id"].as_str().unwrap().to_string()));
        let dev2 = devices.clone();
        let mut ro = RuntimeOptions::new(dir.path().join("data"), dir.path().join("temp"), &ffmpeg.to_string_lossy(), "ffprobe");
        ro.tools = Some(tools);
        ro.encoders = Some(planner);
        ro.hold_discovered = o.hold_discovered.clone();
        ro.known_originals = o.known_originals.clone();
        let mut disc = Discovery::new(None);
        let dev3 = devices.clone();
        disc.fixed = Some(Arc::new(move || dev3.clone()));
        ro.discovery = Some(disc);
        let (nodes, compare) = (o.nodes.clone(), o.compare.clone());
        if let Some(free) = o.free_space {
            ro.replacement_free_space = Some(Box::new(move |_| Ok(free)));
        }
        let (away, removed, clip_limit, gone) = (o.nodes_away.clone(), o.nodes_removed.clone(), o.clip_limit, o.away.clone());
        ro.tune = Some(Box::new(move |so| {
            if let Some(gate) = o.gpu_memory { so.gpu_memory = gate; }
            if let Some(n) = nodes {
                let n2 = n.clone();
                so.set_node_slots = Some(Arc::new(move |id: &str, s: &Value| n2.set_slots(id, s)));
                so.remote_nodes = Some(n);
            }
            so.compare_picture = compare;
            so.resolve_device = Some(Arc::new(move |id: &str| {
                r2.lock().unwrap().push(id.to_string());
                let mut d = dev2.iter().find(|d| d["id"] == id).cloned()?;
                if d["kind"] == "node" && removed.as_ref().is_some_and(|r| r.load(Ordering::SeqCst)) {
                    return None;
                }
                if d["kind"] == "node" && (away.as_ref().is_some_and(|a| a.load(Ordering::SeqCst)) || gone.lock().unwrap().iter().any(|g| g == id)) {
                    d["encoders"] = Value::Null;
                    d["online"] = json!(false);
                }
                Some(d)
            }));
            if let Some(n) = clip_limit {
                so.job_clip_limit = n;
            }
            // (a share or node that comes back is seen soon)
            so.backoff_initial_ms = 50;
            so.backoff_max_ms = 200;
            so.default_device = Some(Arc::new(move |_c: &str| default.clone()));
            so.encode_stall_ms = 60_000;
            // (the lanes run as many CPU encodes at once as set, on any machine)
            so.read_host = Arc::new(super::cpu_gate::roomy_host);
        }));
        let conv = Converter::open(ro).unwrap();
        let _ = tools2.registry.set(conv.registry.clone());
        conv.start().unwrap();
        Harness { dir, conv, ctl, probe, resolved, header_reads }
    }

    pub fn service(&self) -> &Service {
        &self.conv.service
    }

    pub fn config(&self, over: Value) -> Value {
        let mut c = json!({
            "sourceRoot": self.dir.path().join("footage"), "destinationRoot": self.dir.path().join("out"),
            "codec": "h265", "profileId": "custom", "bitrateKbps": 250, "networkMode": "direct", "outputMode": "separate",
            "includedGroups": ["RecentClips", "SavedClips", "SentryClips"], "groupOrder": ["SavedClips", "SentryClips", "RecentClips"],
            "replacementConfirmed": false, "concurrency": 1, "verifyMode": "quick"
        });
        for (k, v) in over.as_object().unwrap() {
            c[k] = v.clone();
        }
        c
    }

    /// every encode started (the script's own records)
    pub fn spawned(&self) -> Vec<Spawned> {
        let mut out: Vec<Spawned> = fs::read_dir(self.ctl.join("spawned"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| !n.ends_with(".tmp"))
            .filter_map(|pid| {
                let text = fs::read_to_string(self.ctl.join("spawned").join(&pid)).ok()?;
                let args: Vec<String> = text.lines().map(str::to_string).collect();
                Some(Spawned { gpu: gpu_of(&args), pid, args })
            })
            .collect();
        out.sort_by_key(|s| fs::metadata(self.ctl.join("spawned").join(&s.pid)).and_then(|m| m.modified()).ok());
        out
    }

    pub fn held(&self) -> Vec<Spawned> {
        self.spawned().into_iter().filter(|s| !self.ctl.join("done").join(&s.pid).exists()).collect()
    }

    pub fn finish(&self, s: &Spawned) {
        fs::write(self.ctl.join("release").join(&s.pid), "").unwrap();
    }

    pub fn finish_all(&self) {
        for s in self.held() {
            self.finish(&s);
        }
    }

    /// encodes running now, per lane (device id, or 'default')
    pub fn running(&self) -> HashMap<String, usize> {
        let mut m = HashMap::new();
        for live in self.service().active_encodes() {
            let k = live["deviceId"].as_str().unwrap_or("default").to_string();
            *m.entry(k).or_insert(0) += 1;
        }
        m
    }

    pub fn finish_job(&self, id: &str) -> Value {
        fs::write(self.ctl.join("release-all"), "").unwrap();
        self.service().when_idle(id).unwrap();
        let _ = fs::remove_file(self.ctl.join("release-all"));
        self.service().get(id).unwrap()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::write(self.ctl.join("release-all"), "");
        if let Ok(list) = self.conv.service.list() {
            for j in list {
                if !["completed", "failed", "cancelled"].contains(&j["state"].as_str().unwrap_or("")) {
                    let _ = self.conv.service.cancel(j["id"].as_str().unwrap_or(""));
                }
            }
        }
        self.conv.shutdown();
        // (a job thread's last write may land after when_idle: let it, then remove the folder)
        std::thread::sleep(Duration::from_millis(300));
        let _ = fs::remove_dir_all(self.dir.path());
    }
}

pub fn until(f: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn counts(pairs: &[(&str, usize)]) -> HashMap<String, usize> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

/// `n` encodes held here and the service listing `want`. Waits for both: a child marks itself held
/// before the service lists it, and the service lists a clip before its child is held.
fn settled(h: &Harness, n: usize, want: &HashMap<String, usize>) -> bool {
    until(|| h.held().len() == n && h.running() == *want)
}

/// None of these released encodes is held any more.
fn gone(h: &Harness, pids: &[String]) -> bool {
    h.held().iter().all(|s| !pids.contains(&s.pid))
}

/// Releases every held encode and returns their pids.
fn release_all_held(h: &Harness) -> Vec<String> {
    h.held()
        .into_iter()
        .map(|s| {
            h.finish(&s);
            s.pid
        })
        .collect()
}

fn id_of(v: Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn every_clip_encoded(h: &Harness, job: &Value, n: usize) {
    assert_eq!(job["items"].as_array().unwrap().len(), n);
    assert!(job["items"].as_array().unwrap().iter().all(|i| i["state"] != "queued" && i["state"] != "processing"), "{job}");
    let _ = h;
}

fn ok_ffmpeg() -> bool {
    std::process::Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

#[test]
fn each_lane_gets_its_own_workers_on_its_own_gpu() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 12, ..Default::default() });
    let (a, u) = (id_of(arc()), id_of(uhd()));
    let id = h.service().start(&h.config(json!({ "lanes": [{ "device": a, "concurrency": 3 }, { "device": u, "concurrency": 1 }] }))).unwrap();
    let want = counts(&[(&a, 3), (&u, 1)]);
    assert!(settled(&h, 4, &want), "four encodes at once: {:?}", h.running());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(h.held().len(), 4);
    assert_eq!(h.running(), want);
    let held = h.held();
    let on_arc: Vec<&Spawned> = held.iter().filter(|s| s.gpu.as_deref() == Some(ARC_NODE)).collect();
    assert_eq!(on_arc.len(), 3);
    assert_eq!(held.iter().filter(|s| s.gpu.as_deref() == Some(UHD_NODE)).count(), 1);
    let args = &on_arc[0].args;
    let i = args.iter().position(|x| x == "-init_hw_device").unwrap();
    let j = args.iter().position(|x| x == "-c:v").unwrap();
    assert_eq!(&args[i..j + 2], &["-init_hw_device", "qsv=qsvenc:hw_any,child_device=/dev/dri/renderD129", "-c:v", "hevc_qsv"]);
    assert_eq!(&args[5..9], &["-hwaccel", "vaapi", "-hwaccel_device", "/dev/dri/renderD129"], "decoded on the same GPU");
    let live = h.service().active_encodes();
    assert!(live.iter().filter(|e| e["deviceId"] == a.as_str()).all(|e| e["device"] == ARC_NODE && e["encoder"] == "hevc_qsv" && e["decode"] == "gpu"));
    assert!(live.iter().filter(|e| e["deviceId"] == u.as_str()).all(|e| e["device"] == UHD_NODE));
    assert_eq!(h.service().get(&id).unwrap()["config"]["concurrency"], 4);
    assert_eq!(h.service().set_concurrency(&id, &json!(0)).unwrap_err().code.as_deref(), Some("INVALID_CONCURRENCY"));
    assert_eq!(h.service().set_lanes(&id, &json!([{ "device": "/dev/dri/renderD128", "concurrency": 1 }])).unwrap_err().code.as_deref(), Some("INVALID_LANES"));
    let done = h.finish_job(&id);
    assert_eq!(done["state"], "completed");
    every_clip_encoded(&h, &done, 12);
    assert_eq!(h.service().set_lanes(&id, &json!([{ "device": a, "concurrency": 1 }])).unwrap_err().code.as_deref(), Some("JOB_NOT_ACTIVE"));
}

#[test]
fn lanes_change_live_higher_starts_now_removed_finishes_first() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 24, ..Default::default() });
    let (a, u) = (id_of(arc()), id_of(uhd()));
    let id = h.service().start(&h.config(json!({ "lanes": [{ "device": a, "concurrency": 1 }, { "device": u, "concurrency": 1 }] }))).unwrap();
    assert!(until(|| h.held().len() == 2));
    let job = h.service().set_lanes(&id, &json!([{ "device": a, "concurrency": 3 }, { "device": u, "concurrency": 1 }])).unwrap();
    assert_eq!(job["config"]["concurrency"], 4);
    assert!(settled(&h, 4, &counts(&[(&a, 3), (&u, 1)])), "{:?}", h.running());
    let job = h.service().set_lanes(&id, &json!([{ "device": a, "concurrency": 0 }, { "device": u, "concurrency": 2 }])).unwrap();
    assert_eq!(job["config"]["lanes"], json!([{ "device": u, "concurrency": 2 }]));
    assert_eq!(job["config"]["concurrency"], 2);
    assert!(settled(&h, 5, &counts(&[(&a, 3), (&u, 2)])), "{:?}", h.running());
    let arc_encodes = h.spawned().iter().filter(|s| s.gpu.as_deref() == Some(ARC_NODE)).count();
    let released = release_all_held(&h);
    assert!(until(|| gone(&h, &released) && h.held().len() == 2 && h.running() == counts(&[(&u, 2)])), "{:?}", h.running());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(h.running(), counts(&[(&u, 2)]), "only the UHD converts now");
    assert_eq!(h.spawned().iter().filter(|s| s.gpu.as_deref() == Some(ARC_NODE)).count(), arc_encodes, "the Arc took no new clip");
    h.service().set_lanes(&id, &json!([{ "device": u, "concurrency": 1 }])).unwrap();
    let released = release_all_held(&h);
    assert!(until(|| gone(&h, &released) && h.held().len() == 1 && h.running() == counts(&[(&u, 1)])), "{:?}", h.running());
    // (the worker that stays takes the next clip; the other retires)
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(30));
        assert!(h.held().len() <= 1, "never two at once on the UHD now");
    }
    assert!(until(|| h.held().len() == 1));
    let done = h.finish_job(&id);
    assert_eq!(done["state"], "completed");
    every_clip_encoded(&h, &done, 24);
    assert_eq!(done["config"]["lanes"], json!([{ "device": u, "concurrency": 1 }]));
}

#[test]
fn set_lanes_on_a_job_without_lanes_and_the_default_gpu_never_runs_more_than_set() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 12, ..Default::default() });
    let (a, u) = (id_of(arc()), id_of(uhd()));
    let id = h.service().start(&h.config(json!({ "concurrency": 2 }))).unwrap();
    assert!(settled(&h, 2, &counts(&[("default", 2)])), "{:?}", h.running());
    assert!(h.held().iter().all(|s| s.gpu.is_none() && !s.args.iter().any(|x| x == "-init_hw_device")), "the default path names no GPU");
    assert_eq!(h.service().set_lanes(&id, &json!([{ "device": a, "concurrency": 0 }])).unwrap_err().code.as_deref(), Some("INVALID_LANES"));
    h.service().set_lanes(&id, &json!([{ "device": a, "concurrency": 2 }])).unwrap();
    assert!(settled(&h, 4, &counts(&[("default", 2), (&a, 2)])), "{:?}", h.running());
    let released = release_all_held(&h);
    assert!(until(|| gone(&h, &released) && h.running() == counts(&[(&a, 2)]) && h.held().len() == 2), "{:?}", h.running());
    let done = h.finish_job(&id);
    assert_eq!(done["state"], "completed");
    assert_eq!(done["config"]["lanes"], json!([{ "device": a, "concurrency": 2 }]));

    // lanes for the GPU a job without lanes runs on
    let h = Harness::new(HarnessOptions { clips: 20, ..Default::default() });
    let on_uhd = || h.held().iter().filter(|s| s.gpu.is_none() || s.gpu.as_deref() == Some(UHD_NODE)).count();
    let id = h.service().start(&h.config(json!({ "concurrency": 3 }))).unwrap();
    assert!(settled(&h, 3, &counts(&[("default", 3)])), "{:?}", h.running());
    h.service().set_lanes(&id, &json!([{ "device": u, "concurrency": 3 }, { "device": a, "concurrency": 1 }])).unwrap();
    let want = counts(&[("default", 3), (&a, 1)]);
    assert!(settled(&h, 4, &want), "the Arc starts at once: {:?}", h.running());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(h.running(), want);
    assert_eq!(on_uhd(), 3);
    let held_on = |gpu: Option<&str>| h.held().iter().filter(|s| s.gpu.as_deref() == gpu).count();
    for lane in 1..=3 {
        let old = h.held().into_iter().find(|s| s.gpu.is_none()).unwrap();
        h.finish(&old);
        let mut want = counts(&[(&u, lane), (&a, 1)]);
        if lane < 3 {
            want.insert("default".into(), 3 - lane);
        }
        // (the released encode gone and its slot taken on the UHD lane, as held here and as the service lists it)
        assert!(
            until(|| gone(&h, &[old.pid.clone()]) && held_on(Some(UHD_NODE)) == lane && held_on(None) == 3 - lane && h.running() == want),
            "{lane} on the UHD lane: {:?}",
            h.running()
        );
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(on_uhd(), 3, "never more than 3 on the UHD");
        assert_eq!(h.running(), want);
    }
    assert_eq!(h.finish_job(&id)["state"], "completed");
}

#[test]
fn one_number_for_a_job_with_lanes() {
    if !ok_ffmpeg() {
        return;
    }
    let (a, u, t) = (id_of(arc()), id_of(uhd()), id_of(t400()));
    // the T400 is gone: the Arc's lane gets the number
    let h = Harness::new(HarnessOptions { clips: 12, ..Default::default() });
    let id = h.service().start(&h.config(json!({ "lanes": [{ "device": a, "concurrency": 2 }, { "device": t, "concurrency": 2 }] }))).unwrap();
    assert!(until(|| h.held().len() == 2));
    let job = h.service().set_concurrency(&id, &json!(3)).unwrap();
    assert_eq!(job["config"]["lanes"], json!([{ "device": a, "concurrency": 3 }]));
    assert_eq!(job["config"]["concurrency"], 3);
    assert!(settled(&h, 3, &counts(&[(&a, 3)])), "{:?}", h.running());
    assert_eq!(h.finish_job(&id)["state"], "completed");
    drop(h);
    // both GPUs here: no lanes, the UHD (the default GPU) never runs more than 2
    let two = Harness::new(HarnessOptions { clips: 12, ..Default::default() });
    let id = two.service().start(&two.config(json!({ "lanes": [{ "device": u, "concurrency": 1 }, { "device": a, "concurrency": 2 }] }))).unwrap();
    assert!(until(|| two.held().len() == 3));
    let job = two.service().set_concurrency(&id, &json!(2)).unwrap();
    assert!(job["config"].get("lanes").is_none());
    assert_eq!(job["config"]["concurrency"], 2);
    let want = counts(&[(&u, 1), (&a, 2), ("default", 1)]);
    assert!(settled(&two, 4, &want), "{:?}", two.running());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(two.running(), want);
    for s in two.held().into_iter().filter(|s| s.gpu.is_some()) {
        two.finish(&s);
    }
    assert!(until(|| two.running() == counts(&[("default", 2)])), "{:?}", two.running());
    let done = two.finish_job(&id);
    assert_eq!(done["state"], "completed");
    assert!(done["config"].get("lanes").is_none());
}

#[test]
fn a_lane_whose_gpu_is_missing_is_skipped_and_with_none_found_the_job_runs_as_before() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 8, devices: vec![arc(), cpu()], ..Default::default() });
    let a = id_of(arc());
    let id = h.service().start(&h.config(json!({ "lanes": [{ "device": a, "concurrency": 1 }, { "device": MISSING, "concurrency": 3 }] }))).unwrap();
    assert!(settled(&h, 1, &counts(&[(&a, 1)])), "{:?}", h.running());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(h.running(), counts(&[(&a, 1)]));
    assert_eq!(h.service().get(&id).unwrap()["config"]["concurrency"], 4);
    assert_eq!(h.service().slots_of(&id), Some(1));
    assert_eq!(h.service().slots_of("no-such-job"), None);
    h.service().set_lanes(&id, &json!([{ "device": MISSING, "concurrency": 2 }])).unwrap();
    for s in h.held() {
        h.finish(&s);
    }
    assert!(until(|| h.held().len() == 2 && h.running() == counts(&[("default", 2)])), "{:?}", h.running());
    assert_eq!(h.service().slots_of(&id), Some(2));
    assert!(h.held().iter().all(|s| s.gpu.is_none()));
    assert_eq!(h.finish_job(&id)["state"], "completed");
}

#[test]
fn a_job_without_lanes_keeps_its_arguments_and_one_gpus_broken_decode_stays_its_own() {
    if !ok_ffmpeg() {
        return;
    }
    // the default GPU encodes through QSV, decoded with VA-API on renderD128
    let h = Harness::new(HarnessOptions { clips: 1, hold: false, ..Default::default() });
    let id = h.service().start(&h.config(json!({ "concurrency": 1 }))).unwrap();
    assert_eq!(h.finish_job(&id)["state"], "completed");
    let args = &h.spawned()[0].args;
    assert_eq!(&args[..10], &["-nostdin", "-hide_banner", "-loglevel", "error", "-n", "-hwaccel", "vaapi", "-hwaccel_device", "/dev/dri/renderD128", "-i"]);
    assert_eq!(&args[11..13], &["-c:v", "hevc_qsv"]);
    assert!(!h.resolved.lock().unwrap().is_empty(), "memory admission resolves the default GPU without changing encoder arguments");
    assert!(h.resolved.lock().unwrap().iter().all(|id| *id == id_of(uhd())), "only the default GPU is resolved");
    drop(h);
    // NVIDIA as the default: zero-copy decode, no GPU index
    let works: Works = Arc::new(|e: &str, _a: &[String]| Some(e == "hevc_nvenc" || e.starts_with("lib")));
    let h = Harness::new(HarnessOptions { clips: 1, hold: false, works, devices: vec![t400(), cpu()], default_device: Some(Some(id_of(t400()))), ..Default::default() });
    let id = h.service().start(&h.config(json!({ "concurrency": 1 }))).unwrap();
    h.finish_job(&id);
    let args = &h.spawned()[0].args;
    assert_eq!(&args[..9], &["-nostdin", "-hide_banner", "-loglevel", "error", "-n", "-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]);
    assert_eq!(&args[11..13], &["-c:v", "hevc_nvenc"]);
    assert!(!args.iter().any(|a| a == "-gpu" || a == "-hwaccel_device"));
    assert!(!h.resolved.lock().unwrap().is_empty());
    assert!(h.resolved.lock().unwrap().iter().all(|id| *id == id_of(t400())), "memory admission resolves the default NVIDIA PCI device");
    drop(h);
    // decoding on the Arc fails; the UHD keeps decoding on its GPU
    let h = Harness::new(HarnessOptions { clips: 6, hold: false, ..Default::default() });
    fs::write(h.ctl.join("fail-if"), format!("-hwaccel_device {ARC_NODE}")).unwrap();
    let (a, u) = (id_of(arc()), id_of(uhd()));
    let id = h.service().start(&h.config(json!({ "lanes": [{ "device": a, "concurrency": 1 }, { "device": u, "concurrency": 1 }] }))).unwrap();
    let done = h.finish_job(&id);
    every_clip_encoded(&h, &done, 6);
    let all = h.spawned();
    let on_arc: Vec<&Spawned> = all.iter().filter(|s| s.gpu.as_deref() == Some(ARC_NODE)).collect();
    let on_uhd: Vec<&Spawned> = all.iter().filter(|s| s.gpu.as_deref() == Some(UHD_NODE)).collect();
    assert!(on_arc.len() >= 2 && !on_uhd.is_empty());
    assert!(on_gpu(on_arc[0]), "tried with GPU decoding first");
    // (each of its clips ends with the CPU decoding it: that many clips it had)
    let clips = on_arc.iter().filter(|s| !on_gpu(s)).count();
    assert_eq!(on_arc.len() - clips, clips.min(super::lanes::TIER_FAILS as usize), "then the Arc decodes on the CPU");
    assert!(on_uhd.iter().all(|s| s.args.iter().any(|x| x == "-hwaccel") && s.args.iter().any(|x| x == UHD_NODE)));
}

/// Whether this encode's original was decoded on the GPU.
fn on_gpu(s: &Spawned) -> bool {
    s.args.iter().any(|x| x == "-hwaccel")
}

/// Six clips on the Arc, one after another, its GPU decode failing for the arguments that hold
/// `fails`: whether each encode started was decoded on the GPU.
fn arc_decodes(fails: impl Fn(&Path) -> String) -> Vec<bool> {
    let h = Harness::new(HarnessOptions { clips: 6, hold: false, ..Default::default() });
    let clips = fs::canonicalize(h.dir.path().join("footage/RecentClips")).unwrap();
    fs::write(h.ctl.join("fail-if"), fails(&clips)).unwrap();
    let id = h.service().start(&h.config(json!({ "lanes": [{ "device": id_of(arc()), "concurrency": 1 }] }))).unwrap();
    let done = h.finish_job(&id);
    every_clip_encoded(&h, &done, 6);
    h.spawned().iter().map(on_gpu).collect()
}

#[test]
fn one_clip_the_gpu_cannot_decode_does_not_slow_the_clips_after_it() {
    if !ok_ffmpeg() {
        return;
    }
    let runs = arc_decodes(|clips| format!("-hwaccel_device {ARC_NODE} -i {}", clips.join(clip_name(1)).display()));
    assert_eq!((runs.len(), runs.iter().filter(|gpu| !**gpu).count()), (7, 1), "{runs:?}");
    // a GPU that never can: three clips try it, the ones after them do not
    let runs = arc_decodes(|_| format!("-hwaccel_device {ARC_NODE}"));
    assert_eq!((runs.len(), runs.iter().filter(|gpu| **gpu).count()), (9, 3), "{runs:?}");
}

#[test]
fn a_decode_tier_is_left_out_after_three_clips_in_a_row_and_tried_again_an_hour_later() {
    use super::lanes::{TierFails, TIER_RETRY_MS};
    let t = TierFails::default();
    let fail = |n: usize, now: i64| (0..n).for_each(|_| t.failed("gpu".into(), now));
    fail(2, 0);
    assert!(t.offered("gpu", 1));
    t.worked("gpu");
    fail(2, 2);
    assert!(t.offered("gpu", 3), "not three in a row");
    fail(1, 4);
    assert!(!t.offered("gpu", 5) && t.offered("zero-copy", 5), "only that tier");
    let later = 4 + TIER_RETRY_MS;
    assert!(!t.offered("gpu", later - 1) && t.offered("gpu", later));
    assert!(!t.offered("gpu", later + 1), "one clip tries it, not every lane");
    fail(1, later + 2);
    assert!(!t.offered("gpu", later + 3), "it failed again");
    assert!(t.offered("gpu", 2 * later + 2));
    t.worked("gpu");
    assert!(t.offered("gpu", 2 * later + 3) && t.offered("gpu", 2 * later + 3));
}

#[test]
fn an_in_place_job_does_not_read_the_headers_of_clips_known_as_h264() {
    if !ok_ffmpeg() {
        return;
    }
    // (path, size, time) as the footage list knows them
    let list: Arc<Mutex<Vec<(PathBuf, u64, f64)>>> = Default::default();
    let l = list.clone();
    let known: super::KnownOriginals = Arc::new(move |_config: &Value| {
        let list = l.lock().unwrap().clone();
        let is: super::KnownOriginal = Arc::new(move |clip: &Value| list.iter().any(|(p, size, at)| clip["sourcePath"] == json!(p) && clip["sourceBytes"] == json!(size) && clip["mtimeMs"].as_f64() == Some(*at)));
        Some(is)
    });
    let h = Harness::new(HarnessOptions { clips: 4, hold: false, known_originals: Some(known), ..Default::default() });
    let clip = |i: usize| fs::canonicalize(h.dir.path().join("footage/RecentClips")).unwrap().join(clip_name(i));
    let at = |i: usize| crate::converter::jobstore::mtime_ms(&fs::metadata(clip(i)).unwrap());
    // the first is known, the second changed since, the third is new, the fourth converted already
    fs::write(clip(3), [&b"hvc1"[..], &[0u8; 3996]].concat()).unwrap();
    *list.lock().unwrap() = vec![(clip(0), 4000, at(0)), (clip(1), 4000, at(1) - 1000.0)];
    let config = h.config(json!({ "sourceRoot": fs::canonicalize(h.dir.path().join("footage")).unwrap(), "outputMode": "replace", "destinationRoot": null, "replacementConfirmed": true }));
    let id = h.service().start(&config).unwrap();
    let job = h.finish_job(&id);
    let mut read = h.header_reads.lock().unwrap().clone();
    read.sort();
    assert_eq!(read, (1..4).map(|i| clip(i).to_string_lossy().into_owned()).collect::<Vec<_>>());
    let items = job["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    let skipped: Vec<&Value> = items.iter().filter(|i| i["resultCode"] == "already-converted").collect();
    assert!(skipped.len() == 1 && skipped[0]["relativePath"].as_str().unwrap().ends_with(&clip_name(3)), "{job}");
}

#[test]
fn a_gpu_that_cannot_encode_the_codec_uses_the_cpu_encoder_for_its_lane() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 4, ..Default::default() });
    let (a, u) = (id_of(arc()), id_of(uhd()));
    let id = h.service().start(&h.config(json!({ "codec": "av1", "lanes": [{ "device": u, "concurrency": 1 }, { "device": a, "concurrency": 1 }] }))).unwrap();
    assert!(until(|| h.held().len() == 2 && h.service().active_encodes().len() == 2));
    let live = h.service().active_encodes();
    let on = |d: &str| live.iter().find(|e| e["deviceId"] == d).cloned().unwrap();
    let (lu, la) = (on(&u), on(&a));
    assert_eq!(json!([lu["encoder"], lu["hardware"], lu["device"], lu["decode"]]), json!(["libsvtav1", false, null, "cpu"]));
    assert_eq!(json!([la["encoder"], la["hardware"], la["device"]]), json!(["av1_qsv", true, ARC_NODE]));
    assert_eq!(h.finish_job(&id)["state"], "completed");
}

// ---- the runtime's device list

fn registry(devices: Vec<Value>, works: Works) -> (Registry, Arc<FakeProbe>) {
    let probe = Arc::new(FakeProbe { works, calls: AtomicUsize::new(0), advertised: None });
    let planner: Arc<dyn Encoders> = Arc::new(Planner::new(probe.clone(), "linux", "ffmpeg"));
    let mut d = Discovery::new(None);
    d.fixed = Some(Arc::new(move || devices.clone()));
    (Registry::new(d, planner), probe)
}

#[test]
fn a_device_list_without_the_paired_nodes_is_an_error_and_never_kept_as_the_list() {
    let (mut r, _) = registry(vec![uhd(), cpu()], desktop_works());
    let unreadable = Arc::new(AtomicBool::new(true));
    let u = unreadable.clone();
    let node = json!({ "id": "node:abcdefabcdef@cpu", "kind": "node", "nodeId": "abcdefabcdef", "name": "garage · CPU", "slots": 1, "online": true, "encoders": { "h265": "libx265", "av1": null } });
    r.remote_nodes = Some(Arc::new(move || if u.load(Ordering::SeqCst) { Err("Internal error".into()) } else { Ok(vec![node.clone()]) }));
    assert!(r.devices().is_err(), "not this server's devices alone, answered as the list");
    assert!(r.recent().is_err());
    assert_eq!(r.resolve_device(uhd()["id"].as_str().unwrap()), Some(uhd()), "a job still finds this server's own devices");
    let r = Arc::new(r);
    let auto = crate::converter::runtime::auto_devices(r.clone())().unwrap();
    assert_eq!(auto.iter().map(|d| d["id"].clone()).collect::<Vec<_>>(), [uhd()["id"].clone(), cpu()["id"].clone()], "automatic jobs keep this server's own devices");
    unreadable.store(false, Ordering::SeqCst);
    let ids: Vec<Value> = r.recent().unwrap().iter().map(|d| d["id"].clone()).collect();
    assert!(ids.contains(&json!("node:abcdefabcdef@cpu")), "the failed look-up kept nothing: {ids:?}");
}

#[test]
fn devices_list_each_device_with_its_proved_encoder_and_the_default_device() {
    let (r, probe) = registry(vec![uhd(), arc(), t400(), cpu()], desktop_works());
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0, "nothing is probed until something asks");
    let out = r.devices().unwrap();
    let got: Vec<Value> = out["devices"].as_array().unwrap().iter().map(|d| json!([d["id"], d["name"], d["encoders"]])).collect();
    assert_eq!(got, vec![
        json!([uhd()["id"], uhd()["name"], { "h265": "hevc_qsv", "av1": null }]),
        json!([arc()["id"], arc()["name"], { "h265": "hevc_qsv", "av1": "av1_qsv" }]),
        json!([t400()["id"], t400()["name"], { "h265": "hevc_nvenc", "av1": "av1_nvenc" }]),
        json!(["cpu", cpu()["name"], { "h265": "libx265", "av1": "libsvtav1" }]),
    ]);
    assert_eq!(out["devices"][1]["node"], ARC_NODE);
    assert_eq!(out["defaultDevice"], uhd()["id"]);
    assert_eq!(out["defaultDevices"], json!({ "h265": uhd()["id"], "av1": "cpu" }));
    let probed = probe.calls.load(Ordering::SeqCst);
    r.devices().unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), probed, "later calls are instant");
    assert_eq!(r.lookups.load(Ordering::SeqCst), 2, "looked up again each time");
    assert_eq!(r.resolve_device(arc()["id"].as_str().unwrap()), Some(arc()));
    assert_eq!(r.resolve_device("/dev/dri/renderD129"), None, "never a node path");
    assert_eq!(r.resolve_device(MISSING), None);

    let works: Works = { let d = desktop_works(); Arc::new(move |e: &str, a: &[String]| if e.ends_with("_nvenc") { Some(true) } else { d(e, a) }) };
    let (r, _) = registry(vec![arc(), t400(), cpu()], works);
    assert_eq!(r.devices().unwrap()["defaultDevice"], t400()["id"], "NVENC without a device is index 0");
    let (r, probe) = registry(vec![cpu()], Arc::new(|e: &str, _a: &[String]| Some(e.starts_with("lib"))));
    let mut c = cpu();
    c["encoders"] = Value::Null;
    assert_eq!(r.devices().unwrap(), json!({ "devices": [c], "defaultDevice": null, "defaultDevices": null }));
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn devices_with_one_gpu_test_nothing_and_a_busy_or_slow_gpu_is_not_ruled_out() {
    let (r, probe) = registry(vec![uhd(), cpu()], desktop_works());
    let (mut a, mut b) = (uhd(), cpu());
    a["encoders"] = Value::Null;
    b["encoders"] = Value::Null;
    assert_eq!(r.devices().unwrap(), json!({ "devices": [a, b], "defaultDevice": null, "defaultDevices": null }));
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0);

    let (r, probe) = registry(vec![uhd(), arc(), cpu()], desktop_works());
    let busy = Arc::new(AtomicBool::new(true));
    let b2 = busy.clone();
    *r.encoding_now.lock().unwrap() = Some(Arc::new(move || b2.load(Ordering::SeqCst)));
    let out = r.devices().unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0, "a GPU converting now is not tested");
    assert_eq!(out["devices"].as_array().unwrap().iter().map(|d| d["encoders"].clone()).collect::<Vec<_>>(), vec![json!({}), json!({}), json!({})]);
    assert_eq!(out["defaultDevices"], json!({ "h265": null, "av1": null }));
    busy.store(false, Ordering::SeqCst);
    let out = r.devices().unwrap();
    assert_eq!(out["devices"].as_array().unwrap().iter().map(|d| d["encoders"].clone()).collect::<Vec<_>>(), vec![json!({ "h265": "hevc_qsv", "av1": null }), json!({ "h265": "hevc_qsv", "av1": "av1_qsv" }), json!({ "h265": "libx265", "av1": "libsvtav1" })]);

    let slow = Arc::new(AtomicBool::new(true));
    let s2 = slow.clone();
    let d = desktop_works();
    let works: Works = Arc::new(move |e: &str, a: &[String]| {
        if s2.load(Ordering::SeqCst) && e == "hevc_qsv" && a.iter().any(|x| x == &format!("qsv=qsvenc:hw_any,child_device={ARC_NODE}")) {
            None
        } else {
            d(e, a)
        }
    });
    let (r, _) = registry(vec![uhd(), arc(), cpu()], works);
    assert_eq!(r.devices().unwrap()["devices"][1]["encoders"], json!({ "av1": "av1_qsv" }), "H.265 on the Arc: not known yet");
    slow.store(false, Ordering::SeqCst);
    assert_eq!(r.devices().unwrap()["devices"][1]["encoders"], json!({ "h265": "hevc_qsv", "av1": "av1_qsv" }));
}

#[test]
fn the_default_device_per_codec_and_nvenc_only_when_one_nvidia_gpu_can() {
    let mut arc0 = arc();
    arc0["node"] = json!(UHD_NODE);
    let node = UHD_NODE.to_string();
    let works: Works = Arc::new(move |e: &str, a: &[String]| {
        if e.starts_with("lib") {
            return Some(true);
        }
        let g = gpu_of(a);
        if e.ends_with("_qsv") {
            return Some(g.is_none() || g.as_deref() == Some(node.as_str()));
        }
        Some(e == "hevc_nvenc" && (g.is_none() || g.as_deref() == Some("nvidia0")))
    });
    let (r, _) = registry(vec![arc0.clone(), t400(), cpu()], works);
    let out = r.devices().unwrap();
    assert_eq!(out["defaultDevices"], json!({ "h265": t400()["id"], "av1": arc0["id"] }));
    let mut rtx = t400();
    rtx["id"] = json!("pci:0000:02:00.0");
    rtx["pci"] = json!("0000:02:00.0");
    rtx["index"] = json!(1);
    let (r, _) = registry(vec![t400(), rtx.clone(), cpu()], Arc::new(|e: &str, _a: &[String]| Some(e.starts_with("lib") || e == "hevc_nvenc")));
    assert_eq!(r.devices().unwrap()["defaultDevices"]["h265"], Value::Null);
    let (r, _) = registry(vec![t400(), rtx.clone(), cpu()], Arc::new(|e: &str, a: &[String]| Some(e.starts_with("lib") || (e == "hevc_nvenc" && gpu_of(a).as_deref() != Some("nvidia0")))));
    assert_eq!(r.devices().unwrap()["defaultDevices"]["h265"], rtx["id"]);
}

#[test]
fn lanes_find_their_gpus_with_one_lookup_and_callers_share_it() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = calls.clone();
    let probe = Arc::new(FakeProbe { works: Arc::new(|e: &str, _a: &[String]| Some(e.starts_with("lib"))), calls: AtomicUsize::new(0), advertised: None });
    let mut d = Discovery::new(None);
    let slow = Arc::new(AtomicBool::new(true));
    let s2 = slow.clone();
    d.fixed = Some(Arc::new(move || {
        c2.fetch_add(1, Ordering::SeqCst);
        if s2.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2_200));
        }
        vec![uhd(), arc(), cpu()]
    }));
    let r = Arc::new(Registry::new(d, Arc::new(Planner::new(probe, "linux", "ffmpeg"))));
    let found: Vec<Option<Value>> = [uhd()["id"].clone(), arc()["id"].clone(), json!("cpu")].iter().map(|id| r.resolve_device(id.as_str().unwrap())).collect();
    assert_eq!(found, vec![Some(uhd()), Some(arc()), Some(cpu())]);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one lookup for the three lanes");
    slow.store(false, Ordering::SeqCst);
    calls.store(0, Ordering::SeqCst);
    std::thread::scope(|s| {
        let r1 = r.clone();
        let r2 = r.clone();
        let r3 = r.clone();
        s.spawn(move || r1.devices().unwrap());
        s.spawn(move || r2.devices().unwrap());
        s.spawn(move || r3.resolve_device(arc()["id"].as_str().unwrap()));
    });
    assert!(calls.load(Ordering::SeqCst) <= 2);
    let _ = Path::new("");
}

#[test]
fn smallest_encodes_every_clip_with_libx265_here_never_on_its_gpu_lanes() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 4, hold: false, verify_ok: true, ..Default::default() });
    let (a, u) = (id_of(arc()), id_of(uhd()));
    let smallest = |over: Value| {
        let mut c = h.config(over);
        c.as_object_mut().unwrap().remove("bitrateKbps");
        c
    };
    assert!(h.service().start(&smallest(json!({ "profileId": "smallest", "codec": "av1" }))).is_err(), "H.265 only");
    let id = h.service().start(&smallest(json!({ "profileId": "smallest", "concurrency": 2, "lanes": [{ "device": a, "concurrency": 1 }, { "device": u, "concurrency": 1 }] }))).unwrap();
    let done = h.finish_job(&id);
    assert_eq!(done["state"], "completed");
    every_clip_encoded(&h, &done, 4);
    let spawned = h.spawned();
    assert_eq!(spawned.len(), 4);
    for s in &spawned {
        let at = |k: &str| s.args.iter().position(|x| x == k).unwrap();
        assert_eq!(s.args[at("-c:v") + 1], "libx265");
        // 4,000 bytes in 2 s: 16 kbit/s, so 9.6 kbit/s at most
        assert_eq!(&s.args[at("-crf")..at("-crf") + 6], &["-crf", "27", "-maxrate", "9600", "-bufsize", "19200"]);
        assert!(!s.args.iter().any(|x| x == "-bf") && s.args.iter().any(|x| x == "+negative_cts_offsets"));
        assert_eq!(s.gpu, None, "{:?}", s.args);
    }
}

#[test]
fn a_running_smallest_job_refuses_lanes() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 2, ..Default::default() });
    let mut c = h.config(json!({ "profileId": "smallest" }));
    c.as_object_mut().unwrap().remove("bitrateKbps");
    let id = h.service().start(&c).unwrap();
    assert!(until(|| h.held().len() == 1), "one encode at once");
    let refused = h.service().set_lanes(&id, &json!([{ "device": id_of(arc()), "concurrency": 1 }])).unwrap_err();
    assert_eq!(refused.code.as_deref(), Some("INVALID_LANES"));
    let job = h.service().set_concurrency(&id, &json!(2)).unwrap();
    assert_eq!((&job["config"]["concurrency"], job["config"].get("lanes")), (&json!(2), None));
    assert_eq!(h.finish_job(&id)["state"], "completed");
}


#[test]
fn readonly_folder_skips_before_encode_and_retries_after_permissions_change() {
    use std::os::unix::fs::{PermissionsExt, MetadataExt};
    assert_ne!(unsafe { libc::geteuid() }, 0, "run permission tests as an unprivileged user");
    for replace in [true, false] {
        let h = Harness::new(HarnessOptions {clips:2,hold:false,verify_ok:true,..Default::default()});
        let folder = h.dir.path().join(if replace {"footage/RecentClips"} else {"out"});
        let before = fs::metadata(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let config = h.config(if replace {json!({"outputMode":"replace","destinationRoot":null,"replacementConfirmed":true})} else {json!({})});
        let result = h.service().start(&config);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err(), "all work or the destination root is locked: {result:?}");
        let error=result.unwrap_err(); assert!(error.is("FOLDERS_NOT_WRITABLE"),"{error:?}");
        assert!(error.detail.as_deref().unwrap().contains("uid/gid"));
        assert_eq!(h.spawned().len(),0);
        assert!(h.service().list().unwrap().is_empty(),"a blocked start is not a failed job");
        let after = fs::metadata(&folder).unwrap();
        assert_eq!((before.mtime(), before.mtime_nsec()), (after.mtime(),after.mtime_nsec()),"no probe files or mtime changes");
        let retry=h.service().start(&config).unwrap();
        let retried=h.finish_job(&retry);
        assert_eq!(h.spawned().len(),2,"{retried}");
        assert!(retried["items"].as_array().unwrap().iter().all(|i| i["state"]=="completed"),"{retried}");
    }
}

#[test]
fn folder_scope_midrun_lock_finishes_other_queued_work_before_pausing() {
    midrun_folder_pause(true);
    midrun_folder_pause(false);
}
fn midrun_folder_pause(replace:bool) {
    use std::os::unix::fs::PermissionsExt;
    let h=Harness::new(HarnessOptions{clips:3,hold:true,verify_ok:true,..Default::default()});
    let cfg=h.config(if replace {json!({"outputMode":"replace","destinationRoot":null,"replacementConfirmed":true})} else {json!({})});
    let id=h.service().start(&cfg).unwrap();
    assert!(until(||h.held().len()==1));
    // The next queued clip now lives in a different folder that became locked.
    let locked=h.dir.path().join("footage/SentryClips/new-upload");fs::create_dir_all(&locked).unwrap();
    let rt=h.service().ensure_runtime(&id).unwrap();
    assert!(until(||rt.manifest().items.len()==3));
    let second=rt.manifest().items[1].value().clone();
    let path=locked.join("2026-10-20_07-10-01-front.mp4");fs::rename(second["sourcePath"].as_str().unwrap(),&path).unwrap();
    h.service().item_patch(&rt,second["id"].as_str().unwrap(),vec![("sourcePath",Some(json!(path))),("relativePath",Some(json!("SentryClips/new-upload/2026-10-20_07-10-01-front.mp4")))],vec![]).unwrap();
    // Replacement needs write access. Separate output needs read and search access here.
    let blocked_mode = if replace { 0o555 } else { 0o111 };
    fs::set_permissions(&locked,fs::Permissions::from_mode(blocked_mode)).unwrap();
    h.finish(&h.held()[0]);
    assert!(until(|| h.spawned().len() == 2 && h.held().len() == 1), "the third clip must start while the second is locked");
    let converting = h.service().get(&id).unwrap();
    assert!(converting["permissionBlock"].is_null(), "{converting}");
    assert_eq!(converting["folderWarning"]["readOnlyCount"], 1);
    h.finish_all();
    assert!(until(||h.service().get(&id).unwrap()["state"]=="paused"),"{:?}",h.service().get(&id));
    let job=h.service().get(&id).unwrap();
    assert_eq!(h.spawned().len(),2,"both writable clips finish");
    assert_eq!(job["items"][0]["state"],"completed");
    assert!(job["items"].as_array().unwrap().iter().all(|i|i["state"]!="failed"));
    assert_eq!(job["permissionBlock"]["readOnlyCount"],1);
    assert!(h.service().resume(&id).unwrap_err().is("FOLDERS_NOT_WRITABLE"));
    fs::set_permissions(&locked,fs::Permissions::from_mode(0o755)).unwrap();
    h.service().resume(&id).unwrap();let done=h.finish_job(&id);
    assert!(done["items"].as_array().unwrap().iter().all(|i|i["state"]=="completed"),"{done}");
    assert_eq!(h.spawned().len(),3,"completed clip must not run twice");
}

#[test]
fn folder_scope_lock_during_encode_protects_publication_and_resumes_expert_work() {
    use std::os::unix::fs::PermissionsExt;
    for lock_source in [true, false] {
        let h = Harness::new(HarnessOptions { clips: 1, hold: true, verify_ok: true, ..Default::default() });
        let config = h.config(json!({}));
        let id = h.service().start(&config).unwrap();
        assert!(until(|| h.held().len() == 1));
        let root = h.dir.path().join("footage/RecentClips");
        let source = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let original = fs::read(&source).unwrap();
        // In copy mode both the source and the nearest existing destination parent matter.
        let (locked, mode) = if lock_source { (root, 0o111) } else { (h.dir.path().join("out"), 0o555) };
        fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
        h.finish_all();
        assert!(until(|| h.service().get(&id).unwrap()["state"] == "paused"), "{:?}", h.service().get(&id));
        let paused = h.service().get(&id).unwrap();
        assert_eq!(paused["items"][0]["resultCode"], "folder-not-writable");
        assert_eq!(fs::read(source).unwrap(), original);
        assert_eq!(fs::read_dir(h.dir.path().join("out")).unwrap().count(), 0);
        assert!(paused["items"][0]["ownedPaths"].as_object().is_none_or(|v| v.is_empty()));
        fs::set_permissions(locked, fs::Permissions::from_mode(0o755)).unwrap();
        h.conv.auto.tick();
        assert!(until(|| h.spawned().len() == 2), "the folder repair must wake the Expert job");
        assert_eq!(h.finish_job(&id)["items"][0]["resultCode"], "converted");
    }
}

#[test]
fn folder_scope_repair_cleans_prepared_share_file_before_retry() {
    use std::os::unix::fs::PermissionsExt;
    for replace in [false, true] {
        let h = Harness::new(HarnessOptions { clips: 1, hold: true, verify_ok: true, ..Default::default() });
        let config = h.config(if replace { json!({"outputMode":"replace","destinationRoot":null,"replacementConfirmed":true}) } else { json!({}) });
        let id = h.service().start(&config).unwrap();
        assert!(until(|| h.held().len() == 1));
        let rt = h.service().ensure_runtime(&id).unwrap();
        // Hold the real commit slot until prepare has durably recorded a proved copy.
        rt.lock().commit_holder = Some("busy-slot".into());
        h.finish_all();
        let key = if replace { "replacementCandidate" } else { "destinationPartial" };
        let prepared = until(|| rt.manifest().items[0].value()["ownedArtifacts"][key]["state"] == "owned");
        let original = h.dir.path().join("footage/RecentClips").join(clip_name(0));
        let output = if replace { original.clone() } else { h.dir.path().join("out/RecentClips").join(clip_name(0)) };
        let folder = output.parent().unwrap();
        if prepared { fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap(); }
        rt.lock().commit_holder = None;
        rt.cv.notify_all();
        assert!(prepared);
        let job = h.service().when_idle(&id).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(job["state"], "paused", "{job}");
        assert_eq!(job["items"][0]["resultCode"], "folder-not-writable");
        assert_eq!(job["counters"]["files"], 0);
        assert_eq!(fs::read(&original).unwrap(), vec![0; 4000]);
        if !replace { assert!(!output.exists()); }
        let held = rt.manifest().items[0].value()["ownedPaths"][key].as_str().unwrap().to_owned();
        assert!(Path::new(&held).exists(), "the read-only folder still owns its unpublished copy");
        h.conv.auto.tick();
        let done = h.finish_job(&id);
        assert_eq!(done["items"][0]["resultCode"], "converted", "{done}");
        assert_eq!(done["counters"]["files"], 1);
        assert!(!Path::new(&held).exists());
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
        assert_eq!(fs::read(output).unwrap(), b"encoded");
    }
}

#[test]
fn folder_scope_repairs_during_successive_encodes_run_without_a_permission_pause() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new(HarnessOptions { clips: 3, verify_ok: true, ..Default::default() });
    let group = h.dir.path().join("footage/RecentClips");
    let mut locked = vec![];
    for i in 0..2 {
        let folder = group.join(format!("locked-{i}"));
        fs::create_dir(&folder).unwrap();
        fs::rename(group.join(clip_name(i)), folder.join(clip_name(i))).unwrap();
        // The scanner can see both sources, while the separate destinations need repair.
        let destination = h.dir.path().join("out/RecentClips").join(format!("locked-{i}"));
        fs::create_dir_all(&destination).unwrap();
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o555)).unwrap();
        locked.push(destination);
    }
    let id = h.service().start(&h.config(json!({}))).unwrap();
    let rt = h.service().ensure_runtime(&id).unwrap();
    assert!(until(|| h.held().len() == 1 && rt.manifest().items.iter().filter(|i| i.str("resultCode").as_deref() == Some("folder-not-writable")).count() == 2));
    for (i, folder) in locked.iter().enumerate() {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        h.finish(&h.held()[0]);
        assert!(until(|| h.spawned().len() == i + 2 && h.held().len() == 1), "repaired clip {} did not run", i + 1);
    }
    let job = h.finish_job(&id);
    assert_eq!(job["state"], "completed");
    assert_eq!(job["counters"]["files"], 3);
}

/// A clip found while the scan goes on past clips it does not take (known or held back) is
/// given to the workers by the time since the last batch, not only once another clip is found.
#[test]
fn a_found_clip_is_queued_while_the_scan_passes_over_clips_it_does_not_take() {
    if !ok_ffmpeg() {
        return;
    }
    let clips = 40;
    let watch: Arc<OnceLock<(Service, String)>> = Arc::new(OnceLock::new());
    let queued_by_then = Arc::new(AtomicUsize::new(usize::MAX));
    let (w2, q2) = (watch.clone(), queued_by_then.clone());
    let last = clip_name(clips - 1);
    let hold: Arc<dyn Fn(&Value, &Value) -> bool + Send + Sync> = Arc::new(move |_c: &Value, d: &Value| {
        let rel = d["relativePath"].as_str().unwrap_or("");
        // the first two are taken (the first goes to the workers at once, the second waits
        // for the next batch), the rest held back one by one
        if rel.ends_with(&clip_name(0)) || rel.ends_with(&clip_name(1)) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
        if rel.ends_with(&last) {
            if let Some((s, id)) = w2.get() {
                q2.store(s.get(id).map(|j| j["items"].as_array().map_or(0, Vec::len)).unwrap_or(0), Ordering::SeqCst);
            }
        }
        true
    });
    let h = Harness::new(HarnessOptions { clips, hold_discovered: Some(hold), ..Default::default() });
    let id = h.service().start(&h.config(json!({}))).unwrap();
    let _ = watch.set((h.service().clone(), id.clone()));
    assert!(until(|| h.service().get(&id).unwrap()["discoveryComplete"] == true));
    assert_eq!(queued_by_then.load(Ordering::SeqCst), 2, "the second clip was queued before the scan ended");
    let done = h.finish_job(&id);
    assert_eq!(done["state"], "completed");
    every_clip_encoded(&h, &done, 2);
}

fn results(job: &Value) -> Vec<String> {
    let mut all: Vec<String> = job["items"].as_array().unwrap().iter().map(|i| format!("{}:{}", i["state"].as_str().unwrap_or(""), i["resultCode"].as_str().unwrap_or(""))).collect();
    all.sort();
    all
}

/// The clips no encode was started for.
fn not_started(h: &Harness, clips: usize) -> Vec<PathBuf> {
    let started: Vec<String> = h.spawned().into_iter().flat_map(|s| s.args).collect();
    (0..clips).map(|i| h.dir.path().join("footage/RecentClips").join(clip_name(i))).filter(|p| !started.iter().any(|a| a.ends_with(p.file_name().unwrap().to_str().unwrap()))).collect()
}

#[test]
fn a_second_run_to_a_separate_folder_skips_what_is_there_and_copies_h265_clips() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 2, hold: false, verify_ok: true, ..Default::default() });
    let id = h.service().start(&h.config(json!({}))).unwrap();
    assert_eq!(results(&h.finish_job(&id)), vec!["completed:converted"; 2]);
    let encoded = h.spawned().len();
    // two new clips, one of them H.265 already
    let rc = h.dir.path().join("footage/RecentClips");
    fs::write(rc.join(clip_name(2)), vec![0u8; 4000]).unwrap();
    fs::write(rc.join(clip_name(3)), b"hevc already").unwrap();
    let id = h.service().start(&h.config(json!({}))).unwrap();
    let job = h.finish_job(&id);
    assert_eq!(results(&job), vec!["completed:converted", "completed:copied", "skipped:already-in-destination", "skipped:already-in-destination"]);
    assert_eq!(h.spawned().len(), encoded + 1, "only the new H.264 clip is encoded");
    assert_eq!(fs::read(h.dir.path().join("out/RecentClips").join(clip_name(3))).unwrap(), b"hevc already", "copied as it is");
}

#[test]
fn a_clip_still_being_copied_when_found_is_converted_by_the_size_it_has_then() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 3, verify_ok: true, ..Default::default() });
    let id = h.service().start(&h.config(json!({}))).unwrap();
    assert!(until(|| h.held().len() == 1 && h.service().get(&id).unwrap()["discoveryComplete"] == true));
    // (the last one: the next may be read already while the first encodes)
    let grown = not_started(&h, 3).pop().unwrap();
    fs::write(&grown, vec![0u8; 9000]).unwrap();
    let job = h.finish_job(&id);
    assert_eq!(results(&job), vec!["completed:converted"; 3]);
    let item = job["items"].as_array().unwrap().iter().find(|i| i["relativePath"].as_str().is_some_and(|r| r.ends_with(grown.file_name().unwrap().to_str().unwrap()))).unwrap().clone();
    assert_eq!(item["sourceBytes"], 9000, "{item}");
}

#[test]
fn a_dropped_share_pauses_the_queued_clips_and_a_deleted_clip_is_missing() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 4, verify_ok: true, ..Default::default() });
    let id = h.service().start(&h.config(json!({}))).unwrap();
    assert!(until(|| h.held().len() == 1 && h.service().get(&id).unwrap()["discoveryComplete"] == true));
    fs::remove_file(not_started(&h, 4).pop().unwrap()).unwrap();
    let (share, away) = (h.dir.path().join("footage"), h.dir.path().join("footage-away"));
    fs::rename(&share, &away).unwrap();
    h.finish_all();
    let state = || h.service().get(&id).unwrap()["state"].as_str().unwrap_or("").to_string();
    assert!(until(|| state().contains("network")), "paused for the share: {}", state());
    fs::rename(&away, &share).unwrap();
    let job = h.finish_job(&id);
    assert_eq!(results(&job), vec!["completed:converted", "completed:converted", "completed:converted", "failed:source-missing"]);
}

#[test]
fn retry_failed_does_not_start_the_next_part_again() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 3, hold: false, verify_ok: true, clip_limit: Some(2), ..Default::default() });
    fs::write(h.ctl.join("fail-if"), "front.mp4").unwrap();
    let modes = json!({"SavedClips":"full","RecentClips":"quick"});
    let first = h.service().start(&h.config(json!({"verifyByGroup":modes}))).unwrap();
    let jobs = || h.service().list().unwrap();
    assert!(until(|| jobs().len() == 2 && jobs().iter().all(|j| ["completed", "failed"].contains(&j["state"].as_str().unwrap_or("")))), "the next part runs by itself");
    assert!(until(|| h.service().get(&first).unwrap()["moreAfter"].is_null()), "the first part no longer names it");
    fs::remove_file(h.ctl.join("fail-if")).unwrap();
    h.service().retry_failed(&first).unwrap();
    assert_eq!(results(&h.finish_job(&first)), vec!["completed:converted"; 2]);
    for job in jobs() {
        assert_eq!(job["config"]["verifyByGroup"], modes, "Retry and the next part keep each group's mode");
        assert_eq!(job["config"]["verifyMode"], "full");
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(jobs().len(), 2, "the next part is not run again");
}

#[test]
fn another_clip_sends_the_speed_while_the_lead_is_not_encoding() {
    if !ok_ffmpeg() {
        return;
    }
    let h = Harness::new(HarnessOptions { clips: 2, ..Default::default() });
    let id = h.service().start(&h.config(json!({ "concurrency": 2 }))).unwrap();
    assert!(until(|| h.held().len() == 2 && h.service().active_encodes().len() == 2));
    let rt = h.service().ensure_runtime(&id).unwrap();
    {
        let mut s = rt.lock();
        let lead = s.lead_item_id().unwrap();
        let other = s.encodes.iter().map(|(i, _)| i.clone()).find(|i| *i != lead).unwrap();
        assert!(s.sends_speed(&lead) && !s.sends_speed(&other));
        let at = s.encodes.iter().position(|(i, _)| *i == lead).unwrap();
        let live = s.encodes.remove(at);
        assert!(s.sends_speed(&other), "the lead is checked or saved now");
        s.encodes.insert(at, live);
    }
    h.finish_job(&id);
}
