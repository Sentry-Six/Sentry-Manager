use super::ha::{Alert, Device, Entity};
use super::proto::{self, Packet};
use super::*;
use tokio::net::TcpListener;

struct Fake {
    alerts: Mutex<Vec<Alert>>,
    commands: Mutex<Vec<(String, String, String)>>,
    logs: Mutex<Vec<String>>,
    published: Mutex<Vec<String>>,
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
            starts: Mutex::new(0),
        })
    }
}

impl Source for Fake {
    fn snapshot(&self, _s: &Settings) -> Snapshot {
        Snapshot {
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
        }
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
    let s = Settings::from_stored(&json!({ "host": "ha.local", "password": "pw", "instance": "i1" }));
    let n = s.changed(&json!({ "enabled": true, "port": 8883, "tls": true, "controls": { "conversions": true } })).unwrap();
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
