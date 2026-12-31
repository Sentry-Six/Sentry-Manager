//! The ops area on core: `OpsCtx` on core's state (manager.db through core's
//! connection, the audit and app logs, the live-update hub, the footage
//! area's vehicles and shares, core's TLS), its routes and `/metrics`.

use super::{raw, Server};
use crate::core::http::RawReq;
use crate::core::{Ctx as CoreCtx, HttpError, Reply};
use crate::ops::ctx::*;
use axum::body::Body;
use axum::http::Response;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, MutexGuard, Weak};

pub struct CoreOps {
    srv: Weak<Server>,
    state: Arc<crate::core::AppState>,
}

/// A summary's days until its share is full; None when a policy keeps it from filling.
fn days_left_of(summary: &Value) -> Option<f64> {
    let s = &summary["storage"];
    if s["capped"] == true { None } else { s["daysLeft"].as_f64() }
}

/// One vehicle as ops sees it, from the footage area.
pub fn vehicle_info(srv: &Server, id: &str) -> Option<VehicleInfo> {
    let app = srv.app();
    let v = app.vehicle(id)?;
    let st = app.state_of(&v.id);
    let totals = st.as_ref().filter(|s| s.scanned).map(|s| crate::inventory::totals(&s.recordings, s.files, s.scanned_at.unwrap_or(0.0)));
    let status = app.vehicles.share(&v.id).map(|s| {
        let x = s.state();
        // (a folder that answers without its footage, e.g. its drive is not mounted, is told like
        // a share that does not: one alert, gone with the next good scan)
        let unseen = st.as_ref().filter(|s| s.unseen && x.healthy).and_then(|s| s.last_error.clone());
        ShareStatus {
            healthy: x.healthy && unseen.is_none(),
            writable: x.writable,
            read_only: x.read_only,
            full: x.full,
            free_bytes: x.free_bytes.map(|b| b as f64),
            total_bytes: x.total_bytes.map(|b| b as f64),
            last_error: unseen.or(x.last_error),
            hint: x.hint,
            warning: x.warning,
        }
    });
    // (diagnostics: what manager.db could not give is unknown, not 0; logged once until it can)
    let summary = crate::footage::routes::vehicle_summary(app, &v);
    let bin = app.core.db().bin_totals(&v.id);
    let policy = crate::footage::policies::get(app, &v.id);
    let unread = [summary.as_ref().err().map(|e| e.message.clone()), bin.as_ref().err().map(|e| e.to_string()), policy.as_ref().err().map(|e| e.message.clone())].into_iter().flatten().next();
    if app.footage.unread.first(&format!("diagnostics:{}", v.id), unread.is_some()) {
        srv.state.log.warn(format!("Diagnostics of {}: part of what manager.db keeps could not be read: {}", v.id, unread.unwrap_or_default()));
    }
    let src = |k: &str| v.source.get(k).and_then(Value::as_str).map(String::from);
    let smb = v.is_smb();
    Some(VehicleInfo {
        id: v.id.clone(),
        name: v.name.clone(),
        roots: vec![v.root.to_string_lossy().into_owned(), app.studio_root(&v).to_string_lossy().into_owned()]
            .into_iter()
            .chain(src("path"))
            .collect(),
        source_type: src("type"),
        share: if smb { src("share") } else { None },
        username: if smb { src("username") } else { None },
        domain: if smb { src("domain") } else { None },
        status,
        footage_bytes: totals.as_ref().and_then(|t| t["bytes"].as_f64()),
        recordings: totals.as_ref().and_then(|t| t["recordings"].as_f64()),
        bin_bytes: bin.as_ref().ok().map(|(_, bytes)| *bytes as f64),
        days_left: summary.as_ref().ok().and_then(days_left_of),
        policy: policy.unwrap_or(Value::Null),
        footage_minutes: totals.as_ref().and_then(|t| t["minutes"].as_f64()),
        bin_items: bin.as_ref().ok().map(|(items, _)| *items as f64),
    })
}

impl CoreOps {
    fn srv(&self) -> Option<Arc<Server>> {
        self.srv.upgrade()
    }
}

fn health_folder_configs(vehicles: &[VehicleInfo], setups: &[Value]) -> Vec<Value> {
    let mut configs = Vec::<Value>::new();
    for c in setups {
        if !configs.iter().any(|v| v["sourceRoot"] == c["sourceRoot"] && v["destinationRoot"] == c["destinationRoot"]) {
            configs.push(c.clone());
        }
    }
    for vehicle in vehicles {
        // The share root, Studio's TeslaCam directory and the source path can
        // identify the same vehicle. A second, unscoped walk of its parent
        // would put the protected folders back in the startup warning.
        if vehicle.roots.iter().any(|root| setups.iter().any(|c| c["sourceRoot"].as_str() == Some(root))) { continue; }
        for root in &vehicle.roots {
            let fallback = json!({"sourceRoot":root});
            if !configs.contains(&fallback) { configs.push(fallback); }
        }
    }
    configs
}

#[cfg(test)]
#[test]
fn folder_scope_health_uses_vehicle_setup_for_all_its_root_aliases() {
    let car = VehicleInfo { roots: vec!["/cars/a".into(), "/cars/a/TeslaCam".into(), "/cars/a".into()], ..Default::default() };
    let other = VehicleInfo { roots: vec!["/cars/b".into()], ..Default::default() };
    let setup = json!({"sourceRoot":"/cars/a/TeslaCam","keepRecent":{"days":30,"zone":"UTC"},"includedGroups":["SavedClips"]});
    let configs = health_folder_configs(&[car, other], std::slice::from_ref(&setup));
    assert_eq!(configs.len(), 2, "{configs:?}");
    assert!(configs.contains(&setup));
    assert!(configs.contains(&json!({"sourceRoot":"/cars/b"})));
}

impl OpsCtx for CoreOps {
    fn db(&self) -> MutexGuard<'_, Connection> {
        self.state.db.conn()
    }
    fn read_db(&self) -> MutexGuard<'_, Connection> {
        self.state.db.reader()
    }
    fn quick_check(&self) -> Result<String, String> {
        self.state.db.quick_check().map_err(|e| e.to_string())
    }
    fn vacuum_into(&self, target: &str) -> Result<(), String> {
        self.state.db.vacuum_into(target).map_err(|e| e.to_string())
    }
    fn data_dir(&self) -> PathBuf {
        self.state.config.data.clone()
    }
    fn app_root(&self) -> PathBuf {
        self.state.config.app_root.clone()
    }
    fn audit(&self, level: Level, line: &str) {
        match level {
            Level::Debug | Level::Info => self.state.audit.info(line),
            Level::Warn => self.state.audit.warn(line),
            Level::Error => self.state.audit.error(line),
        }
    }
    fn log(&self, scope: &str, level: Level, line: &str) {
        let s = self.state.logger.scope(scope);
        match level {
            Level::Debug => s.debug(line),
            Level::Info => s.info(line),
            Level::Warn => s.warn(line),
            Level::Error => s.error(line),
        }
    }
    fn announce(&self, topic: &str) {
        self.state.announce(topic);
    }
    fn vehicles(&self) -> Vec<VehicleInfo> {
        let Some(srv) = self.srv() else { return Vec::new() };
        srv.app().vehicles.list().iter().filter_map(|v| vehicle_info(&srv, &v.id)).collect()
    }
    fn converter_folders(&self)->Vec<Value> {
        let setups = match self.srv().and_then(|s| s.converter().cloned()) {
            Some(converter) => {
                let state = converter.runtime.auto.get_state();
                state["settings"]["configs"].as_array().into_iter().flatten().chain(state["saved"].as_array().into_iter().flatten()).cloned().collect()
            }
            None => crate::converter::auto_convert::stored_folder_configs(&self.data_dir().join("converter/converter-auto")),
        };
        health_folder_configs(&self.vehicles(), &setups)
    }
    fn vehicle_of_source(&self, source_root: &str) -> Result<Option<String>, String> {
        let Some(srv) = self.srv() else { return Err("the server is stopping".into()) };
        Ok(super::converter::try_vehicle_of(&srv, source_root)?.map(|v| v.id))
    }
    fn vehicle_shares(&self) -> Vec<(String, Option<String>, Option<String>)> {
        // (vehicle_info's name, first root and source type, without the summaries: the
        // vehicle by its id is the list's first with that id)
        let Some(srv) = self.srv() else { return Vec::new() };
        let list = srv.app().vehicles.list();
        list.iter()
            .filter_map(|v| list.iter().find(|x| x.id == v.id))
            .map(|v| (v.name.clone(), Some(v.root.to_string_lossy().into_owned()), v.source.get("type").and_then(Value::as_str).map(String::from)))
            .collect()
    }
    fn stats_busy(&self) -> bool {
        // (converter().running, without building the rest of its answer)
        self.srv().and_then(|s| s.converter().cloned()).is_some_and(|conv| conv.jobs.lock().unwrap().values().any(|st| super::converter::RUNNING.contains(&st.as_str())))
    }
    fn converter(&self) -> ConverterInfo {
        let srv = self.srv();
        let Some(conv) = srv.as_ref().and_then(|s| s.converter()) else {
            let message = srv.as_ref().and_then(|s| s.converter_failure()).map(String::from);
            let code = if message.is_some() { "CONVERTER_FAILED" } else { "CONVERTER_STARTING" };
            return ConverterInfo { error: Some(code.into()), message, ..Default::default() };
        };
        let running = conv.jobs.lock().unwrap().values().any(|st| super::converter::RUNNING.contains(&st.as_str()));
        ConverterInfo {
            ready: true,
            // (runtime.js capabilities: the staging manager's, with destinationContainment)
            capabilities: {
                let mut c = conv.runtime.staging.capabilities();
                c["destinationContainment"] = json!("pathname-revalidated-non-atomic");
                c
            },
            error: None,
            message: None,
            encoding_now: conv.runtime.encoding_now(),
            running,
            // (renameat2(RENAME_NOREPLACE) is called directly: no helper program is needed)
            native_helper: true,
        }
    }
    fn select_encoder(&self) -> Option<Encoder> {
        // rt.selectEncoder('h265'): the planner's test encodes, the choice kept (encoderPlanner.js)
        let srv = self.srv()?;
        let s = srv.planner().select("h265", true).ok().flatten()?;
        Some(Encoder { codec: s.codec, hardware: s.hardware })
    }
    fn detect_gpus(&self) -> Value {
        crate::ops::gpu::detect_gpus_cached()
    }
    fn usable_gpus(&self) -> usize {
        crate::ops::gpu::usable_gpus(&self.detect_gpus()).len()
    }
    fn tls(&self) -> Option<TlsInfo> {
        let error = self.state.tls.as_ref().and_then(|t| match t.status() {
            Ok(s) => s["error"].as_str().filter(|e| !e.is_empty()).map(String::from),
            Err(e) => Some(e),
        });
        Some(TlsInfo { mode: self.tls_mode(), trust_proxy: self.state.config.trust_proxy, error, detail: None })
    }
    fn ffmpeg_path(&self) -> String {
        self.state.config.ffmpeg.clone()
    }
    fn ffprobe_path(&self) -> String {
        self.state.config.ffprobe.clone()
    }
    fn ui_pack(&self) -> String {
        self.srv().and_then(|s| s.ui().and_then(|u| u.packs.active())).unwrap_or_else(|| "original".into())
    }
    fn identifiers(&self) -> Result<Vec<String>, String> {
        // (what only other areas know: account names, place names and labels, FOOTAGE_ROOT;
        // ops::diag::identifiers adds the rest)
        let mut ids: Vec<String> = self.state.db.list_users().map_err(|e| e.to_string())?.into_iter().map(|(n, _)| n).collect();
        if let Some(Value::Array(places)) = self.state.db.get("places").map_err(|e| e.to_string())? {
            for p in places {
                for k in ["name", "label"] {
                    if let Some(x) = p[k].as_str() {
                        ids.push(x.to_string());
                    }
                }
            }
        }
        if let Some(r) = self.state.config.env.get("FOOTAGE_ROOT").filter(|r| !r.is_empty()) {
            ids.push(r.clone());
        }
        Ok(ids)
    }
    fn jobs_queued(&self) -> usize {
        self.srv().and_then(|s| s.converter().map(|c| c.jobs.lock().unwrap().values().filter(|st| st.as_str() == "waiting").count())).unwrap_or(0)
    }
    fn shutdown(&self, reason: &str) {
        crate::core::server::shutdown(&self.state, reason);
    }
    fn active_encodes(&self) -> Vec<crate::ops::stats::ActiveEncode> {
        let Some(conv) = self.srv().and_then(|s| s.converter().cloned()) else { return Vec::new() };
        conv.runtime.active_encodes().iter().filter_map(|e| Some(crate::ops::stats::ActiveEncode { pid: e["pid"].as_i64()?, encoder: e["encoder"].as_str().map(String::from) })).collect()
    }
    fn job_progress(&self, job: &str) -> Option<(f64, f64)> {
        let conv = self.srv()?.converter()?.clone();
        // (the job without copies of its clips: what job_progress reads of them, their counts,
        // is what slim keeps; a 40,000-clip job was copied whole at every sample)
        let s = conv.runtime.service.get_snap(job).ok()?;
        Some(super::converter::job_progress(&super::converter::slim_snap(&s)))
    }
    fn request_rapl(&self) {
        if let Some(link) = self.state.supervisor.get() {
            link.rapl_on();
        }
    }
    fn recent_jobs(&self, limit: usize) -> Vec<Value> {
        // (diagnostics: the failure is logged, and so in the report's own log lines)
        match self.state.db.jobs(limit as i64, None) {
            Ok(jobs) => jobs.into_iter().map(|j| json!({ "type": j.kind, "status": j.status, "title": j.title, "detail": j.detail, "startedAt": j.started_at, "finishedAt": j.finished_at })).collect(),
            Err(e) => {
                self.state.log.warn(format!("Recent jobs not read for the diagnostics: {e}"));
                Vec::new()
            }
        }
    }
    fn access_settings(&self) -> Value {
        self.state.access.get()
    }
    fn places_count(&self) -> usize {
        match self.state.db.get("places") {
            Ok(p) => p.and_then(|p| p.as_array().map(|a| a.len())).unwrap_or(0),
            Err(e) => {
                self.state.log.warn(format!("Saved places not counted for the diagnostics: {e}"));
                0
            }
        }
    }
    fn sentry_usb_infos(&self) -> Vec<(Value, f64)> {
        // index.js sentryUsbInfos: each vehicle's Sentry USB info file, as the CAN area read it
        let Some(s) = self.srv() else { return Vec::new() };
        let Some(can) = s.can().cloned() else { return Vec::new() };
        s.app()
            .vehicles
            .list()
            .iter()
            .filter_map(|v| can.usb.device(&v.id))
            .filter(|d| crate::ops::js::truthy(&d["info"]))
            .map(|d| (d["info"]["version"].clone(), d["info"]["writtenUnix"].as_f64().unwrap_or(f64::NAN)))
            .collect()
    }
    fn driven_metres(&self) -> f64 {
        // index.js drivenMetres: the speed index's one speed (m/s) a second, summed over every
        // footage day of every vehicle
        let Some(s) = self.srv() else { return 0.0 };
        let Some(viewer) = s.viewer().cloned() else { return 0.0 };
        let app = s.app();
        let mut m = 0.0;
        for v in app.vehicles.list() {
            let Some(st) = app.state_of(&v.id).filter(|st| st.scanned) else { continue };
            for d in crate::footage::inventory::footage_days(&st.recordings) {
                for (_, sp) in viewer.speed_index.day(&v.id, &d) {
                    for x in sp.as_array().into_iter().flatten() {
                        if let Some(x) = x.as_f64().filter(|x| x.is_finite() && *x > 0.0) {
                            m += x;
                        }
                    }
                }
            }
        }
        m
    }
    fn can_status(&self) -> Value {
        self.srv().and_then(|s| s.can().map(|c| c.index.status().to_json())).unwrap_or_else(|| json!({}))
    }
    fn car_models(&self) -> Vec<Option<String>> {
        let Some(s) = self.srv() else { return Vec::new() };
        let app = s.app();
        // (a model that cannot be worked out now is unknown, and said)
        app.vehicles
            .list()
            .iter()
            .map(|v| {
                let c = s.can()?.car_summary(&super::footage::car_of(app, v));
                c.map_err(|e| self.state.log.warn(format!("The car model of {} is left out of the report: {e}", v.id))).ok()?["modelLabel"].as_str().map(String::from)
            })
            .collect()
    }
    fn clips_arrived(&self, since_ms: i64) -> (f64, f64) {
        let Some(s) = self.srv() else { return (0.0, 0.0) };
        let app = s.app();
        let (mut a, mut b) = (0.0, 0.0);
        for v in app.vehicles.list() {
            if let Some(st) = app.state_of(&v.id) {
                let (x, y) = crate::inventory::arrived_clips(&st.file_list, since_ms as f64);
                a += x as f64;
                b += y as f64;
            }
        }
        (a, b)
    }
    fn node_powers(&self) -> Vec<crate::ops::node_power::NodeRow> {
        self.srv().and_then(|s| s.nodes().map(|n| n.nodes.power_rows())).unwrap_or_default()
    }
    fn heartbeat_hardware(&self) -> Value {
        // convertStats.js heartbeatHardware: the CPU, the usable GPUs, the conversion speed, the paired nodes
        let Some(s) = self.srv() else { return Value::Null };
        let nodes = s.nodes().map(|n| n.nodes.hardware()).unwrap_or_default();
        let cpu = crate::ops::diag::cpu_model();
        match s.converter() {
            Some(c) => crate::converter::stats::heartbeat_hardware(&self.detect_gpus(), cpu.as_deref(), &c.convert_stats, &nodes, 8),
            None => {
                let gpus: Vec<Value> = crate::ops::gpu::usable_gpus(&self.detect_gpus()).iter().map(|g| g["name"].clone()).collect();
                json!({ "cpu": cpu, "gpus": gpus, "convert": { "fps": null, "encoder": null, "device": null, "api": null, "codec": null }, "nodes": nodes })
            }
        }
    }
    fn encoder_block(&self, snapshot: &Value, energy: &Value) -> Value {
        self.srv().and_then(|s| s.converter().map(|c| c.runtime.encoder_block(snapshot, energy))).unwrap_or(Value::Null)
    }
    fn trust_proxy(&self) -> bool {
        self.state.config.trust_proxy
    }
    fn proxies_left_out(&self) -> Vec<String> {
        let c = &self.state.config;
        if c.trust_proxy { crate::core::client_addr::proxy_matcher(c.trusted_proxies.as_deref()).1 } else { Vec::new() }
    }
    fn any_local_proxy(&self) -> bool {
        self.state.config.trust_proxy && self.state.config.trusted_proxies.as_deref().is_none_or(|s| s.trim().is_empty())
    }
    fn tls_mode(&self) -> String {
        self.state.config.tls_mode.clone()
    }
    fn supervised(&self) -> bool {
        self.state.config.supervised
    }
    fn log_search(&self, from_ms: i64, min_level: Level, limit: usize) -> Vec<LogLine> {
        let level = |l: &str| match l {
            "debug" => Level::Debug,
            "warn" => Level::Warn,
            "error" => Level::Error,
            _ => Level::Info,
        };
        let q = crate::core::log::Search { lines: crate::core::log::Lines::All, from: Some(from_ms), to: None, text: String::new(), min_level: min_level.name().to_string(), limit };
        self.state.logger.search(&q).into_iter().map(|e| LogLine { at: e.at, level: level(&e.level), scope: e.scope.clone(), message: e.message.clone() }).collect()
    }
    fn system_summary(&self, placeholders: bool) -> Value {
        let (platform, arch) = crate::ops::build::platform_arch();
        let build = crate::ops::build::read_build_info(&self.state.config.app_root);
        let conv = self.converter();
        json!({
            "made": crate::ops::js::iso(crate::ops::store::now_ms()), "version": build, "node": null, "platform": format!("{platform} {arch}"),
            "supervised": self.supervised(), "tlsMode": self.tls_mode(), "trustProxy": self.state.config.trust_proxy, "timezone": self.state.config.tz,
            "gpus": self.detect_gpus(), "converter": conv.with_failure(json!({ "ready": conv.ready })),
            "vehicles": self.vehicles().iter().enumerate().map(|(i, v)| {
                let st = v.status.clone().unwrap_or_default();
                json!({ "vehicle": if placeholders { format!("<vehicle-{}>", i + 1) } else { v.name.clone() }, "type": v.source_type, "healthy": st.healthy, "writable": st.writable, "freeBytes": st.free_bytes, "totalBytes": st.total_bytes, "recordings": v.recordings, "policy": v.policy })
            }).collect::<Vec<_>>(),
            "uiPack": self.ui_pack()
        })
    }
}

pub fn make(srv: &Arc<Server>) -> Arc<crate::ops::Ops> {
    let ctx = Arc::new(CoreOps { srv: Arc::downgrade(srv), state: srv.state.clone() });
    crate::ops::Ops::new(ctx, Arc::new(crate::ops::net::Https), crate::ops::Ops::process_env())
}

fn to_res(reply: crate::ops::Reply) -> crate::core::http::Res {
    let mut b = Response::builder().status(reply.status);
    for (k, v) in &reply.headers {
        b = b.header(k.as_str(), v.as_str());
    }
    b.body(Body::from(reply.body)).unwrap()
}

/// An ops route for core's router.
pub fn answer(srv: &Arc<Server>, c: &mut CoreCtx) -> Result<Reply, HttpError> {
    let Some(ops) = srv.ops() else { return Err(HttpError::not_found()) };
    let body = c.body.clone().unwrap_or(Value::Null);
    let caller = Caller { user: c.user.clone(), client: c.client.clone(), confirmed: c.state.auth.recently_confirmed(&c.view()), https: c.secure };
    let auth = c.headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(String::from);
    let r = crate::ops::Request { method: c.method.as_str(), path: &c.raw_path, query: &c.query, body: &body, caller: &caller, authorization: auth.as_deref() };
    match ops.handle(&r) {
        Some(reply) => raw(to_res(reply), c),
        None => Err(HttpError::not_found()),
    }
}

/// GET /metrics with its own token (before core's checks, as index.js).
pub fn metrics(srv: &Arc<Server>, q: &RawReq) -> crate::core::http::Res {
    let Some(ops) = srv.ops() else { return crate::core::http::error_json(404, "Not found", None, "") };
    let path = q.req.uri().path().to_string();
    let query = std::collections::HashMap::new();
    let caller = Caller { user: None, client: q.client.clone(), confirmed: false, https: q.secure };
    let auth = q.req.headers().get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(String::from);
    let r = crate::ops::Request { method: q.req.method().as_str(), path: &path, query: &query, body: &Value::Null, caller: &caller, authorization: auth.as_deref() };
    match ops.handle(&r) {
        Some(reply) => to_res(reply),
        None => crate::core::http::error_json(404, "Not found", None, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_a_policy_keeps_from_filling_has_no_days_until_full() {
        assert_eq!(days_left_of(&json!({ "storage": { "daysLeft": 10, "capped": false } })), Some(10.0));
        assert_eq!(days_left_of(&json!({ "storage": { "daysLeft": 10, "capped": true } })), None);
        assert_eq!(days_left_of(&json!({ "storage": null })), None);
    }
}
