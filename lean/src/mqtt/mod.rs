//! Home Assistant through MQTT: Settings → Home Assistant connects to the owner's broker and
//! publishes the server and each vehicle as devices (MQTT discovery), their state every 30 s and
//! at once when something changes, each new alert as an event, and takes the commands of the
//! controls the owner allowed. Off until it is set up; nothing that deletes footage is a control.
//!
//! proto.rs is the protocol, ha.rs the devices and their topics; what is shown and what a
//! command does are the server's (wire/mqtt.rs, a `Source`).

pub mod ha;
pub mod proto;

use ha::{Control, Snapshot, Topics};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;

/// How often the state is read again when nothing announced a change.
pub const REFRESH: Duration = Duration::from_secs(30);
const KEEP_ALIVE_S: u16 = 60;
const PING_EVERY: Duration = Duration::from_secs(30);
/// A broker silent this long (no answer to two pings) is taken as gone.
const SILENT_MAX: Duration = Duration::from_secs(95);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Changes announced close together are read once.
const SETTLE: Duration = Duration::from_millis(1500);
/// Announced changes are read at most this often (CAN uploads and scans announce many).
const MIN_GAP: Duration = Duration::from_secs(5);
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(120);
/// How long the broker is asked for car values an earlier build left there (once per broker).
const LOOK: Duration = Duration::from_secs(5);
/// How many connections of one run may ask (a broker that closes on the question is not asked for ever).
const LOOKS: u8 = 3;
/// The tries to empty what a broker that is no longer used keeps of the cars, and the most one takes.
static CLEAR_WAITS: [Duration; 3] = [Duration::ZERO, Duration::from_secs(10), Duration::from_secs(60)];
const CLEAR_MAX: Duration = Duration::from_secs(30);

// ---- settings

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: String,
    pub password: String,
    /// Home Assistant's discovery prefix
    pub prefix: String,
    /// this server's topics
    pub base: String,
    /// a random id made once, so two servers on one broker never mix
    pub instance: String,
    pub conversions: bool,
    pub vehicles: bool,
    pub maintenance: bool,
    pub car_data: bool,
    /// Identifies a switch-off still to finish. Kept with the settings, never sent to the page.
    cleanup_pending: Option<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            enabled: false,
            host: String::new(),
            port: 1883,
            tls: false,
            username: String::new(),
            password: String::new(),
            prefix: "homeassistant".into(),
            base: "sentry-manager".into(),
            instance: String::new(),
            conversions: false,
            vehicles: false,
            maintenance: false,
            car_data: true,
            cleanup_pending: None,
        }
    }
}

/// A topic part the owner types: letters, digits, - _ and inner /, no wildcards.
fn topic_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && !s.starts_with('/') && !s.ends_with('/') && !s.contains("//") && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'/'))
}

fn host_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 253 && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b':' | b'[' | b']'))
}

fn new_instance() -> String {
    let mut b = [0u8; 4];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Settings {
    /// As kept in manager.db (key "mqtt"); anything missing or odd is the default.
    pub fn from_stored(v: &Value) -> Settings {
        let d = Settings::default();
        let s = |k: &str, def: &str| v.get(k).and_then(Value::as_str).map(String::from).unwrap_or_else(|| def.to_string());
        let b = |k: &str, def: bool| v.get(k).and_then(Value::as_bool).unwrap_or(def);
        let c = |k: &str| v["controls"].get(k).and_then(Value::as_bool).unwrap_or(false);
        Settings {
            enabled: b("enabled", false),
            host: s("host", ""),
            port: v.get("port").and_then(Value::as_u64).filter(|p| (1..=65535).contains(p)).map_or(d.port, |p| p as u16),
            tls: b("tls", false),
            username: s("username", ""),
            password: s("password", ""),
            prefix: Some(s("prefix", &d.prefix)).filter(|p| topic_ok(p)).unwrap_or(d.prefix),
            base: Some(s("base", &d.base)).filter(|p| topic_ok(p)).unwrap_or(d.base),
            instance: s("instance", ""),
            conversions: c("conversions"),
            vehicles: c("vehicles"),
            maintenance: c("maintenance"),
            car_data: b("carData", true),
            cleanup_pending: v.get("cleanupPending").and_then(Value::as_str).filter(|id| id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())).map(String::from),
        }
    }

    pub fn to_stored(&self) -> Value {
        let mut v = json!({
            "enabled": self.enabled, "host": self.host, "port": self.port, "tls": self.tls,
            "username": self.username, "password": self.password, "prefix": self.prefix, "base": self.base,
            "instance": self.instance,
            "controls": { "conversions": self.conversions, "vehicles": self.vehicles, "maintenance": self.maintenance },
            "carData": self.car_data
        });
        if let Some(id) = &self.cleanup_pending {
            v["cleanupPending"] = json!(id);
        }
        v
    }

    /// For the page: the password only as whether one is set.
    pub fn public(&self) -> Value {
        let mut v = self.to_stored();
        let o = v.as_object_mut().unwrap();
        o.remove("password");
        o.remove("instance");
        o.remove("cleanupPending");
        o.insert("passwordSet".into(), json!(!self.password.is_empty()));
        v
    }

    /// PUT /api/mqtt: the stored settings with the body's changes; a password left out is kept,
    /// "" clears it. An error says what is wrong.
    pub fn changed(&self, body: &Value) -> Result<Settings, String> {
        let o = body.as_object().ok_or("Send the settings as an object.")?;
        let mut n = self.clone();
        let bool_of = |k: &str| -> Result<Option<bool>, String> {
            match o.get(k) {
                None => Ok(None),
                Some(Value::Bool(b)) => Ok(Some(*b)),
                Some(_) => Err(format!("{k} must be true or false.")),
            }
        };
        let str_of = |k: &str, max: usize| -> Result<Option<String>, String> {
            match o.get(k) {
                None => Ok(None),
                Some(Value::String(s)) if s.chars().count() <= max => Ok(Some(s.trim().to_string())),
                Some(_) => Err(format!("{k} must be text of at most {max} characters.")),
            }
        };
        if let Some(b) = bool_of("enabled")? {
            n.enabled = b;
        }
        if let Some(b) = bool_of("tls")? {
            n.tls = b;
        }
        if let Some(b) = bool_of("carData")? {
            n.car_data = b;
        }
        if let Some(h) = str_of("host", 253)? {
            n.host = h;
        }
        if let Some(p) = o.get("port") {
            n.port = p.as_u64().filter(|p| (1..=65535).contains(p)).ok_or("The port must be a number from 1 to 65535.")? as u16;
        }
        if let Some(u) = str_of("username", 200)? {
            n.username = u;
        }
        if let Some(p) = o.get("password") {
            n.password = p.as_str().filter(|p| p.len() <= 500).ok_or("The password must be text of at most 500 characters.")?.to_string();
        }
        if let Some(p) = str_of("prefix", 100)? {
            n.prefix = p;
        }
        if let Some(p) = str_of("base", 100)? {
            n.base = p;
        }
        if let Some(c) = o.get("controls") {
            let c = c.as_object().ok_or("controls must be an object.")?;
            for (k, v) in c {
                let b = v.as_bool().ok_or_else(|| format!("controls.{k} must be true or false."))?;
                match k.as_str() {
                    "conversions" => n.conversions = b,
                    "vehicles" => n.vehicles = b,
                    "maintenance" => n.maintenance = b,
                    _ => return Err(format!("There is no control group \"{k}\".")),
                }
            }
        }
        if let Some(k) = o.keys().find(|k| !["enabled", "tls", "carData", "host", "port", "username", "password", "prefix", "base", "controls"].contains(&k.as_str())) {
            return Err(format!("There is no setting \"{k}\"."));
        }
        if !topic_ok(&n.prefix) || !topic_ok(&n.base) {
            return Err("Topics may use letters, digits, - and _, with / between parts.".into());
        }
        if n.prefix == n.base {
            return Err("The discovery prefix and this server's topic must differ.".into());
        }
        if n.enabled && !host_ok(&n.host) {
            return Err("Say which broker to connect to (its name or address).".into());
        }
        if !n.host.is_empty() && !host_ok(&n.host) {
            return Err("The broker's name or address has characters it cannot have.".into());
        }
        // (the saved password goes only to the broker it was typed for, also while it is off)
        if !self.password.is_empty() && !o.contains_key("password") && (n.host != self.host || n.port != self.port || (self.tls && !n.tls)) {
            return Err("The broker's address or its TLS changed: type its password again.".into());
        }
        if n.instance.is_empty() {
            n.instance = new_instance();
        }
        // Resume only at the same broker, with the same credentials and topic. A switch
        // that also edits these still gets its live cleanup using the previous settings.
        if n.enabled || n.host.is_empty() || n.host != self.host || n.port != self.port || n.tls != self.tls || n.username != self.username || n.password != self.password || n.base != self.base {
            n.cleanup_pending = None;
        } else if self.enabled {
            n.cleanup_pending = Some(new_instance());
        }
        Ok(n)
    }

    /// The broker, as its kept topics are listed under.
    fn broker(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    pub fn allowed(&self, c: Control) -> bool {
        match c {
            Control::Conversions => self.conversions,
            Control::Vehicles => self.vehicles,
            Control::Maintenance => self.maintenance,
        }
    }

    fn topics(&self) -> Topics<'_> {
        Topics { prefix: &self.prefix, base: &self.base, instance: &self.instance }
    }
}

// ---- what the server gives

/// The server's side (wire/mqtt.rs). Every call may block: it is called off the async threads.
pub trait Source: Send + Sync + 'static {
    /// what Home Assistant is shown now
    fn snapshot(&self, s: &Settings) -> Snapshot;
    /// the newest open alert's id (0: none), None when they cannot be read
    fn newest_alert(&self) -> Option<i64>;
    /// run a command; Ok says what was done (logged)
    fn command(&self, device: &str, entity: &str, payload: &str) -> Result<String, String>;
    fn log(&self, level: &str, message: &str);
    /// the discovery topics published before (to clear the ones no longer shown after a restart)
    fn published(&self) -> Vec<String>;
    fn set_published(&self, topics: &[String]);
    /// the state and attributes topics this `broker` was given to keep (to empty those no longer
    /// sent); None: not known, as before the first list of it
    fn retained(&self, broker: &str) -> Option<Vec<String>>;
    fn set_retained(&self, broker: &str, topics: &[String]);
    fn cleanup_done(&self, id: &str);
}

// ---- the service

pub struct Mqtt {
    source: Arc<dyn Source>,
    rt: tokio::runtime::Handle,
    poke: Arc<Notify>,
    run: Mutex<Option<Run>>,
    /// the current run's state (each run writes only its own: one that is ending never says
    /// "off" over the one that replaced it)
    status: Mutex<Arc<Mutex<Value>>>,
    /// the settings applied last
    last: Mutex<Option<Settings>>,
}

struct Run {
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

fn status_of(state: &str, error: Option<&str>) -> Value {
    json!({ "state": state, "error": error, "since": crate::core::db::now_ms() })
}

impl Mqtt {
    pub fn new(source: Arc<dyn Source>, rt: tokio::runtime::Handle) -> Arc<Mqtt> {
        Arc::new(Mqtt { source, rt, poke: Arc::new(Notify::new()), run: Mutex::new(None), status: Mutex::new(Arc::new(Mutex::new(status_of("off", None)))), last: Mutex::new(None) })
    }

    /// { state: off | connecting | connected | error, error, since, entities }
    pub fn status(&self) -> Value {
        let cur = self.status.lock().unwrap().clone();
        let v = cur.lock().unwrap().clone();
        v
    }

    /// Something changed: the state is read again soon.
    pub fn poke(&self) {
        self.poke.notify_one();
    }

    /// Start (again) with these settings, or stop when they are off. A broker that is no longer
    /// used does not keep the cars' last values.
    pub fn apply(&self, s: Settings) {
        let before = self.last.lock().unwrap().replace(s.clone()).filter(|b| b.enabled && !b.host.is_empty());
        let old = self.halt();
        let stop = Arc::new(Notify::new());
        if !s.enabled || s.host.is_empty() {
            // Discovery and retained topics are history, not permission to connect at startup.
            let pending = s.cleanup_pending.clone();
            let Some(left) = before.or_else(|| (pending.is_some() && !s.host.is_empty()).then_some(s)) else { return };
            let (src, st) = (self.source.clone(), stop.clone());
            let task = self.rt.spawn(async move {
                if let Some(old) = old {
                    let _ = old.await;
                }
                tokio::select! {
                    _ = st.notified() => {}
                    done = clear_left(&left, &src, &CLEAR_WAITS) => {
                        if let Some(id) = pending.filter(|_| done) {
                            let _ = tokio::task::spawn_blocking(move || src.cleanup_done(&id)).await;
                        }
                    }
                }
            });
            *self.run.lock().unwrap() = Some(Run { stop, task });
            return;
        }
        let left = before.filter(|b| b.broker() != s.broker());
        let status = Arc::new(Mutex::new(status_of("connecting", None)));
        *self.status.lock().unwrap() = status.clone();
        let (src, poke, st) = (self.source.clone(), self.poke.clone(), stop.clone());
        let task = self.rt.spawn(async move {
            // the run before says goodbye first: its "offline" never lands after this one's "online"
            if let Some(old) = old {
                let _ = old.await;
            }
            // (before the new connection: it may be the same broker under another name)
            if let Some(left) = left {
                tokio::select! {
                    _ = st.notified() => return,
                    _ = clear_left(&left, &src, &CLEAR_WAITS[..1]) => {}
                }
            }
            keep_connected(s, src, poke, status, st).await
        });
        *self.run.lock().unwrap() = Some(Run { stop, task });
    }

    /// Stop: Home Assistant is told this server went offline, then the connection closes (at
    /// most a few seconds; the returned task ends when it has).
    pub fn halt(&self) -> Option<tokio::task::JoinHandle<()>> {
        *self.status.lock().unwrap() = Arc::new(Mutex::new(status_of("off", None)));
        let r = self.run.lock().unwrap().take()?;
        r.stop.notify_one();
        let task = r.task;
        Some(self.rt.spawn(async move {
            let abort = task.abort_handle();
            if tokio::time::timeout(Duration::from_secs(3), task).await.is_err() {
                abort.abort();
            }
        }))
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

async fn open(s: &Settings) -> Result<Box<dyn Io>, String> {
    let host = s.host.trim_start_matches('[').trim_end_matches(']').to_string();
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect((host.as_str(), s.port)))
        .await
        .map_err(|_| format!("{}:{} did not answer", s.host, s.port))?
        .map_err(|e| format!("cannot reach {}:{}: {e}", s.host, s.port))?;
    let _ = tcp.set_nodelay(true);
    if !s.tls {
        return Ok(Box::new(tcp));
    }
    let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| format!("{host} is not a name a certificate can be checked for"))?;
    let tls = tokio_rustls::TlsConnector::from(crate::ops::net::client_tls());
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, tls.connect(name, tcp)).await.map_err(|_| "the broker's TLS did not answer".to_string())?.map_err(|e| format!("TLS: {e}"))?;
    Ok(Box::new(stream))
}

type Halves = (tokio::io::ReadHalf<Box<dyn Io>>, tokio::io::WriteHalf<Box<dyn Io>>, Vec<u8>);

/// Signs in to the broker: the two directions and what was read past its answer.
async fn hello(io: Box<dyn Io>, s: &Settings, will: Option<&proto::Will<'_>>) -> Result<Halves, String> {
    let (mut rd, mut wr) = tokio::io::split(io);
    let user = (!s.username.is_empty()).then_some(s.username.as_str());
    let pass = user.and((!s.password.is_empty()).then_some(s.password.as_str()));
    let client_id = format!("sentry-manager-{}", s.instance);
    wr.write_all(&proto::connect(&client_id, user, pass, KEEP_ALIVE_S, will)).await.map_err(|e| format!("the broker closed the connection: {e}"))?;
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = vec![0u8; 4096];
    // CONNACK first
    let code = tokio::time::timeout(CONNECT_TIMEOUT, async {
        loop {
            if let Some((p, used)) = proto::read(&buf)? {
                buf.drain(..used);
                return match p {
                    proto::Packet::ConnAck { code } => Ok(code),
                    _ => Err("the broker answered without accepting the connection".to_string()),
                };
            }
            let n = rd.read(&mut chunk).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("the broker closed the connection".into());
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .map_err(|_| "the broker did not accept the connection in time".to_string())??;
    if code != 0 {
        return Err(proto::refusal(code).to_string());
    }
    Ok((rd, wr, buf))
}

/// Empties what a broker that is no longer used (turned off, or another one chosen) keeps of the
/// cars, when it may keep something; one try after each of `waits`.
async fn clear_left(s: &Settings, src: &Arc<dyn Source>, waits: &[Duration]) -> bool {
    let broker = s.broker();
    let (s2, b2) = (src.clone(), broker.clone());
    // (no list: it may have been connected by a build that kept none)
    let needed = tokio::task::spawn_blocking(move || match s2.retained(&b2) {
        Some(list) => list.iter().any(|t| ha::car_topic(t)),
        None => !s2.published().is_empty(),
    });
    match needed.await {
        Ok(true) => {}
        Ok(false) => return true,
        Err(_) => return false,
    }
    let mut why = String::new();
    for wait in waits {
        tokio::time::sleep(*wait).await;
        match tokio::time::timeout(CLEAR_MAX, clear_cars(s, src)).await {
            Ok(Ok(0)) => return true,
            Ok(Ok(_)) => {
                let s2 = src.clone();
                let msg = format!("Home Assistant (MQTT): the cars' last values were removed from the broker {broker}");
                let _ = tokio::task::spawn_blocking(move || s2.log("info", &msg)).await;
                return true;
            }
            Ok(Err(e)) => why = e,
            Err(_) => why = "it did not answer in time".into(),
        }
    }
    let s2 = src.clone();
    let msg = format!("Home Assistant (MQTT): the broker {broker} may still keep the cars' last values, as they could not be removed: {why}");
    let _ = tokio::task::spawn_blocking(move || s2.log("warn", &msg)).await;
    false
}

/// One short connection that empties the cars' topics on the broker; how many there were.
async fn clear_cars(s: &Settings, src: &Arc<dyn Source>) -> Result<usize, String> {
    let broker = s.broker();
    let (s2, b2) = (src.clone(), broker.clone());
    let saved = tokio::task::spawn_blocking(move || s2.retained(&b2)).await.map_err(|e| e.to_string())?;
    let (mut rd, mut wr, mut buf) = hello(open(s).await?, s, None).await?;
    let mut chunk = vec![0u8; 16 * 1024];
    let closed = || "the broker closed the connection".to_string();
    let look = saved.is_none();
    let mut kept: HashSet<String> = saved.unwrap_or_default().into_iter().collect();
    if look {
        let f = s.topics().car_filters();
        wr.write_all(&proto::subscribe(1, &[&f[0], &f[1]])).await.map_err(|e| e.to_string())?;
        let until = tokio::time::Instant::now() + LOOK;
        loop {
            while let Some((p, used)) = proto::read(&buf)? {
                buf.drain(..used);
                if let proto::Packet::Publish { topic, payload, retain: true, .. } = p {
                    if !payload.is_empty() && ha::car_topic(&topic) {
                        kept.insert(topic);
                    }
                }
            }
            let Ok(n) = tokio::time::timeout_at(until, rd.read(&mut chunk)).await else { break };
            let n = n.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err(closed());
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    }
    let (cars, rest): (Vec<String>, Vec<String>) = kept.into_iter().partition(|t| ha::car_topic(t));
    for t in &cars {
        wr.write_all(&proto::publish(t, b"", true)).await.map_err(|e| e.to_string())?;
    }
    // (its answer to a ping says that it has read them)
    wr.write_all(&proto::pingreq()).await.map_err(|e| e.to_string())?;
    wr.flush().await.map_err(|e| e.to_string())?;
    'answer: loop {
        while let Some((p, used)) = proto::read(&buf)? {
            buf.drain(..used);
            if p == proto::Packet::PingResp {
                break 'answer;
            }
        }
        let n = rd.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err(closed());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let _ = wr.write_all(&proto::disconnect()).await;
    let _ = wr.flush().await;
    let s2 = src.clone();
    let _ = tokio::task::spawn_blocking(move || s2.set_retained(&broker, &rest)).await;
    Ok(cars.len())
}

async fn keep_connected(s: Settings, src: Arc<dyn Source>, poke: Arc<Notify>, status: Arc<Mutex<Value>>, stop: Arc<Notify>) {
    let mut wait = RETRY_FIRST;
    let mut said: Option<String> = None;
    // the newest alert Home Assistant was told of, at first the newest open now (kept until it is
    // connected and over a lost connection, so those raised meanwhile are sent once it is there)
    let s2 = src.clone();
    let mut alerts_seen: Option<i64> = tokio::task::spawn_blocking(move || s2.newest_alert()).await.ok().flatten();
    let mut looks = LOOKS;
    loop {
        *status.lock().unwrap() = status_of("connecting", None);
        let ran = session(&s, &src, &poke, &status, &stop, &mut alerts_seen, &mut looks).await;
        match ran {
            Ok(()) => {
                *status.lock().unwrap() = status_of("off", None);
                return;
            }
            Err((e, was_up)) => {
                if was_up {
                    wait = RETRY_FIRST;
                }
                if said.as_deref() != Some(e.as_str()) {
                    let s2 = src.clone();
                    let msg = format!("Home Assistant (MQTT): {e}; trying again");
                    let _ = tokio::task::spawn_blocking(move || s2.log("warn", &msg)).await;
                    said = Some(e.clone());
                }
                *status.lock().unwrap() = status_of("error", Some(&e));
            }
        }
        tokio::select! {
            _ = stop.notified() => {
                *status.lock().unwrap() = status_of("off", None);
                return;
            }
            _ = tokio::time::sleep(wait) => {}
        }
        wait = (wait * 2).min(RETRY_MAX);
    }
}

/// One connection, until it fails (Err with whether it was ever up) or is stopped (Ok).
async fn session(s: &Settings, src: &Arc<dyn Source>, poke: &Notify, status: &Mutex<Value>, stop: &Notify, alerts_seen: &mut Option<i64>, looks: &mut u8) -> Result<(), (String, bool)> {
    let t = s.topics();
    let down = |e: String| (e, false);
    let io = tokio::select! {
        r = open(s) => r.map_err(down)?,
        _ = stop.notified() => return Ok(()),
    };
    let avail = t.availability();
    let will = proto::Will { topic: &avail, payload: b"offline", retain: true };
    let (mut rd, mut wr, mut buf) = hello(io, s, Some(&will)).await.map_err(down)?;
    let mut chunk = vec![0u8; 16 * 1024];
    let up = |e: String| (e, true);
    let commands = t.commands();
    let birth = t.birth();
    wr.write_all(&proto::subscribe(1, &[&commands, &birth])).await.map_err(|e| up(e.to_string()))?;
    wr.write_all(&proto::publish(&avail, b"online", true)).await.map_err(|e| up(e.to_string()))?;
    // what this broker was given to keep; without a list of it (an earlier build kept none) it is
    // asked for car values that are no longer sent, and the list is saved once that is over
    let host = s.broker();
    let (s2, b2) = (src.clone(), host.clone());
    let saved = tokio::task::spawn_blocking(move || s2.retained(&b2)).await.unwrap_or_default();
    let mut listed = saved.is_some();
    let mut kept: HashSet<String> = saved.unwrap_or_default().into_iter().collect();
    let filters = t.car_filters();
    let mut look = !listed && *looks > 0;
    if look {
        *looks -= 1;
        wr.write_all(&proto::subscribe(2, &[&filters[0], &filters[1]])).await.map_err(|e| up(e.to_string()))?;
    }
    let look_until = tokio::time::Instant::now() + LOOK;
    let list_kept = |topics: Vec<String>| {
        let (s2, b2) = (src.clone(), s.broker());
        tokio::task::spawn_blocking(move || s2.set_retained(&b2, &topics))
    };
    let s2 = src.clone();
    let _ = tokio::task::spawn_blocking(move || s2.log("info", &format!("Home Assistant (MQTT): connected to {host}"))).await;

    let connected_at = crate::core::db::now_ms();
    *status.lock().unwrap() = json!({ "state": "connected", "error": null, "since": connected_at });
    let allowed = |c: Control| s.allowed(c);
    let mut sent: BTreeMap<String, String> = BTreeMap::new();
    let mut configs: HashSet<String> = HashSet::new();
    let mut snap = Snapshot::default();
    let mut first = true;
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut last_heard = tokio::time::Instant::now();
    let mut next_read = tokio::time::Instant::now();
    let mut last_read = tokio::time::Instant::now() - MIN_GAP;
    loop {
        tokio::select! {
            _ = stop.notified() => {
                let _ = wr.write_all(&proto::publish(&avail, b"offline", true)).await;
                let _ = wr.write_all(&proto::disconnect()).await;
                let _ = wr.flush().await;
                return Ok(());
            }
            n = rd.read(&mut chunk) => {
                let n = n.map_err(|e| up(format!("the connection to the broker broke: {e}")))?;
                if n == 0 {
                    return Err(up("the broker closed the connection".into()));
                }
                last_heard = tokio::time::Instant::now();
                buf.extend_from_slice(&chunk[..n]);
                while let Some((p, used)) = proto::read(&buf).map_err(up)? {
                    buf.drain(..used);
                    let proto::Packet::Publish { topic, payload, qos, id, retain } = p else { continue };
                    if qos > 0 {
                        if let Some(id) = id {
                            wr.write_all(&proto::puback(id)).await.map_err(|e| up(e.to_string()))?;
                        }
                    }
                    if topic == birth {
                        // Home Assistant restarted: everything again
                        if payload == b"online" {
                            sent.clear();
                            next_read = tokio::time::Instant::now();
                        }
                        continue;
                    }
                    if look && retain && !payload.is_empty() && ha::car_topic(&topic) {
                        // (emptied at the next read unless it is still sent)
                        kept.insert(topic);
                        next_read = next_read.min(tokio::time::Instant::now() + SETTLE);
                        continue;
                    }
                    let Some((device, entity)) = t.command_of(&topic) else { continue };
                    let text = String::from_utf8_lossy(&payload).chars().take(200).collect::<String>();
                    let src2 = src.clone();
                    let known = ha::commandable(&snap, &device, &entity, &allowed).is_some();
                    let _ = tokio::task::spawn_blocking(move || {
                        if !known {
                            src2.log("warn", &format!("Home Assistant (MQTT): a command for {device}/{entity} was refused: it is not a control that is turned on"));
                            return;
                        }
                        match src2.command(&device, &entity, &text) {
                            Ok(done) => src2.log("info", &format!("Home Assistant (MQTT): {done}")),
                            Err(e) => src2.log("warn", &format!("Home Assistant (MQTT): {device}/{entity} {text}: {e}")),
                        }
                    }).await;
                    next_read = tokio::time::Instant::now() + Duration::from_millis(300);
                }
            }
            _ = ping.tick() => {
                if last_heard.elapsed() > SILENT_MAX {
                    return Err(up("the broker stopped answering".into()));
                }
                wr.write_all(&proto::pingreq()).await.map_err(|e| up(e.to_string()))?;
            }
            _ = poke.notified() => {
                next_read = next_read.min((tokio::time::Instant::now() + SETTLE).max(last_read + MIN_GAP));
            }
            _ = tokio::time::sleep_until(next_read) => {
                last_read = tokio::time::Instant::now();
                next_read = last_read + REFRESH;
                if look && last_read < look_until {
                    next_read = look_until;
                }
                let (s2, src2) = (s.clone(), src.clone());
                snap = tokio::task::spawn_blocking(move || src2.snapshot(&s2)).await.map_err(|e| up(e.to_string()))?;
                let want = ha::messages(&snap, &t, &allowed);
                if first {
                    // topics from before a restart that are no longer shown
                    let src2 = src.clone();
                    let old = tokio::task::spawn_blocking(move || src2.published()).await.unwrap_or_default();
                    configs.extend(old.into_iter().filter(|c| c.starts_with(&format!("{}/", s.prefix)) && c.ends_with("/config")));
                }
                let now: HashSet<String> = want.keys().filter(|k| k.ends_with("/config") && k.starts_with(&format!("{}/", s.prefix))).cloned().collect();
                for gone in configs.difference(&now) {
                    wr.write_all(&proto::publish(gone, b"", true)).await.map_err(|e| up(e.to_string()))?;
                    sent.remove(gone);
                }
                // (listed before they are sent: one cut off in between is still emptied later)
                let held: HashSet<String> = want.keys().filter(|k| !now.contains(*k)).cloned().collect();
                if listed && !held.is_subset(&kept) {
                    let _ = list_kept(kept.union(&held).cloned().collect()).await;
                }
                // configs before states, so Home Assistant knows an entity before its value
                let (cfg, rest): (Vec<_>, Vec<_>) = want.iter().partition(|(k, _)| now.contains(*k));
                for (k, v) in cfg.into_iter().chain(rest) {
                    if sent.get(k) != Some(v) {
                        wr.write_all(&proto::publish(k, v.as_bytes(), true)).await.map_err(|e| up(e.to_string()))?;
                        sent.insert(k.clone(), v.clone());
                    }
                }
                // values no longer sent do not stay on the broker (after the configs: Home
                // Assistant has let go of their entities by then)
                let gone: Vec<String> = kept.difference(&held).cloned().collect();
                for k in &gone {
                    wr.write_all(&proto::publish(k, b"", true)).await.map_err(|e| up(e.to_string()))?;
                    sent.remove(k);
                }
                let looked = look && last_read >= look_until;
                if looked {
                    look = false;
                    listed = true;
                    wr.write_all(&proto::unsubscribe(3, &[&filters[0], &filters[1]])).await.map_err(|e| up(e.to_string()))?;
                }
                if looked || (listed && !gone.is_empty()) {
                    let _ = list_kept(held.iter().cloned().collect()).await;
                }
                kept = held;
                if first || now != configs {
                    let list: Vec<String> = now.iter().cloned().collect();
                    let src2 = src.clone();
                    let _ = tokio::task::spawn_blocking(move || src2.set_published(&list)).await;
                }
                configs = now;
                // new alerts as events (those open at the start are not news)
                let newest = snap.alerts.iter().map(|a| a.id).max();
                if let Some(seen) = *alerts_seen {
                    let mut fresh: Vec<_> = snap.alerts.iter().filter(|a| a.id > seen).collect();
                    fresh.sort_by_key(|a| a.id);
                    for a in fresh {
                        let ev = json!({ "event_type": a.level, "kind": a.kind, "title": a.title, "message": a.message, "vehicle": a.vehicle });
                        wr.write_all(&proto::publish(&t.alert_topic(), ev.to_string().as_bytes(), false)).await.map_err(|e| up(e.to_string()))?;
                        *alerts_seen = Some(a.id);
                    }
                }
                *alerts_seen = (*alerts_seen).max(newest).or(Some(0));
                wr.flush().await.map_err(|e| up(e.to_string()))?;
                if first {
                    first = false;
                }
                let count = snap.devices.iter().flat_map(|d| &d.entities).filter(|e| e.control.is_none_or(|c| s.allowed(c))).count();
                *status.lock().unwrap() = json!({ "state": "connected", "error": null, "since": connected_at, "entities": count, "devices": snap.devices.len() });
            }
        }
    }
}

#[cfg(test)]
mod tests;
