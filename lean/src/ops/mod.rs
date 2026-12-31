//! The ops area (lean/PORT_PLAN.md): notifications and their rules, health
//! checks with the startup self-check and the banner, database snapshots,
//! power price and savings, image updates, metrics, the opt-in feedback and
//! diagnostics reports, system info, the server monitor (stats with history,
//! CSV, GPUs, power and energy, data used, disks, shares, sensors, processes,
//! alerts, node power) and the support bundle.
//!
//! Handlers are plain functions over `ctx::OpsCtx`; `routes` maps a request
//! to them and answers with a `Reply`, which `api.rs` turns into HTTP. The
//! hooks other areas call are methods on `Ops` (see "hooks" below).

pub mod build;
pub mod ctx;
pub mod diag;
pub mod gpu;
pub mod health;
pub mod js;

pub mod net;
pub mod node_power;
pub mod notes;
pub mod power;
pub mod reports;
pub mod snapshots;
pub mod stats;
pub mod store;
pub mod sys;
pub mod updates;

/// A fake of the rest of the server, for the ops tests (unit and tests/).
#[doc(hidden)]
pub mod testing;
pub mod routes;
pub mod zip;

#[cfg(test)]
mod hooks_tests;

pub use routes::{access, Access, Reply, Request};

use ctx::{Level, OpsCtx};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// JSON.stringify(value, null, 2)
pub fn js_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// A conversion job as the converter's snapshots show it (index.js
/// runtime.service.subscribe 'snapshot' events), as far as ops needs it.
#[derive(Clone, Debug, Default)]
pub struct JobSnapshot {
    pub id: String,
    /// encoderStats.js RUNNING has its state (the job converts now)
    pub running: bool,
    /// the vehicle its source root belongs to (vehicleForReal / vehicleForPath)
    pub vehicle_id: Option<String>,
    /// counters.savedBytes
    pub saved_bytes: f64,
    /// jobProgress(s).clips
    pub clips: f64,
    /// config.sourceRoot (the vehicle is looked up again when it could not be read)
    pub source_root: String,
    /// the vehicles could not be read for this snapshot (manager.db): vehicle_id is unknown
    pub vehicle_unread: bool,
    /// when the job saved what it did (a job that does not run now: its last change); None: now
    pub at_ms: Option<i64>,
}

/// The most savings snapshots kept to try again.
const PENDING_SAVINGS: usize = 1000;

/// The benchmark's energy token (index.js powerMeter.start).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterToken {
    wh: f64,
    seconds: f64,
    at: i64,
    id: u64,
}

#[derive(Default)]
struct Converting {
    /// the jobs that run now: the energy is counted for them
    jobs: Vec<String>,
    /// the benchmark's token while it measures
    benchmarking: Option<MeterToken>,
    next: u64,
}

/// The ops area's state: one per server.
pub struct Ops {
    pub ctx: Arc<dyn OpsCtx>,
    pub notes: Arc<notes::Notes>,
    pub health: Arc<health::Health>,
    pub snapshots: Arc<snapshots::Snapshots>,
    pub updates: Arc<updates::ImageUpdates>,
    pub reports: Arc<reports::Reports>,
    pub stats: Arc<stats::Stats>,
    pub build_info: Value,
    pub started_at: i64,
    /// when a page last asked for /api/stats (the RAPL keep-alive)
    stats_asked_at: Mutex<i64>,
    converting: Arc<Mutex<Converting>>,
    /// what manager.db failed lately in the background (a price, a job's savings): logged once until it works
    unread: Arc<crate::core::db::LogOnce>,
    /// what each job has added to the savings so far (job id -> bytes, clips), so a snapshot that adds
    /// nothing does not read the savings again
    seen: Mutex<HashMap<String, (f64, f64)>>,
    /// the last snapshot of each job whose savings could not be kept (manager.db, or its vehicle
    /// could not be read), with when it saved them: tried again once a minute
    pending: Mutex<HashMap<String, JobSnapshot>>,
}

/// The stats engine as index.js sets it up: the data folder and the shares,
/// the running ffmpegs, prices, job progress, alerts as notifications.
fn server_stats(ctx: &Arc<dyn OpsCtx>, notes: &Arc<notes::Notes>, converting: &Arc<Mutex<Converting>>, unread: &Arc<crate::core::db::LogOnce>, version: Value) -> Arc<stats::Stats> {
    let mut o = stats::StatsOptions::server(Some(ctx.data_dir()), version);
    let c = ctx.clone();
    let conv = converting.clone();
    // (called with the stats engine locked: never waits on `converting`, whose holders take
    // the engine's lock; held just now, it is busy anyway: a job or benchmark is changing)
    o.is_busy = Arc::new(move || {
        c.stats_busy()
            || match conv.try_lock() {
                Ok(g) => g.benchmarking.is_some(),
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().benchmarking.is_some(),
                Err(std::sync::TryLockError::WouldBlock) => true,
            }
    });
    let c = ctx.clone();
    o.read_shares = Arc::new(move || stats::shares_from(&c.data_dir(), c.vehicle_shares()));
    let c = ctx.clone();
    o.active_encodes = Arc::new(move || c.active_encodes());
    o.ffmpeg_path = ctx.ffmpeg_path();
    let c = ctx.clone();
    let u = unread.clone();
    // (a price that cannot be read is no price: the cost is unknown, logged once until it can)
    o.price_at = Arc::new(move |ms| {
        let pw = store::get(&c.read_db(), "power");
        if let (true, Err(e)) = (u.first("power", pw.is_err()), &pw) {
            c.log("stats", Level::Warn, &format!("The electricity price could not be read (costs are not counted until it can): {e}"));
        }
        power::price_at(&pw.ok().flatten().unwrap_or(Value::Null), ms)
    });
    let c = ctx.clone();
    o.job_progress = Arc::new(move |id| c.job_progress(id));
    let c = ctx.clone();
    o.log = Arc::new(move |level, m| c.log("stats", if level == "info" { Level::Info } else if level == "error" { Level::Error } else { Level::Warn }, m));
    let (c, n) = (ctx.clone(), notes.clone());
    o.on_alert = Some(Box::new(move |key, level, message| {
        c.log("stats", if level == "error" { Level::Error } else { Level::Warn }, message);
        if let Err(e) = n.raise(&store::Note::new("server", if level == "error" { "critical" } else { "warning" }, message).key(format!("server:{key}")).message("The page with the server's numbers shows them live.")) {
            c.log("stats", Level::Error, &format!("The alert {key} was not kept as a notification: {e}"));
        }
    }));
    let (c, n) = (ctx.clone(), notes.clone());
    o.on_alert_clear = Some(Box::new(move |key| {
        c.log("stats", Level::Info, &format!("Back to normal: {key}"));
        if let Err(e) = n.resolve(&format!("server:{key}")) {
            c.log("stats", Level::Error, &format!("The notification of the alert {key} was not cleared: {e}"));
        }
    }));
    // CPU power right away when sampling starts (the keep-alive follows)
    let c = ctx.clone();
    o.on_sampling = Some(Arc::new(move |on| {
        if on && c.supervised() {
            c.request_rapl();
        }
    }));
    stats::Stats::new(o)
}

impl Ops {
    /// `transport`: the registry and the report receiver (net::Https in the
    /// server, a fake in tests). `env`: REPORTS, REPORTS_URL,
    /// REPORTS_PUBLIC_KEY, NODE_ENV and UPDATE_CHECK as the process has them.
    pub fn new(ctx: Arc<dyn OpsCtx>, transport: Arc<dyn net::Transport>, env: HashMap<String, String>) -> Arc<Ops> {
        Ops::with_stats(ctx, transport, env, None)
    }

    /// As `new`, with a stats engine of the caller's (tests: a fake machine).
    pub fn with_stats(ctx: Arc<dyn OpsCtx>, transport: Arc<dyn net::Transport>, env: HashMap<String, String>, stats: Option<Arc<stats::Stats>>) -> Arc<Ops> {
        let build_info = build::read_build_info(&ctx.app_root());
        let notes = notes::Notes::new(ctx.clone());
        let update_off = env.get("UPDATE_CHECK").is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "off" | "false" | "0" | "no"));
        let own = updates::own_critical_level(&ctx.app_root());
        let updates = Arc::new(updates::ImageUpdates::new(ctx.clone(), Some(notes.clone()), transport.clone(), &build_info, !update_off, own));
        updates.announce();
        let reports = reports::Reports::new(ctx.clone(), env, build_info.clone(), transport, None);
        // (the server line's version: stats/host.js appVersion)
        let version = build::app_version(&ctx.app_root()).map_or(Value::Null, Value::String);
        // Server alerts from before a restart: the new run raises them again if they still hold
        if let Err(e) = store::resolve_prefix(&ctx.db(), "server:") {
            ctx.log("server", Level::Warn, &format!("Server alerts from before the restart were not cleared: {e}"));
        }
        let converting = Arc::new(Mutex::new(Converting::default()));
        let unread = Arc::new(crate::core::db::LogOnce::default());
        let stats = stats.unwrap_or_else(|| server_stats(&ctx, &notes, &converting, &unread, version));
        let ops = Arc::new(Ops {
            snapshots: Arc::new(snapshots::Snapshots::new(&ctx.data_dir())),
            stats,
            health: Arc::new(health::Health::default()),
            notes,
            updates,
            reports,
            build_info,
            started_at: store::now_ms(),
            stats_asked_at: Mutex::new(0),
            converting,
            unread,
            seen: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            ctx,
        });
        let weak = Arc::downgrade(&ops);
        let (w1, w2, w3) = (weak.clone(), weak.clone(), weak);
        ops.reports.set_sources(reports::Sources {
            diagnostics: Box::new(move |_| w1.upgrade().map_or(json!({}), |o| diag::diagnostics(&o))),
            heartbeat: Box::new(move || w2.upgrade().map_or(Ok(json!({})), |o| diag::heartbeat(&o))),
            identifiers: Box::new(move || w3.upgrade().map_or_else(|| Ok(Vec::new()), |o| diag::identifiers(&*o.ctx))),
        });
        // savings by month: what was counted before months were kept goes to
        // the month its conversion finished (the job history)
        {
            let db = ops.ctx.db();
            if let Err(e) = power::backfill(&db, |job| month_of_job(&db, job)) {
                ops.ctx.log("server", Level::Warn, &format!("Space saved by month was not filled in from the job history (tried again at the next start): {e}"));
            }
            match power::mend_months(&db, |job| month_of_job(&db, job), |job| job_cleared_at(&db, job)) {
                Ok(v) if !v.is_empty() => ops.ctx.log("server", Level::Info, "Space saved by month held more than the total of a vehicle started over: corrected"),
                Ok(_) => {}
                Err(e) => ops.ctx.log("server", Level::Warn, &format!("Space saved by month was not checked against the totals (tried again at the next start): {e}")),
            }
            // (unread: each job's first snapshot reads the savings)
            if let Ok(seen) = power::seen_jobs(&db) {
                *ops.seen.lock().unwrap() = seen;
            }
        }
        ops
    }

    /// The environment names ops reads, from the process.
    pub fn process_env() -> HashMap<String, String> {
        let mut env = reports::Reports::process_env();
        if let Ok(v) = std::env::var("UPDATE_CHECK") {
            env.insert("UPDATE_CHECK".into(), v);
        }
        env
    }

    /// The background work: the startup self-check a minute after the start,
    /// the daily database snapshot (a minute after the start, then checked
    /// hourly), the image check (soon after the start, then every 12 hours),
    /// the once-a-minute housekeeping (the update check, the stats' daily
    /// network reading), the RAPL keep-alive and the opt-in reports' timers.
    pub fn start(self: &Arc<Self>) {
        // One thread for both minute-after-start jobs, in Node's order: its
        // snapshot timer is set before the startup check's, both for 60 s, so
        // the first snapshot is always there when the check looks for it.
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(60));
            let mut first = true;
            loop {
                let day = snapshots::utc_day(store::now_ms());
                let r = me.snapshots.take(&|t: &str| me.ctx.vacuum_into(t), &day, false);
                match r {
                    Ok(Some(name)) => me.ctx.log("snapshots", Level::Info, &format!("Database snapshot {name} saved")),
                    Ok(None) => {}
                    Err(e) => me.ctx.log("snapshots", Level::Warn, &format!("Database snapshot failed: {e}")),
                }
                if first {
                    first = false;
                    // (none listed: maybe only unreadable now, so nothing is cleared)
                    let ids: Vec<String> = me.ctx.vehicles().into_iter().map(|v| v.id).collect();
                    if !ids.is_empty() {
                        if let Err(e) = me.notes.forget_missing(&ids) {
                            me.ctx.log("server", Level::Warn, &format!("Alerts of removed vehicles were not cleared: {e}"));
                        }
                    }
                    health::startup_check(&*me.ctx, &me.health, &me.notes, Some(&me.snapshots));
                }
                std::thread::sleep(Duration::from_secs(3600));
            }
        });
        let me: Weak<Ops> = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            // (index.js ticks these with its housekeeping, once a minute)
            std::thread::sleep(Duration::from_secs(60));
            let Some(me) = me.upgrade() else { return };
            me.retry_savings();
            me.updates.tick();
            // data used: the network counters once a day, with no page open too
            me.stats.tick();
            me.forget_full_disks(&me.stats.snapshot());
            // (on a thread of its own: a check can take a while)
            if me.health.recheck_due(&*me.ctx, store::now_ms()) {
                std::thread::spawn(move || {
                    me.run_health();
                });
            }
        });
        // CPU power: the root supervisor reads the energy counters while asked
        let me: Weak<Ops> = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(10));
            let Some(me) = me.upgrade() else { return };
            me.rapl_keepalive();
        });
        self.reports.start();
    }

    /// Every health check now; what is in order clears its old notification.
    pub fn run_health(&self) -> Value {
        health::run_and_clear(&*self.ctx, &self.health, &self.notes, Some(&self.snapshots))
    }

    /// The keep-alive's step: ask for RAPL while sampling or a page asked lately.
    pub fn rapl_keepalive(&self) {
        let asked = *self.stats_asked_at.lock().unwrap();
        if self.ctx.supervised() && (self.stats.sampling() || store::now_ms() - asked < 20_000) {
            self.ctx.request_rapl();
        }
    }

    /// At shutdown.
    pub fn stop(&self) {
        self.reports.stop();
        self.stats.stop();
    }

    /// A dismissed "disk is nearly full" alert is over once the disk has clearly more room again
    /// (that may have come while the server was off, when no alert's end tells it).
    fn forget_full_disks(&self, body: &Value) {
        let done = self.notes.dismissed_keys(notes::FS_FULL).and_then(|keys| {
            if keys.is_empty() {
                return Ok(());
            }
            let roomy: Vec<String> = stats::alerts::rules(body).iter().filter(|r| r.value.is_some_and(|v| v < r.clear)).map(|r| format!("server:{}", r.key)).collect();
            keys.iter().filter(|k| roomy.contains(k)).try_for_each(|k| self.notes.resolve(k))
        });
        if let Err(e) = done {
            self.ctx.log("server", Level::Warn, &format!("Dismissed disk alerts were not checked: {e}"));
        }
    }

    // ---- hooks other areas call

    /// The supervisor's `rapl-reading` message (core's link).
    pub fn rapl_reading(&self, message: &Value) {
        self.stats.set_rapl(message);
    }

    /// A server error answered with 500 (index.js: `reports.noteCrash(err, 'error')`), core's error path.
    pub fn note_server_error(&self, name: &str, message: &str, stack: &str) {
        self.reports.note_crash(name, message, stack, "error");
    }

    /// A crash the process is about to end with (uncaughtExceptionMonitor; a panic hook in Rust).
    pub fn note_crash(&self, name: &str, message: &str, stack: &str) {
        self.reports.note_crash(name, message, stack, "crash");
    }

    /// A node's power reading (nodes.js onPower): its share of a running job's energy.
    pub fn node_power(&self, node: &str, at: i64, w: Option<f64>, encoding: bool) {
        self.stats.node_power(node, at, w, encoding);
    }

    /// A converter job snapshot (index.js runtime.service.subscribe): the
    /// job's energy is counted while it runs (unless a benchmark measures),
    /// and its saved space goes onto its vehicle's total (savings.record).
    /// Also for the jobs listed at the start (savings of jobs from before).
    pub fn job_snapshot(&self, s: &JobSnapshot) {
        // (decided and marked under `converting`, so two snapshots mark in the order they decide;
        // the stats engine never waits on `converting`: is_busy only tries it)
        {
            let mut c = self.converting.lock().unwrap();
            if s.running != c.jobs.contains(&s.id) {
                if s.running {
                    c.jobs.push(s.id.clone());
                } else {
                    c.jobs.retain(|j| *j != s.id);
                }
                if c.benchmarking.is_none() {
                    self.stats.mark_jobs(&c.jobs);
                }
            }
        }
        self.record_savings(s);
    }

    /// recordSavings: a converter job's saved space, onto its vehicle's total.
    pub fn record_savings(&self, s: &JobSnapshot) {
        let bytes = if s.saved_bytes.is_finite() { s.saved_bytes } else { 0.0 };
        // (what a job added is kept under its id, whatever its vehicle: one that adds nothing
        // needs neither the savings nor its vehicle, so it never fills the retries)
        if self.seen.lock().unwrap().get(&s.id).is_some_and(|&(b, c)| bytes <= b && s.clips <= c) {
            self.pending.lock().unwrap().remove(&s.id);
            return;
        }
        if s.vehicle_unread {
            // (its vehicle is looked up again with the retry)
            self.keep_pending(s);
            return;
        }
        let Some(v) = &s.vehicle_id else { return };
        let r = power::record_at(&self.ctx.db(), &s.id, v, bytes, s.clips, s.at_ms.unwrap_or_else(store::now_ms));
        if let (true, Err(e)) = (self.unread.first("savings", r.is_err()), &r) {
            self.ctx.log("server", Level::Warn, &format!("Space saved by conversions is not counted until manager.db can be written: {e}"));
        }
        if r.is_ok() {
            self.pending.lock().unwrap().remove(&s.id);
            let mut seen = self.seen.lock().unwrap();
            let e = seen.entry(s.id.clone()).or_insert((0.0, 0.0));
            *e = (e.0.max(bytes), e.1.max(s.clips));
        } else {
            // (a running job's next snapshot adds it too; a finished one sends none)
            self.keep_pending(s);
        }
    }

    /// A snapshot whose savings were not kept, tried again by `retry_savings`; it is filed
    /// in the month it was saved in.
    fn keep_pending(&self, s: &JobSnapshot) {
        let mut p = self.pending.lock().unwrap();
        if p.len() >= PENDING_SAVINGS && !p.contains_key(&s.id) {
            return;
        }
        let mut kept = s.clone();
        kept.at_ms = Some(s.at_ms.unwrap_or_else(store::now_ms));
        p.insert(s.id.clone(), kept);
    }

    /// Once a minute: the savings not kept yet (their vehicle looked up again when it could not be read).
    pub fn retry_savings(&self) {
        let list: Vec<JobSnapshot> = self.pending.lock().unwrap().values().cloned().collect();
        for mut s in list {
            if s.vehicle_unread {
                match self.ctx.vehicle_of_source(&s.source_root) {
                    Ok(v) => {
                        s.vehicle_unread = false;
                        s.vehicle_id = v;
                    }
                    Err(_) => continue,
                }
                if s.vehicle_id.is_none() {
                    self.pending.lock().unwrap().remove(&s.id);
                    continue;
                }
            }
            self.record_savings(&s);
        }
    }

    /// The energy measured for a job (stats.energy().byJob[id]) as Jobs keeps it
    /// with a finished conversion: { wh, avgW, seconds, cost, nodeWh? }.
    pub fn job_energy(&self, job: &str) -> Value {
        let m = self.stats.energy()["byJob"][job].clone();
        if !m.is_object() {
            return Value::Null;
        }
        let mut e = json!({ "wh": m["wh"], "avgW": m["avgW"], "seconds": m["seconds"], "cost": m["cost"] });
        if js::truthy(&m["nodeWh"]) {
            e["nodeWh"] = m["nodeWh"].clone();
        }
        e
    }

    /// The benchmark's power meter starts a level (index.js powerMeter.start).
    pub fn meter_start(&self) -> MeterToken {
        let before = self.stats.energy()["byJob"]["benchmark"].clone();
        let mut c = self.converting.lock().unwrap();
        c.next += 1;
        let t = MeterToken { wh: before["wh"].as_f64().unwrap_or(0.0), seconds: before["seconds"].as_f64().unwrap_or(0.0), at: store::now_ms(), id: c.next };
        c.benchmarking = Some(t);
        self.stats.mark_job(Some("benchmark"));
        drop(c);
        t
    }

    /// The level ends: its energy ({ wh, avgW }) or None when nothing was measured.
    pub fn meter_stop(&self, token: MeterToken) -> Option<(f64, f64)> {
        {
            let mut c = self.converting.lock().unwrap();
            if c.benchmarking == Some(token) {
                // a conversion's own count carries on
                c.benchmarking = None;
                self.stats.mark_jobs(&c.jobs);
            }
        }
        let after = self.stats.energy()["byJob"]["benchmark"].clone();
        let wh = after["wh"].as_f64().map_or(0.0, |w| w - token.wh);
        let seconds = after["seconds"].as_f64().map_or(0.0, |s| s - token.seconds);
        if !(wh > 0.0 && seconds > 0.0) {
            return None;
        }
        let avg = wh * 3600.0 / seconds;
        let elapsed = (store::now_ms() - token.at) as f64 / 1000.0;
        Some((if elapsed > 0.0 { avg * elapsed / 3600.0 } else { wh }, avg))
    }

    /// nodeWorker's power(): this server's power for a main's "All servers" total. The main
    /// asks about every 30 s: sampling holds 45 s, and the RAPL keep-alive counts it as a page
    /// asking for the stats (statsAskedAt).
    pub fn power_for_main(&self) -> Value {
        *self.stats_asked_at.lock().unwrap() = store::now_ms();
        self.stats.touch(Some(45_000));
        node_power::power_report(&self.stats.snapshot(), store::now_ms())
    }

    /// GET /api/stats (index.js): the snapshot, every node's power with this
    /// server's ("All servers"), the price now and the encoder block (an error when the
    /// price could not be read).
    pub fn stats_answer(&self) -> store::DbResult<Value> {
        *self.stats_asked_at.lock().unwrap() = store::now_ms();
        let ctx = &*self.ctx;
        // (read before the engine is held, so a sample never waits on manager.db or the nodes;
        // a price that cannot be read still counts as a page watching)
        let pw = store::get(&ctx.read_db(), "power");
        let pw = match pw {
            Ok(pw) => pw.unwrap_or(Value::Null),
            Err(e) => {
                self.stats.touch(None);
                return Err(e);
            }
        };
        let nodes = ctx.node_powers();
        let (mut snap, (t, price_now), energy) = self.stats.watched(|snap, peak| {
            let t = store::now_ms();
            let price_now = power::price_at(&pw, t);
            let (rows, combined) = node_power::combine(&snap["power"], &nodes, price_now);
            if combined.is_object() {
                let mut combined = combined;
                combined["peakW"] = peak("all", combined["totalW"].as_f64()).map_or(Value::Null, js::num);
                let rows: Vec<Value> = rows
                    .into_iter()
                    .map(|mut r| {
                        let id = js::to_string(&r["id"]);
                        r["peakW"] = peak(&format!("node:{id}"), r["totalW"].as_f64()).map_or(Value::Null, js::num);
                        r
                    })
                    .collect();
                snap["power"]["nodes"] = json!(rows);
                snap["power"]["combined"] = combined;
            }
            (t, price_now)
        });
        snap["price"] = match price_now {
            None => Value::Null,
            Some(now) => json!({ "currency": pw["currency"], "mode": pw["mode"], "now": js::num(now), "rate": power::rate_name_at(&pw, t) }),
        };
        snap["encoder"] = ctx.encoder_block(&snap, &energy);
        Ok(snap)
    }
}

/// When a converter job's history row was cleared; None: it was not.
fn job_cleared_at(db: &rusqlite::Connection, job: &str) -> store::DbResult<Option<i64>> {
    Ok(crate::core::db::one(db.query_row("SELECT cleared_at FROM jobs_cleared WHERE external_id = ?", [format!("converter:{job}")], |r| r.get(0)))?)
}

/// The month ('YYYY-MM', local time) a converter job finished in, from the
/// job history (db.jobByExternal(`converter:<id>`)); None without one.
pub fn month_of_job(db: &rusqlite::Connection, job: &str) -> store::DbResult<Option<String>> {
    let row: Option<(Option<i64>, Option<i64>)> =
        crate::core::db::one(db.query_row("SELECT finished_at, started_at FROM jobs WHERE external_id = ?", [format!("converter:{job}")], |r| Ok((r.get(0)?, r.get(1)?))))?;
    let Some((f, s)) = row else { return Ok(None) };
    let Some(t) = f.filter(|x| *x != 0).or(s.filter(|x| *x != 0)) else { return Ok(None) };
    use chrono::Datelike;
    let d = stats::energy::local_date(t);
    Ok(Some(format!("{:04}-{:02}", d.year(), d.month())))
}
