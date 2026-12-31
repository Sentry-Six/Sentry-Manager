use super::ha::{Alert, Device, Entity};
use super::proto::{self, Packet};
use super::*;
use tokio::net::TcpListener;

struct Fake {
    alerts: Mutex<Vec<Alert>>,
    commands: Mutex<Vec<(String, String, String)>>,
    logs: Mutex<Vec<String>>,
    published: Mutex<Vec<String>>,
    /// what each broker was given to keep; `unlisted`: a broker without a list is not known
    retained: Mutex<BTreeMap<String, Vec<String>>>,
    cleaned: Mutex<Option<String>>,
    unlisted: Mutex<bool>,
    /// a car with a value and a place, shown while the car's data is sent
    car: Mutex<bool>,
    /// how often the newest alert was asked for (once as each run starts)
    starts: Mutex<usize>,
}

impl Fake {
    fn new() -> Arc<Fake> {
        Arc::new(Fake {
            alerts: Mutex::new(vec![Alert { id: 3, level: "warning".into(), kind: "share".into(), title: "Old".into(), message: "".into(), vehicle: None }]),
            commands: Mutex::new(vec![]),
            logs: Mutex::new(vec![]),
            published: Mutex::new(vec!["homeassistant/sensor/sm_t1/server_old/config".into(), "elsewhere/sensor/x/config".into()]),
            retained: Mutex::new(BTreeMap::new()),
            cleaned: Mutex::default(),
            unlisted: Mutex::new(false),
            car: Mutex::new(false),
            starts: Mutex::new(0),
        })
    }
}

impl Source for Fake {
    fn snapshot(&self, s: &Settings) -> Snapshot {
        let mut snap = Snapshot {
            version: "Build 1".into(),
            devices: vec![Device {
                id: "server".into(),
                name: "Sentry Manager".into(),
                model: "Server",
                entities: vec![
                    Entity::new("free", "sensor", "Free space").number(Some(42.0)),
                    Entity::new("paused", "switch", "Paused").on(false).control(Control::Conversions),
                    Entity::new("health_run", "button", "Run health check").control(Control::Maintenance),
                    Entity::new("alert", "event", "Alert").with("event_types", json!(["warning", "critical"])),
                ],
            }],
            alerts: self.alerts.lock().unwrap().clone(),
        };
        if *self.car.lock().unwrap() {
            let mut entities = vec![Entity::new("recordings", "sensor", "Recordings").number(Some(7.0))];
            if s.car_data {
                entities.push(Entity::new("car_battery", "sensor", "Battery").number(Some(80.0)));
                entities.push(Entity::new("location", "device_tracker", "Location").attrs(json!({ "latitude": 1.5, "longitude": 2.5 })));
            }
            snap.devices.push(Device { id: "vehicle_car1".into(), name: "Car".into(), model: "Vehicle", entities });
        }
        snap
    }
    fn newest_alert(&self) -> Option<i64> {
        let newest = self.alerts.lock().unwrap().iter().map(|a| a.id).max().or(Some(0));
        *self.starts.lock().unwrap() += 1;
        newest
    }
    fn command(&self, d: &str, e: &str, p: &str) -> Result<String, String> {
        self.commands.lock().unwrap().push((d.into(), e.into(), p.into()));
        Ok(format!("{d}/{e} {p}"))
    }
    fn log(&self, _level: &str, m: &str) {
        self.logs.lock().unwrap().push(m.into());
    }
    fn published(&self) -> Vec<String> {
        self.published.lock().unwrap().clone()
    }
    fn set_published(&self, t: &[String]) {
        *self.published.lock().unwrap() = t.to_vec();
    }
    fn retained(&self, broker: &str) -> Option<Vec<String>> {
        let list = self.retained.lock().unwrap().get(broker).cloned();
        list.or_else(|| (!*self.unlisted.lock().unwrap()).then(Vec::new))
    }
    fn set_retained(&self, broker: &str, t: &[String]) {
        self.retained.lock().unwrap().insert(broker.into(), t.to_vec());
    }
    fn cleanup_done(&self, id: &str) {
        *self.cleaned.lock().unwrap() = Some(id.into());
    }
}

/// What the fake broker has been sent: (packet type, topic, payload, retain).
type Got = Arc<Mutex<Vec<(u8, String, Vec<u8>, bool)>>>;

/// A broker for one client: answers CONNACK with `code`, keeps what it is sent, and publishes
/// what the test hands it.
async fn broker(code: u8) -> (u16, Got, tokio::sync::mpsc::UnboundedSender<Vec<u8>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let got: Got = Arc::new(Mutex::new(vec![]));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let g = got.clone();
    tokio::spawn(async move {
        let (mut sock, _) = l.accept().await.unwrap();
        let mut buf = vec![];
        let mut chunk = vec![0u8; 65536];
        loop {
            tokio::select! {
                n = sock.read(&mut chunk) => {
                    let n = n.unwrap_or(0);
                    if n == 0 { return; }
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some((p, used)) = proto::read(&buf).unwrap() {
                        let raw = buf[..used].to_vec();
                        buf.drain(..used);
                        match p {
                            Packet::Other(1) => {
                                g.lock().unwrap().push((1, String::new(), raw, false));
                                sock.write_all(&[0x20, 2, 0, code]).await.unwrap();
                            }
                            Packet::Publish { topic, payload, retain, .. } => g.lock().unwrap().push((3, topic, payload, retain)),
                            Packet::Other(t) => g.lock().unwrap().push((t, String::new(), raw, false)),
                            _ => {}
                        }
                    }
                }
                Some(out) = rx.recv() => { sock.write_all(&out).await.unwrap(); }
            }
        }
    });
    (port, got, tx)
}

fn settings(port: u16) -> Settings {
    Settings { enabled: true, host: "127.0.0.1".into(), port, instance: "t1".into(), conversions: true, ..Settings::default() }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..1000 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

fn sent(got: &Got, topic: &str) -> Vec<(Vec<u8>, bool)> {
    got.lock().unwrap().iter().filter(|g| g.0 == 3 && g.1 == topic).map(|g| (g.2.clone(), g.3)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_assistant_sees_the_server_and_its_commands_reach_it() {
    let (port, got, tx) = broker(0).await;
    let src = Fake::new();
    let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
    m.apply(settings(port));
    until("the state", || !sent(&got, "sentry-manager/server/free/state").is_empty()).await;
    {
        let g = got.lock().unwrap();
        let connect = &g.iter().find(|x| x.0 == 1).unwrap().2;
        assert!(connect.windows(14).any(|w| w == b"sentry-manager"), "the will names the availability topic");
        assert!(connect.windows(7).any(|w| w == b"offline"));
        assert!(g.iter().any(|x| x.0 == 8), "subscribed");
    }
    assert_eq!(sent(&got, "sentry-manager/status"), vec![(b"online".to_vec(), true)]);
    assert_eq!(sent(&got, "sentry-manager/server/free/state"), vec![(b"42".to_vec(), true)]);
    assert_eq!(sent(&got, "homeassistant/switch/sm_t1/server_paused/config").len(), 1);
    assert!(sent(&got, "homeassistant/button/sm_t1/server_health_run/config").is_empty(), "maintenance is off");
    assert_eq!(sent(&got, "homeassistant/sensor/sm_t1/server_old/config"), vec![(vec![], true)], "a config from before that is gone is emptied");
    assert!(sent(&got, "elsewhere/sensor/x/config").is_empty(), "never another prefix's topic");
    assert!(sent(&got, "sentry-manager/server/alert/state").is_empty(), "alerts open at the start are not news");
    let configs = src.published.lock().unwrap().clone();
    assert!(configs.contains(&"homeassistant/sensor/sm_t1/server_free/config".to_string()) && !configs.iter().any(|c| c.contains("server_old")));
    assert_eq!(m.status()["state"], "connected");

    // a command for an allowed control, then one for a control that is off
    tx.send(proto::publish("sentry-manager/server/paused/set", b"ON", false)).unwrap();
    tx.send(proto::publish("sentry-manager/server/health_run/set", b"PRESS", false)).unwrap();
    until("the command", || src.commands.lock().unwrap().len() == 1).await;
    until("the refusal", || src.logs.lock().unwrap().iter().any(|l| l.contains("server/health_run was refused"))).await;
    assert_eq!(src.commands.lock().unwrap()[0], ("server".into(), "paused".into(), "ON".into()));

    // a new alert is sent once, as an event
    src.alerts.lock().unwrap().push(Alert { id: 4, level: "critical".into(), kind: "share".into(), title: "Share down".into(), message: "gone".into(), vehicle: Some("car1".into()) });
    m.poke();
    until("the alert", || !sent(&got, "sentry-manager/server/alert/state").is_empty()).await;
    let ev: Value = serde_json::from_slice(&sent(&got, "sentry-manager/server/alert/state")[0].0).unwrap();
    assert_eq!((ev["event_type"].as_str(), ev["title"].as_str(), ev["vehicle"].as_str()), (Some("critical"), Some("Share down"), Some("car1")));
    assert!(!sent(&got, "sentry-manager/server/alert/state")[0].1, "not retained");
    let before = got.lock().unwrap().len();
    m.poke();
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(sent(&got, "sentry-manager/server/alert/state").len(), 1, "once");
    assert_eq!(got.lock().unwrap().len(), before, "nothing that did not change is sent again");

    // Home Assistant restarts: everything is sent again
    tx.send(proto::publish("homeassistant/status", b"online", false)).unwrap();
    until("the republish", || sent(&got, "sentry-manager/server/free/state").len() == 2).await;

    let _ = m.halt();
    until("goodbye", || got.lock().unwrap().iter().any(|x| x.0 == 14)).await;
    assert_eq!(sent(&got, "sentry-manager/status").last().unwrap(), &(b"offline".to_vec(), true));
    until("off", || m.status()["state"] == "off").await;
}

/// A broker that takes any number of connections and keeps every PUBLISH, in the order it came.
/// The Notify cuts the connections it has.
async fn broker_many() -> (u16, Got, Arc<Notify>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let (got, cut) = serve_many(l);
    (port, got, cut)
}

fn serve_many(l: TcpListener) -> (Got, Arc<Notify>) {
    let got: Got = Arc::new(Mutex::new(vec![]));
    let cut = Arc::new(Notify::new());
    let (g, c) = (got.clone(), cut.clone());
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = l.accept().await {
            let (g, c) = (g.clone(), c.clone());
            tokio::spawn(async move {
                let (mut buf, mut chunk) = (vec![], vec![0u8; 65536]);
                loop {
                    let n = tokio::select! {
                        n = sock.read(&mut chunk) => n.unwrap_or(0),
                        _ = c.notified() => 0,
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some((p, used)) = proto::read(&buf).unwrap() {
                        buf.drain(..used);
                        match p {
                            Packet::Other(1) => sock.write_all(&[0x20, 2, 0, 0]).await.unwrap(),
                            Packet::Publish { topic, payload, retain, .. } => g.lock().unwrap().push((3, topic, payload, retain)),
                            _ => {}
                        }
                    }
                }
            });
        }
    });
    (got, cut)
}

/// A broker that keeps retained messages, gives them to who subscribes, and answers pings.
type Keeps = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

async fn broker_keeping() -> (u16, Keeps) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let keeps = Keeps::default();
    let k = keeps.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = l.accept().await {
            let k = k.clone();
            tokio::spawn(async move {
                let (mut buf, mut chunk) = (vec![], vec![0u8; 65536]);
                loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some((p, used)) = proto::read(&buf).unwrap() {
                        let raw = buf[..used].to_vec();
                        buf.drain(..used);
                        let mut out = vec![];
                        match p {
                            Packet::Other(1) => out.extend([0x20, 2, 0, 0]),
                            Packet::Other(12) => out.extend([0xD0, 0]),
                            Packet::Other(8) => {
                                // (the filters: short packets, so one length byte and a two-byte id first)
                                let mut at = 4;
                                while at < raw.len() {
                                    let n = u16::from_be_bytes([raw[at], raw[at + 1]]) as usize;
                                    let filter = String::from_utf8(raw[at + 2..at + 2 + n].to_vec()).unwrap();
                                    at += n + 3;
                                    for (topic, payload) in k.lock().unwrap().iter().filter(|(t, _)| proto::matches(&filter, t)) {
                                        out.extend(proto::publish(topic, payload, true));
                                    }
                                }
                            }
                            Packet::Publish { topic, payload, retain: true, .. } => {
                                let mut k = k.lock().unwrap();
                                if payload.is_empty() {
                                    k.remove(&topic);
                                } else {
                                    k.insert(topic, payload);
                                }
                            }
                            _ => {}
                        }
                        if !out.is_empty() && sock.write_all(&out).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    (port, keeps)
}

const PLACE: &str = "sentry-manager/vehicle_car1/location/attributes";
const BATTERY: &str = "sentry-manager/vehicle_car1/car_battery/state";
const RECORDINGS: &str = "sentry-manager/vehicle_car1/recordings/state";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_broker_does_not_keep_the_cars_data_once_it_is_not_sent() {
    let (port, keeps) = broker_keeping().await;
    let has = |t: &str| keeps.lock().unwrap().contains_key(t);
    let src = Fake::new();
    *src.car.lock().unwrap() = true;
    let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
    m.apply(settings(port));
    until("the car's data", || has(PLACE) && has(BATTERY) && has(RECORDINGS)).await;
    // unticked: only the car's own data goes
    m.apply(Settings { car_data: false, ..settings(port) });
    until("the car's data gone", || !has(PLACE) && !has(BATTERY)).await;
    assert!(has(RECORDINGS) && has("sentry-manager/server/free/state"));
    // sent again, then another topic: nothing is left under the old one
    m.apply(settings(port));
    until("the car's data again", || has(PLACE)).await;
    m.apply(Settings { base: "garage/sm".into(), ..settings(port) });
    until("the new topic", || has("garage/sm/vehicle_car1/location/attributes")).await;
    until("the old one gone", || !has(PLACE) && !has(BATTERY) && !has("sentry-manager/server/free/state")).await;
    // a stop alone, as for a restart, leaves the values
    m.halt().unwrap().await.unwrap();
    until("goodbye", || keeps.lock().unwrap().get("garage/sm/status").is_some_and(|v| v == b"offline")).await;
    assert!(has("garage/sm/vehicle_car1/location/attributes"));
    // turned off
    m.apply(Settings { enabled: false, base: "garage/sm".into(), ..settings(port) });
    until("the car's data gone", || !has("garage/sm/vehicle_car1/location/attributes") && !has("garage/sm/vehicle_car1/car_battery/state")).await;
    assert!(has("garage/sm/server/free/state"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broker_that_is_left_does_not_keep_the_cars_data() {
    let ((a, keeps_a), (b, keeps_b)) = (broker_keeping().await, broker_keeping().await);
    let src = Fake::new();
    *src.car.lock().unwrap() = true;
    let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
    m.apply(settings(a));
    until("the car's data", || keeps_a.lock().unwrap().contains_key(PLACE)).await;
    m.apply(settings(b));
    until("the new broker", || keeps_b.lock().unwrap().contains_key(PLACE)).await;
    let left = keeps_a.lock().unwrap();
    assert!(!left.contains_key(PLACE) && !left.contains_key(BATTERY));
    let _ = m.halt();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_startup_never_connects_for_old_discovery_or_retained_topics() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let off = Settings { enabled: false, ..settings(listener.local_addr().unwrap().port()) };
    for listed in [false, true] {
        let src = Fake::new();
        *src.unlisted.lock().unwrap() = true;
        if listed {
            src.set_retained(&off.broker(), &[PLACE.into()]);
        }
        let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
        for _ in 0..2 {
            m.apply(off.clone());
            assert!(tokio::time::timeout(Duration::from_millis(200), listener.accept()).await.is_err(), "off, listed = {listed}");
            assert_eq!(m.status()["state"], "off");
        }
        assert_eq!(src.retained(&off.broker()), listed.then(|| vec![PLACE.into()]));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn car_data_left_by_an_earlier_build_is_removed_once() {
    let left = |keeps: &Keeps| {
        for t in [PLACE, BATTERY, "sentry-manager/vehicle_sold/location/attributes", "sentry-manager/server/other/state", "other/vehicle_car1/location/attributes"] {
            keeps.lock().unwrap().insert(t.into(), b"1".to_vec());
        }
    };
    let cleaned = |keeps: &Keeps| {
        let k = keeps.lock().unwrap();
        !k.contains_key(PLACE) && !k.contains_key(BATTERY) && !k.contains_key("sentry-manager/vehicle_sold/location/attributes")
    };
    let others = |keeps: &Keeps| {
        let k = keeps.lock().unwrap();
        k.contains_key("sentry-manager/server/other/state") && k.contains_key("other/vehicle_car1/location/attributes")
    };
    // connected, the car's data already unticked
    let (port, keeps) = broker_keeping().await;
    left(&keeps);
    let src = Fake::new();
    *src.unlisted.lock().unwrap() = true;
    let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
    m.apply(Settings { car_data: false, ..settings(port) });
    until("cleaned", || cleaned(&keeps)).await;
    assert!(others(&keeps), "only what is this server's and a car's");
    until("listed", || src.retained.lock().unwrap().contains_key(&format!("127.0.0.1:{port}"))).await;
    let _ = m.halt();
    // turned off, then interrupted before the cleanup finished
    let (port, keeps) = broker_keeping().await;
    left(&keeps);
    let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
    let saved = settings(port).changed(&json!({ "enabled": false })).unwrap().to_stored();
    m.apply(Settings::from_stored(&saved));
    assert_eq!(m.status()["state"], "off");
    until("cleaned", || cleaned(&keeps)).await;
    assert!(others(&keeps));
    until("listed", || src.retained.lock().unwrap().contains_key(&format!("127.0.0.1:{port}"))).await;
    until("switch-off finished", || src.cleaned.lock().unwrap().as_deref() == saved["cleanupPending"].as_str()).await;
}

#[test]
fn only_switching_off_records_an_unfinished_cleanup_for_that_broker() {
    let on = settings(1883);
    let off = on.changed(&json!({ "enabled": false })).unwrap();
    let stored = off.to_stored();
    assert!(stored.get("cleanupPending").is_some());
    assert!(off.public().get("cleanupPending").is_none());
    assert!(off.changed(&json!({ "cleanupPending": true })).is_err());
    let restart = Settings::from_stored(&stored);
    assert_eq!(restart.to_stored(), stored);
    for edit in [json!({ "enabled": true }), json!({ "port": 1884 }), json!({ "tls": true }), json!({ "base": "new" })] {
        assert!(restart.changed(&edit).unwrap().to_stored().get("cleanupPending").is_none());
    }
    let disabled = Settings { enabled: false, ..on };
    assert!(disabled.changed(&json!({ "enabled": false })).unwrap().to_stored().get("cleanupPending").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_raised_before_the_first_connection_is_sent_once_it_is_there() {
    // (the broker answers nothing until it is served)
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let src = Fake::new();
    let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
    m.apply(settings(l.local_addr().unwrap().port()));
    until("the start", || *src.starts.lock().unwrap() == 1).await;
    src.alerts.lock().unwrap().push(Alert { id: 4, level: "critical".into(), kind: "share".into(), title: "Share down".into(), message: "gone".into(), vehicle: None });
    let (got, _cut) = serve_many(l);
    until("the first read", || m.status()["entities"].is_number()).await;
    until("the alert", || !sent(&got, "sentry-manager/server/alert/state").is_empty()).await;
    let events = sent(&got, "sentry-manager/server/alert/state");
    assert_eq!(events.len(), 1, "alert 3 was open at the start");
    let ev: Value = serde_json::from_slice(&events[0].0).unwrap();
    assert_eq!(ev["title"], "Share down");
    let _ = m.halt();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_raised_while_disconnected_is_sent_once_it_is_back() {
    let (port, got, cut) = broker_many().await;
    let src = Fake::new();
    let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
    m.apply(settings(port));
    let shown = || sent(&got, "sentry-manager/server/free/state").len();
    let events = || sent(&got, "sentry-manager/server/alert/state");
    // (the entity count is said once the first read is over)
    until("the first read", || m.status()["entities"].is_number()).await;
    assert!(events().is_empty(), "alert 3 was open at the start");
    cut.notify_one();
    until("the connection lost", || m.status()["state"] == "error").await;
    src.alerts.lock().unwrap().push(Alert { id: 4, level: "critical".into(), kind: "share".into(), title: "Share down".into(), message: "gone".into(), vehicle: None });
    until("the alert", || !events().is_empty()).await;
    let ev: Value = serde_json::from_slice(&events()[0].0).unwrap();
    assert_eq!(ev["title"], "Share down");
    until("the second read", || m.status()["entities"].is_number()).await;
    // and not again with the next connection
    let before = shown();
    cut.notify_one();
    until("the third connection", || shown() > before && m.status()["entities"].is_number()).await;
    assert_eq!(events().len(), 1);
    let _ = m.halt();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saving_again_never_leaves_home_assistant_thinking_it_is_offline() {
    let (port, got, _cut) = broker_many().await;
    let m = Mqtt::new(Fake::new(), tokio::runtime::Handle::current());
    m.apply(settings(port));
    until("connected", || m.status()["state"] == "connected").await;
    m.apply(Settings { car_data: false, ..settings(port) });
    // The new run may already have connected on the other worker thread.
    let now = m.status()["state"].as_str().unwrap_or_default().to_string();
    assert!(now == "connecting" || now == "connected", "a save answers with the new run's state, not {now}");
    until("the second online", || sent(&got, "sentry-manager/status").len() >= 3).await;
    until("connected again", || m.status()["state"] == "connected").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let st: Vec<Vec<u8>> = sent(&got, "sentry-manager/status").into_iter().map(|x| x.0).collect();
    assert_eq!(st, vec![b"online".to_vec(), b"offline".to_vec(), b"online".to_vec()], "the old run's goodbye comes before the new run's hello");
    assert_eq!(m.status()["state"], "connected", "the old run ending never says off over the new one");
    let _ = m.halt();
    assert_eq!(m.status()["state"], "off");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_sign_in_is_said_and_retried_quietly() {
    let (port, _got, _tx) = broker(4).await;
    let src = Fake::new();
    let m = Mqtt::new(src.clone(), tokio::runtime::Handle::current());
    m.apply(settings(port));
    until("the error", || m.status()["state"] == "error").await;
    assert_eq!(m.status()["error"], "the broker refused the user name or password");
    assert!(src.logs.lock().unwrap().iter().any(|l| l.contains("refused the user name or password")));
    m.apply(Settings { enabled: false, ..settings(port) });
    assert_eq!(m.status()["state"], "off");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_listening_is_an_error_not_a_crash() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let m = Mqtt::new(Fake::new(), tokio::runtime::Handle::current());
    m.apply(settings(port));
    until("the error", || m.status()["state"] == "error").await;
    assert!(m.status()["error"].as_str().unwrap().contains("cannot reach 127.0.0.1"));
    let _ = m.halt();
}

#[test]
fn settings_are_checked_and_the_password_kept() {
    let s = Settings::from_stored(&json!({ "host": "ha.local", "port": 8883, "password": "pw", "instance": "i1" }));
    let n = s.changed(&json!({ "enabled": true, "host": "ha.local", "port": 8883, "tls": true, "controls": { "conversions": true } })).unwrap();
    assert_eq!((n.port, n.tls, n.conversions, n.vehicles, n.password.as_str(), n.instance.as_str()), (8883, true, true, false, "pw", "i1"));
    assert_eq!(s.changed(&json!({ "password": "" })).unwrap().password, "");
    assert!(s.public().get("password").is_none());
    assert_eq!(s.public()["passwordSet"], true);
    assert_eq!(Settings::from_stored(&n.to_stored()), n);
    for bad in [json!({ "enabled": true, "host": "" }), json!({ "port": 0 }), json!({ "base": "a/+" }), json!({ "prefix": "x", "base": "x" }), json!({ "host": "a b" }), json!({ "controls": { "delete": true } }), json!({ "nope": 1 }), json!({ "enabled": "yes" })] {
        assert!(Settings::default().changed(&bad).is_err(), "{bad}");
    }
    assert_eq!(Settings::default().changed(&json!({})).unwrap().instance.len(), 8, "an instance id is made once");
}

#[test]
fn the_saved_password_never_goes_to_another_broker() {
    let s = Settings::from_stored(&json!({ "enabled": true, "host": "ha.local", "port": 8883, "tls": true, "username": "ha", "password": "pw", "instance": "i1" }));
    for moved in [json!({ "host": "other.lan" }), json!({ "port": 1883 }), json!({ "tls": false })] {
        for enabled in [true, false] {
            let mut body = moved.clone();
            body["enabled"] = json!(enabled);
            assert!(s.changed(&body).unwrap_err().contains("type its password again"), "{body}");
            for given in ["new", ""] {
                body["password"] = json!(given);
                assert_eq!(s.changed(&body).unwrap().password, given, "{body}");
            }
        }
    }
    // the same broker sent again, as the page does
    let same = s.changed(&json!({ "enabled": true, "host": "ha.local", "port": 8883, "tls": true, "username": "ha", "carData": false })).unwrap();
    assert_eq!((same.password.as_str(), same.car_data), ("pw", false));
    // without a saved password any broker may be typed
    let none = Settings { password: String::new(), ..s };
    assert_eq!(none.changed(&json!({ "host": "other.lan" })).unwrap().host, "other.lan");
}
