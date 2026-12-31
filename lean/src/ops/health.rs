//! Health checks (server/health.js): what the app needs to work, each with
//! what to do when it does not. Settings → Health runs them on request; at
//! every start they run once by themselves a minute after the app is up,
//! and what fails becomes a notification and the amber bar on every page.
//!
//! A check: { detail, hint, id, group, label, status: ok | warn | bad | skip }
//! (that key order: health.js spreads the check over { detail: '', hint: '' }).

use super::ctx::{Level, OpsCtx, ShareStatus};
use super::js::to_fixed;
use super::notes::Notes;
use super::snapshots::Snapshots;
use super::store::{now_ms, DbResult, Note};
use super::sys;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const GB: f64 = 1024.0 * 1024.0 * 1024.0;

/// What to do about a share that is nearly full (the alert says the same: notes.rs).
pub(super) const SPACE_HINT: &str = "Empty the Recycle Bin, convert footage, or set a policy to move old footage out.";

pub(super) fn size(b: f64) -> String {
    if b >= GB {
        format!("{} GB", to_fixed(b / GB, 1))
    } else {
        format!("{} MB", (b / (1024.0 * 1024.0)).round() as i64)
    }
}

fn writable(dir: &Path) -> Option<String> {
    let probe = dir.join(format!(".health-{}-{}", std::process::id(), now_ms()));
    let r = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&probe, "ok")?;
        std::fs::remove_file(&probe)
    })();
    r.err().map(|e| sys::errno_code(&e))
}

fn check(id: &str, group: &str, label: &str, status: &str, detail: &str, hint: &str) -> Value {
    json!({ "detail": detail, "hint": hint, "id": id, "group": group, "label": label, "status": status })
}

fn encoder_failure(message: &str) -> Value {
    let mut failure = check("encoder", "Video", "Encoder", "bad", &format!("The Encoder couldn't start: {message}"), "Fix the problem, then restart the container.");
    failure["code"] = json!("CONVERTER_FAILED");
    failure["message"] = json!(message);
    failure
}

/// How much of a share is free (0 to 1), when its size is known.
fn free_ratio(st: &ShareStatus) -> Option<f64> {
    match (st.total_bytes.filter(|t| *t != 0.0), st.free_bytes) {
        (Some(t), Some(f)) => Some(f / t),
        (Some(_), None) => Some(0.0),
        _ => None,
    }
}

/// Every check, in the order health.js runs them.
pub fn checks(ctx: &dyn OpsCtx, snapshots: Option<&Snapshots>) -> Vec<Value> {
    let mut out = Vec::new();
    let data = ctx.data_dir();

    // ---- the data folder and what lives in it
    let data_err = writable(&data);
    out.push(check(
        "data-writable",
        "Data folder",
        "The data folder can be written",
        if data_err.is_some() { "bad" } else { "ok" },
        &data_err.as_ref().map(|e| format!("Writing failed: {e}")).unwrap_or_default(),
        if data_err.is_some() { "Check that the data volume is mounted and owned by the PUID/PGID the app runs as." } else { "" },
    ));
    let free = sys::disk_space(&data).map(|s| s.free);
    out.push(check(
        "data-space",
        "Data folder",
        "Free space for the data folder",
        match free {
            None => "skip",
            Some(f) if f < 0.5 * GB => "bad",
            Some(f) if f < 2.0 * GB => "warn",
            _ => "ok",
        },
        &free.map_or("Could not be read.".to_string(), |f| format!("{} free", size(f))),
        if free.is_some_and(|f| f < 2.0 * GB) { "Previews, thumbnails and conversions need room here; free some space on the disk the data folder is on." } else { "" },
    ));
    let mut cache_bad = false;
    for sub in ["scrub", "thumbnails", "speeds", "converter-temp"] {
        let err = if data_err.is_some() { None } else { writable(&data.join(sub)) };
        if let Some(err) = err {
            cache_bad = true;
            out.push(check(&format!("cache-{sub}"), "Data folder", &format!("data/{sub} can be written"), "bad", &err, "A folder made by another user (root) cannot be written: fix its owner to the PUID/PGID."));
        }
    }
    if !cache_bad {
        out.push(check("caches", "Data folder", "Cache folders can be written", if data_err.is_some() { "skip" } else { "ok" }, "", ""));
    }
    let quick = ctx.quick_check();
    match quick {
        Ok(v) => {
            let ok = v == "ok";
            out.push(check("database", "Data folder", "Database is intact", if ok { "ok" } else { "bad" }, if ok { "" } else { &v }, if ok { "" } else { "Restore yesterday's snapshot below." }));
        }
        Err(e) => out.push(check("database", "Data folder", "Database is intact", "bad", &e, "Restore a snapshot below.")),
    }
    if let Some(s) = snapshots {
        let list = s.list();
        let newest = list.first();
        let age = newest.and_then(|n| n["at"].as_f64()).map(|at| (now_ms() as f64 - at) / 86_400_000.0);
        let old = age.is_some_and(|a| a > 2.0);
        let hint = if newest.is_none() || old { s.no_room().map(|w| format!("No snapshot can be made: {w}. Free some space on the disk the data folder is on.")) } else { None };
        out.push(check(
            "snapshots",
            "Data folder",
            "Daily database snapshot",
            if newest.is_none() || old { "warn" } else { "ok" },
            &newest.map_or("None yet: the first is made a minute after the app starts.".to_string(), |n| format!("Newest: {}", n["day"].as_str().unwrap_or(""))),
            hint.as_deref().unwrap_or(if newest.is_some() && old { "Snapshots are not being made: check that the data folder can be written." } else { "" }),
        ));
    }

    // ---- footage shares
    for v in ctx.vehicles() {
        let group = format!("Vehicle: {}", v.name);
        let Some(st) = &v.status else {
            out.push(check(&format!("share-{}", v.id), &group, "Footage share", "skip", "", ""));
            continue;
        };
        let err = st.last_error.clone().filter(|s| !s.is_empty());
        out.push(check(
            &format!("share-{}", v.id),
            &group,
            "Footage can be read",
            if st.healthy { "ok" } else { "bad" },
            &if st.healthy { String::new() } else { err.clone().unwrap_or_else(|| "The share cannot be read.".into()) },
            &if st.healthy { String::new() } else { st.hint.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "Check that the NAS or PC sharing the footage is on, and the share name, user and password in Vehicles.".into()) },
        ));
        if st.healthy {
            let status = match st.writable {
                Some(false) => "warn",
                Some(true) => "ok",
                None => "skip",
            };
            let detail = if st.read_only {
                "Mounted read-only: the footage is only read.".to_string()
            } else if st.writable == Some(false) {
                err.clone().unwrap_or_else(|| "Read-only.".into())
            } else {
                String::new()
            };
            let hint = if st.read_only {
                "Conversions, the Recycle Bin and restoring are off. Mount it read-write (no :ro) to use them."
            } else if st.writable == Some(false) && st.full {
                // (no matter of permissions)
                st.hint.as_deref().filter(|h| !h.is_empty()).unwrap_or("Empty the Recycle Bin, or free some space on it.")
            } else if st.writable == Some(false) {
                "Conversions, the Recycle Bin and restoring need write access: give the share user write permission."
            } else {
                ""
            };
            out.push(check(&format!("write-{}", v.id), &group, "Footage share can be written", status, &detail, hint));
            let ratio = free_ratio(st);
            out.push(check(
                &format!("space-{}", v.id),
                &group,
                "Free space on the share",
                match ratio {
                    None => "skip",
                    Some(r) if r < 0.05 => "bad",
                    Some(r) if r < 0.1 => "warn",
                    _ => "ok",
                },
                &ratio.map_or(String::new(), |_| format!("{} free of {}", size(st.free_bytes.unwrap_or(0.0)), size(st.total_bytes.unwrap_or(0.0)))),
                if ratio.is_some_and(|r| r < 0.1) { SPACE_HINT } else { "" },
            ));
            if let Some(w) = st.warning.as_ref().filter(|s| !s.is_empty()) {
                out.push(check(&format!("warning-{}", v.id), &group, "Share set-up", "warn", w, ""));
            }
        }
    }

    // Full folder walk once per health request/startup, never per clip. Access
    // queries neither create probe files nor change directory mtimes.
    for (n,config) in ctx.converter_folders().iter().enumerate() {
        let report=crate::converter::folder_access::scan(config);
        if let Some(storage) = &report.storage {
            out.push(check(&format!("converter-storage-{n}"), "Video", "Saving shrunk clips",
                if storage.blocked { "warn" } else { "ok" }, &storage.message, ""));
        }
        let unreadable=report.roots.iter().any(|r|r.unreadable.count>0);
        if !report.has_warning() && !unreadable {continue;}
        out.push(check(&format!("converter-folders-{n}"),"Video","Shrinking folder permissions",
            "warn",&report.detail(),&report.hint));
    }

    // ---- video tools
    let ten = Duration::from_secs(10);
    let ff = sys::first_line(&ctx.ffmpeg_path(), &["-hide_banner", "-version"], ten);
    let ff_detail = match &ff {
        Ok(line) => line.find(" Copyright").map_or(line.clone(), |i| line[..i].to_string()),
        Err(e) => e.clone(),
    };
    out.push(check("ffmpeg", "Video", "ffmpeg runs", if ff.is_ok() { "ok" } else { "bad" }, &ff_detail, if ff.is_ok() { "" } else { "The image is damaged: install it again (see Settings → Updates)." }));
    let fp = sys::first_line(&ctx.ffprobe_path(), &["-hide_banner", "-version"], ten);
    out.push(check("ffprobe", "Video", "ffprobe runs", if fp.is_ok() { "ok" } else { "bad" }, fp.as_ref().err().map_or("", |e| e.as_str()), if fp.is_ok() { "" } else { "The image is damaged: install it again (see Settings → Updates)." }));
    let gpus = ctx.usable_gpus();
    let conv = ctx.converter();
    if let Some(message) = &conv.message {
        out.push(encoder_failure(message));
    } else if !conv.ready {
        out.push(check("encoder", "Video", "Converter", "warn", "The converter has not started.", "See the logs below for why."));
    } else if conv.encoding_now {
        out.push(check("encoder", "Video", "GPU encoder", "skip", "Not tested while something converts (a busy GPU would fail the test).", ""));
    } else {
        let chosen = ctx.select_encoder();
        let hw = chosen.as_ref().is_some_and(|c| c.hardware);
        let detail = match &chosen {
            Some(c) => format!(
                "{} {}{}",
                if hw { "Converting with" } else { "Converting on the CPU with" },
                c.codec,
                if gpus > 0 && !hw { format!(" ({gpus} GPU{} visible)", if gpus == 1 { "" } else { "s" }) } else { String::new() }
            ),
            None => "No encoder passed its test.".into(),
        };
        let hint = if gpus > 0 && !hw {
            "The GPU is visible but its encoder failed a test encode: check the /dev/dri (AMD, Intel) or NVIDIA lines in docker-compose.yml and the host's GPU driver."
        } else if chosen.is_none() {
            "See the logs below."
        } else {
            ""
        };
        out.push(check("encoder", "Video", if gpus > 0 { "GPU encoder works" } else { "Encoder" }, if hw { "ok" } else if gpus > 0 { "warn" } else if chosen.is_some() { "ok" } else { "bad" }, &detail, hint));
    }

    // ---- access
    if let Some(t) = ctx.tls() {
        let status = if t.mode == "off" {
            if t.trust_proxy { "ok" } else { "warn" }
        } else if t.error.as_ref().is_some_and(|e| !e.is_empty()) {
            "bad"
        } else {
            "ok"
        };
        out.push(check("https", "Access", "HTTPS", status, t.detail.as_deref().unwrap_or(""), if t.mode == "off" && !t.trust_proxy { "Plain HTTP: only use it behind a reverse proxy that does HTTPS." } else { "" }));
    }
    let left_out = ctx.proxies_left_out();
    if !left_out.is_empty() {
        out.push(check("proxies", "Access", "Trusted proxies", "warn", &left_out.join(" "), "Use the proxy's IP address or its network's range (172.18.0.0/16), not its name, and recreate the container."));
    }
    if ctx.any_local_proxy() {
        out.push(check("proxies-open", "Access", "Trusted proxies", "warn", "TRUST_PROXY is on and TRUSTED_PROXIES is not set: any device on the local network can say which address a request comes from.", "Set TRUSTED_PROXIES to the reverse proxy's address and recreate the container."));
    }
    out
}

/// One run at a time; the newest results are kept for the banner and GET /api/health.
pub struct Health {
    last: Mutex<Option<Value>>,
    running: Mutex<bool>,
    done: Condvar,
}

/// How often what is still broken is checked again by itself.
const RECHECK_MS: i64 = 30 * 60 * 1000;

/// The longest a caller waits for a run already going before it takes the last result.
const RUN_WAIT: Duration = Duration::from_secs(120);

impl Default for Health {
    fn default() -> Self {
        Health { last: Mutex::new(None), running: Mutex::new(false), done: Condvar::new() }
    }
}

impl Health {
    pub fn last(&self) -> Option<Value> {
        self.last.lock().unwrap().clone()
    }

    /// A page may have run Health before the last startup attempt. Keep
    /// the other checks and their timestamps intact.
    pub fn converter_failed(&self, message: &str) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let Some(checks) = last.as_mut().and_then(|v| v["checks"].as_array_mut()) else { return };
        if let Some(encoder) = checks.iter_mut().find(|c| c["id"] == "encoder") {
            *encoder = encoder_failure(message);
        }
    }

    /// Runs every check; a run already going is waited for and its result given.
    pub fn run(&self, ctx: &dyn OpsCtx, snapshots: Option<&Snapshots>, startup: bool) -> Value {
        {
            let mut r = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if *r {
                // (bounded: a run that never ends does not hold every later caller with it)
                let (_r, _) = self.done.wait_timeout_while(r, RUN_WAIT, |running| *running).unwrap_or_else(|e| e.into_inner());
                return self.last().unwrap_or(Value::Null);
            }
            *r = true;
        }
        // the run is over however it ends (a panic in a check too)
        struct Over<'a>(&'a Health);
        impl Drop for Over<'_> {
            fn drop(&mut self) {
                *self.0.running.lock().unwrap_or_else(|e| e.into_inner()) = false;
                self.0.done.notify_all();
            }
        }
        let _over = Over(self);
        let mut list = checks(ctx, snapshots);
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        // If startup ended during this run, don't write an old warning back
        // over the failure that converter_failed just recorded.
        if let Some(encoder) = list.iter_mut().find(|c| c["id"] == "encoder" && c["status"] == "warn") {
            if let Some(message) = ctx.converter().message {
                *encoder = encoder_failure(&message);
            }
        }
        let res = json!({ "at": now_ms(), "checks": list, "startup": startup });
        *last = Some(res.clone());
        res
    }

    /// Whether what the last run found broken is worth checking again now: a vehicle's check at
    /// once when its share is fine again (or the vehicle is gone), anything else every half hour.
    /// A share that was nearly full or not writable (a warning) is checked again only once it is
    /// in order: the pages show the last run.
    pub fn recheck_due(&self, ctx: &dyn OpsCtx, now: i64) -> bool {
        let Some(last) = self.last() else { return false };
        let ids = |status: &str| -> Vec<String> { last["checks"].as_array().into_iter().flatten().filter(|c| c["status"] == status).filter_map(|c| c["id"].as_str().map(String::from)).collect() };
        let (bad, warn) = (ids("bad"), ids("warn"));
        if !bad.is_empty() && now - last["at"].as_i64().unwrap_or(0) >= RECHECK_MS {
            return true;
        }
        let named = |list: &[String], kind: &str| -> Vec<String> { list.iter().filter_map(|b| b.strip_prefix(kind).map(String::from)).collect() };
        let (share, space) = (named(&bad, "share-"), named(&bad, "space-"));
        let (low, unwritable) = (named(&warn, "space-"), named(&warn, "write-"));
        if share.is_empty() && space.is_empty() && low.is_empty() && unwritable.is_empty() {
            return false;
        }
        let vehicles = ctx.vehicles();
        let of = |id: &str| vehicles.iter().find(|v| v.id == id).map(|v| v.status.clone().unwrap_or_default());
        let free = |id: &str, least: f64| of(id).is_none_or(|s| s.healthy && free_ratio(&s).is_some_and(|r| r >= least));
        share.iter().any(|id| of(id).is_none_or(|s| s.healthy))
            || space.iter().any(|id| free(id, 0.05))
            || low.iter().any(|id| free(id, 0.1))
            || unwritable.iter().any(|id| of(id).is_none_or(|s| s.healthy && s.writable == Some(true)))
    }

    /// GET /api/health/banner: what the last run found broken (a vehicle's check names its vehicle).
    pub fn banner(&self) -> Value {
        let problems: Vec<Value> = self
            .last()
            .map(|l| {
                l["checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|c| c["status"] == "bad")
                    .map(|c| {
                        let group = c["group"].as_str().unwrap_or("");
                        let label = c["label"].as_str().unwrap_or("");
                        let named = match group.strip_prefix("Vehicle: ") {
                            Some(v) => format!("{v}: {label}"),
                            None => label.to_string(),
                        };
                        json!({ "label": named, "detail": c["detail"] })
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({ "problems": problems })
    }
}

/// A run asked for (or made again by itself): what it finds in order clears its old notification.
pub fn run_and_clear(ctx: &dyn OpsCtx, health: &Health, notes: &Notes, snapshots: Option<&Snapshots>) -> Value {
    let res = health.run(ctx, snapshots, false);
    if let Err(e) = clear_passed(&res, notes) {
        ctx.log("health", Level::Error, &format!("Health check: its notifications were not cleared: {e}"));
    }
    res
}

/// Closes the notifications of every check that is not broken in `res` (one that is no longer
/// among the checks too, as a cache folder that can be written again).
fn clear_passed(res: &Value, notes: &Notes) -> DbResult<()> {
    let Some(checks) = res["checks"].as_array() else { return Ok(()) };
    let bad: Vec<String> = checks.iter().filter(|c| c["status"] == "bad").map(|c| format!("health:{}", c["id"].as_str().unwrap_or(""))).collect();
    notes.resolve_others("health:", &bad)
}

/// The startup self-check (index.js, a minute after the start): what fails is a
/// critical notification, what passes clears its old one, and one log line.
pub fn startup_check(ctx: &dyn OpsCtx, health: &Health, notes: &Notes, snapshots: Option<&Snapshots>) {
    let res = health.run(ctx, snapshots, true);
    let checks = res["checks"].as_array().cloned().unwrap_or_default();
    let s = |c: &Value, k: &str| c[k].as_str().unwrap_or("").to_string();
    let mut bad = Vec::new();
    // (the check's result is logged either way; a notification not kept is logged once for the run)
    let mut unkept = None;
    if let Err(e) = clear_passed(&res, notes) {
        unkept.get_or_insert(e);
    }
    for c in &checks {
        if c["status"] == "bad" {
            let detail = s(c, "detail");
            let hint = s(c, "hint");
            bad.push(c.clone());
            let kept = notes
                .raise(
                    &Note::new("health", "critical", format!("Startup check: {}{}", s(c, "label"), if detail.is_empty() { String::new() } else { format!(": {detail}") }))
                        .key(format!("health:{}", s(c, "id")))
                        .message(if hint.is_empty() { "Settings → Health has the details.".to_string() } else { hint }),
                );
            if let Err(e) = kept {
                unkept.get_or_insert(e);
            }
        }
    }
    if let Some(e) = unkept {
        ctx.log("health", Level::Error, &format!("Startup check: its notifications were not kept: {e}"));
    }
    for c in checks.iter().filter(|c|c["status"]=="warn" && c["id"].as_str().is_some_and(|id|id.starts_with("converter-folders-"))) {
        ctx.log("health",Level::Warn,&format!("Startup check: {}: {}",s(c,"label"),s(c,"detail")));
    }
    if !bad.is_empty() {
        let text: Vec<String> = bad.iter().map(|c| format!("{}{}", s(c, "label"), if s(c, "detail").is_empty() { String::new() } else { format!(" ({})", s(c, "detail")) })).collect();
        ctx.log("health", Level::Error, &format!("Startup check: {}", text.join("; ")));
    } else if checks.iter().any(|c|c["status"]=="warn") {
        ctx.log("health", Level::Info, "Startup check: no failed checks; review the warnings in Health");
    } else {
        ctx.log("health", Level::Info, &format!("Startup check: all {} checks passed or were skipped", checks.len()));
    }
}

/// Starts the self-check a minute after the start.
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use crate::ops::ctx::{ConverterInfo, Encoder, ShareStatus, VehicleInfo};
    use crate::ops::store;
    use crate::ops::testing::FakeCtx;

    fn ctx_with(gpus: usize, encoder: Option<Encoder>) -> Arc<FakeCtx> {
        let ctx = FakeCtx::new();
        *ctx.gpus.lock().unwrap() = gpus;
        *ctx.encoder.lock().unwrap() = encoder;
        *ctx.converter.lock().unwrap() = ConverterInfo { ready: true, ..Default::default() };
        ctx
    }

    fn encoder_check(gpus: usize, codec: &str, hw: bool) -> Value {
        let ctx = ctx_with(gpus, Some(Encoder { codec: codec.into(), hardware: hw }));
        checks(&*ctx, None).into_iter().find(|c| c["id"] == "encoder").unwrap()
    }

    // test/healthGpu.test.js
    #[test]
    fn a_passed_in_gpu_whose_encoder_works() {
        let c = encoder_check(1, "hevc_qsv", true);
        assert_eq!(c["label"], "GPU encoder works");
        assert_eq!(c["status"], "ok");
    }

    #[test]
    fn a_proxy_that_is_not_named_is_a_warning_only() {
        let ctx = ctx_with(0, None);
        let named = |ctx: &FakeCtx| checks(ctx, None).into_iter().find(|c| c["id"] == "proxies-open");
        assert!(named(&ctx).is_none());
        ctx.any_local_proxy.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(named(&ctx).unwrap()["status"], "warn");
    }

    #[test]
    fn a_passed_in_gpu_whose_encoder_fails() {
        let c = encoder_check(1, "libx265", false);
        assert_eq!(c["status"], "warn");
        assert!(c["detail"].as_str().unwrap().contains("1 GPU visible"));
        assert!(c["hint"].as_str().unwrap().contains("encoder failed a test encode"));
        let none = encoder_check(0, "libx265", false);
        assert_eq!(none["status"], "ok");
        assert_eq!(none["label"], "Encoder");
    }

    #[test]
    fn checks_in_order_with_their_keys_and_the_banner() {
        let ctx = FakeCtx::new();
        *ctx.vehicles.lock().unwrap() = vec![
            VehicleInfo { id: "car".into(), name: "Car".into(), status: Some(ShareStatus { healthy: false, last_error: Some("Host is down".into()), ..Default::default() }), ..Default::default() },
            VehicleInfo { id: "two".into(), name: "Two".into(), status: Some(ShareStatus { healthy: true, writable: Some(true), free_bytes: Some(1.0 * GB), total_bytes: Some(100.0 * GB), ..Default::default() }), ..Default::default() },
        ];
        let h = Health::default();
        assert_eq!(h.banner(), json!({ "problems": [] }));
        let r = h.run(&*ctx, None, false);
        let ids: Vec<&str> = r["checks"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["data-writable", "data-space", "caches", "database", "share-car", "share-two", "write-two", "space-two", "ffmpeg", "ffprobe", "encoder"]);
        let first = r["checks"][0].as_object().unwrap();
        assert_eq!(first.keys().collect::<Vec<_>>(), ["detail", "hint", "id", "group", "label", "status"]);
        assert_eq!(r["checks"][7]["detail"], "1.0 GB free of 100.0 GB");
        assert_eq!(r["checks"][8]["detail"], "spawn /nonexistent/ffmpeg ENOENT");
        let banner = h.banner();
        let labels: Vec<&str> = banner["problems"].as_array().unwrap().iter().map(|p| p["label"].as_str().unwrap()).collect();
        assert_eq!(labels, ["Car: Footage can be read", "Two: Free space on the share", "ffmpeg runs", "ffprobe runs"]);
        assert_eq!(banner["problems"][0]["detail"], "Host is down");
    }

    #[test]
    fn a_share_that_comes_back_after_the_start_clears_the_bar_and_its_alert() {
        let ctx = FakeCtx::new();
        *ctx.ffmpeg.lock().unwrap() = "true".into();
        *ctx.encoder.lock().unwrap() = Some(Encoder { codec: "libx265".into(), hardware: false });
        *ctx.converter.lock().unwrap() = ConverterInfo { ready: true, ..Default::default() };
        let car = |healthy: bool| vec![VehicleInfo { id: "car".into(), name: "Car".into(), status: Some(ShareStatus { healthy, ..Default::default() }), ..Default::default() }];
        let open = || store::list(&ctx.db(), true, 200, None).unwrap().iter().map(|n| n["dedupeKey"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let notes = Notes::new(ctx.clone());
        let h = Health::default();
        assert!(!h.recheck_due(&*ctx, now_ms()), "nothing to check again before a first run");
        *ctx.vehicles.lock().unwrap() = car(false);
        startup_check(&*ctx, &h, &notes, None);
        // (data-space depends on this machine's disk)
        assert!(open().contains(&"health:share-car".to_string()));
        assert!(h.banner()["problems"].as_array().unwrap().iter().any(|p| p["label"] == "Car: Footage can be read"));
        assert!(!h.recheck_due(&*ctx, now_ms()), "still down: not yet");
        assert!(h.recheck_due(&*ctx, now_ms() + RECHECK_MS), "but now and then");
        *ctx.vehicles.lock().unwrap() = car(true);
        assert!(h.recheck_due(&*ctx, now_ms()), "back: at once");
        notes.raise(&Note::new("health", "critical", "x").key("health:cache-scrub")).unwrap();
        run_and_clear(&*ctx, &h, &notes, None);
        assert!(!open().iter().any(|k| k == "health:share-car" || k == "health:cache-scrub"), "{:?}", open());
        assert!(!h.banner()["problems"].as_array().unwrap().iter().any(|p| p["label"] == "Car: Footage can be read"));
        assert!(!h.recheck_due(&*ctx, now_ms()));
    }

    #[test]
    fn a_share_with_room_again_or_writable_again_is_checked_again_at_once() {
        let ctx = FakeCtx::new();
        *ctx.ffmpeg.lock().unwrap() = "true".into();
        let set = |free: f64, writable: bool| {
            let st = ShareStatus { healthy: true, writable: Some(writable), free_bytes: Some(free * GB), total_bytes: Some(100.0 * GB), ..Default::default() };
            *ctx.vehicles.lock().unwrap() = vec![VehicleInfo { id: "car".into(), name: "Car".into(), status: Some(st), ..Default::default() }];
        };
        let h = Health::default();
        let status = |id: &str| h.last().unwrap()["checks"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap()["status"].clone();
        let run = || {
            h.run(&*ctx, None, false);
        };
        set(7.0, true);
        run();
        assert_eq!(status("space-car"), "warn");
        assert!(!h.recheck_due(&*ctx, now_ms()), "still nearly full: not every minute");
        set(40.0, true);
        assert!(h.recheck_due(&*ctx, now_ms()));
        run();
        assert_eq!(status("space-car"), "ok");
        assert!(!h.recheck_due(&*ctx, now_ms()));
        set(40.0, false);
        run();
        assert_eq!(status("write-car"), "warn");
        assert!(!h.recheck_due(&*ctx, now_ms()), "still not writable");
        set(40.0, true);
        assert!(h.recheck_due(&*ctx, now_ms()));
        // almost full, then some room, then enough: each step is checked
        for (free, was) in [(3.0, "bad"), (7.0, "warn")] {
            set(free, true);
            run();
            assert_eq!(status("space-car"), was);
            set(free + 5.0, true);
            assert!(h.recheck_due(&*ctx, now_ms()), "{free}");
        }
    }

    #[test]
    fn a_full_share_is_told_to_make_room_not_to_change_permissions() {
        let ctx = FakeCtx::new();
        let hint_of = |full: bool| {
            let st = ShareStatus { healthy: true, writable: Some(false), full, hint: Some("Empty the Recycle Bin.".into()), ..Default::default() };
            *ctx.vehicles.lock().unwrap() = vec![VehicleInfo { id: "car".into(), name: "Car".into(), status: Some(st), ..Default::default() }];
            checks(&*ctx, None).into_iter().find(|c| c["id"] == "write-car").unwrap()["hint"].as_str().unwrap().to_string()
        };
        assert_eq!(hint_of(true), "Empty the Recycle Bin.");
        assert!(hint_of(false).contains("write permission"));
    }

    #[test]
    fn a_dismissed_startup_alert_stays_away_until_its_check_passes() {
        let ctx = FakeCtx::new();
        let h = Health::default();
        let ffmpeg = |open: bool| store::list(&ctx.db(), open, 200, None).unwrap().into_iter().filter(|n| n["dedupeKey"] == "health:ffmpeg").collect::<Vec<_>>();
        // (each start has its own Notes)
        let start = || startup_check(&*ctx, &h, &Notes::new(ctx.clone()), None);
        start();
        let id = ffmpeg(true)[0]["id"].as_f64().unwrap();
        Notes::new(ctx.clone()).dismiss(id).unwrap();
        start();
        assert_eq!((ffmpeg(true).len(), ffmpeg(false).len()), (0, 1), "not raised again at the next start");
        *ctx.ffmpeg.lock().unwrap() = "true".into();
        start();
        *ctx.ffmpeg.lock().unwrap() = "/nonexistent/ffmpeg".into();
        start();
        assert_eq!(ffmpeg(true).len(), 1, "it passed in between: a new one");
    }

    #[test]
    fn the_startup_check_raises_and_clears_notifications() {
        let ctx = FakeCtx::new();
        let notes = Notes::new(ctx.clone());
        let h = Health::default();
        startup_check(&*ctx, &h, &notes, None);
        let open = store::list(&ctx.db(), true, 200, None).unwrap();
        let titles: Vec<&str> = open.iter().map(|n| n["title"].as_str().unwrap()).collect();
        assert!(titles.contains(&"Startup check: ffmpeg runs: spawn /nonexistent/ffmpeg ENOENT"), "{titles:?}");
        assert_eq!(open.iter().find(|n| n["dedupeKey"] == "health:ffmpeg").unwrap()["message"], "The image is damaged: install it again (see Settings → Updates).");
        assert!(ctx.logs.lock().unwrap().iter().any(|(s, l, t)| s == "health" && *l == Level::Error && t.starts_with("Startup check: ffmpeg runs (spawn")));
        // a fixed ffmpeg clears it at the next start
        *ctx.ffmpeg.lock().unwrap() = "true".into();
        startup_check(&*ctx, &h, &notes, None);
        assert!(store::list(&ctx.db(), true, 200, None).unwrap().iter().all(|n| n["dedupeKey"] != "health:ffmpeg"));
    }
}

#[cfg(test)]
mod readonly_tests {
    use super::*;
    use crate::ops::{testing::FakeCtx,ctx::VehicleInfo};
    use std::os::unix::fs::{PermissionsExt,MetadataExt};
    #[test]
    fn readonly_health_names_child_folders_without_writing_to_them() {
        let ctx=FakeCtx::new(); let root=ctx.data_dir().join("footage");
        let folder=root.join("SavedClips/generated"); std::fs::create_dir_all(&folder).unwrap();
        let before=std::fs::metadata(&folder).unwrap();
        std::fs::set_permissions(&folder,std::fs::Permissions::from_mode(0o555)).unwrap();
        ctx.vehicles.lock().unwrap().push(VehicleInfo{id:"generated".into(),name:"Generated".into(),roots:vec![root.to_string_lossy().into()],..Default::default()});
        let findings=checks(&*ctx,None);
        std::fs::set_permissions(&folder,std::fs::Permissions::from_mode(0o755)).unwrap();
        let finding=findings.iter().find(|c|c["id"].as_str().is_some_and(|id|id.starts_with("converter-folders-")));
        assert!(finding.is_some(),"missing folder health finding: {findings:?}");
        let finding=finding.unwrap(); assert_eq!(finding["status"],"warn");
        let text=finding.to_string(); for expected in ["1 folder", "SavedClips/generated", "uid/gid", "read and search", "write and search", "new footage"] {assert!(text.contains(expected),"{expected}: {text}");}
        let after=std::fs::metadata(&folder).unwrap(); assert_eq!((before.mtime(),before.mtime_nsec()),(after.mtime(),after.mtime_nsec()));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(),0);
        assert!(!checks(&*ctx,None).iter().any(|c|c["id"].as_str().is_some_and(|id|id.starts_with("converter-folders-"))),"healthy folder scans must preserve existing health answers");
    }
}
