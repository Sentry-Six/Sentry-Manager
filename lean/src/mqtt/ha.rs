//! Home Assistant's side: what the server shows (devices and their entities) and the MQTT
//! discovery messages that make them appear, with their topics.
//!
//!   {prefix}/{component}/sm_{instance}/{device}_{entity}/config   discovery (retained)
//!   {base}/{device}/{entity}/state | /attributes                  state (retained)
//!   {base}/{device}/{entity}/set                                   commands from Home Assistant
//!   {base}/status                                                  online / offline (the will)

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// The state Home Assistant reads as "unknown" (any entity).
pub const NONE: &str = "None";

/// A group of controls the owner turns on in Settings; an entity needing one that is off is not
/// shown in Home Assistant and its commands are refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// pause / resume, automatic conversion, clips at once, check now
    Conversions,
    /// scan now, reconnect the share
    Vehicles,
    /// run the health check, check for updates, clear finished jobs
    Maintenance,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    /// unique within its device: [a-z0-9_]
    pub id: String,
    /// sensor, binary_sensor, button, switch, number, update, event, device_tracker
    pub component: &'static str,
    pub name: String,
    /// more discovery keys: device_class, unit_of_measurement, state_class, icon, min, max, ...
    pub config: Value,
    /// the state payload (None: the entity has no state topic, as a button)
    pub state: Option<String>,
    pub attributes: Option<Value>,
    pub control: Option<Control>,
}

impl Entity {
    pub fn new(id: &str, component: &'static str, name: &str) -> Entity {
        Entity { id: id.into(), component, name: name.into(), config: json!({}), state: None, attributes: None, control: None }
    }
    pub fn with(mut self, k: &str, v: Value) -> Entity {
        self.config[k] = v;
        self
    }
    pub fn state(mut self, s: impl Into<String>) -> Entity {
        self.state = Some(s.into());
        self
    }
    /// a number, or "None", which Home Assistant shows as unknown, when there is none
    pub fn number(self, v: Option<f64>) -> Entity {
        let s = v.filter(|x| x.is_finite()).map_or_else(|| NONE.to_string(), |x| if x.fract() == 0.0 && x.abs() < 1e15 { format!("{}", x as i64) } else { format!("{x:.2}") });
        self.state(s)
    }
    pub fn on(self, b: bool) -> Entity {
        self.state(if b { "ON" } else { "OFF" })
    }
    pub fn attrs(mut self, a: Value) -> Entity {
        self.attributes = Some(a);
        self
    }
    pub fn control(mut self, c: Control) -> Entity {
        self.control = Some(c);
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// "server" or "vehicle_<id>": [a-z0-9_]
    pub id: String,
    pub name: String,
    pub model: &'static str,
    pub entities: Vec<Entity>,
}

/// One alert raised in the app, sent to Home Assistant once as an event.
#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub id: i64,
    pub level: String,
    pub kind: String,
    pub title: String,
    pub message: String,
    pub vehicle: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub version: String,
    pub devices: Vec<Device>,
    /// the open alerts, newest or not
    pub alerts: Vec<Alert>,
}

pub struct Topics<'a> {
    pub prefix: &'a str,
    pub base: &'a str,
    pub instance: &'a str,
}

impl Topics<'_> {
    pub fn availability(&self) -> String {
        format!("{}/status", self.base)
    }
    pub fn of(&self, device: &str, entity: &str, leaf: &str) -> String {
        format!("{}/{device}/{entity}/{leaf}", self.base)
    }
    pub fn config(&self, component: &str, device: &str, entity: &str) -> String {
        format!("{}/{component}/sm_{}/{device}_{entity}/config", self.prefix, self.instance)
    }
    pub fn commands(&self) -> String {
        format!("{}/+/+/set", self.base)
    }
    pub fn birth(&self) -> String {
        format!("{}/status", self.prefix)
    }
    /// (device, entity) of a command topic, or None
    pub fn command_of(&self, topic: &str) -> Option<(String, String)> {
        let rest = topic.strip_prefix(self.base)?.strip_prefix('/')?;
        let mut p = rest.split('/');
        let (d, e, leaf) = (p.next()?, p.next()?, p.next()?);
        (leaf == "set" && p.next().is_none()).then(|| (d.to_string(), e.to_string()))
    }
    pub fn alert_topic(&self) -> String {
        self.of("server", "alert", "state")
    }
    /// where the cars' own values are (among others: see car_topic)
    pub fn car_filters(&self) -> [String; 2] {
        [format!("{}/+/+/state", self.base), format!("{}/+/location/attributes", self.base)]
    }
}

/// Whether a state or attributes topic (under any base) holds a car's own data: its location or
/// a value of the CAN Bridge.
pub fn car_topic(topic: &str) -> bool {
    let mut p = topic.rsplit('/');
    let (Some(leaf), Some(entity), Some(device)) = (p.next(), p.next(), p.next()) else { return false };
    matches!(leaf, "state" | "attributes") && (entity == "location" || entity.starts_with("car_")) && device.starts_with("vehicle_")
}

/// [a-z0-9_] from anything (ids in topics and unique ids).
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() { "x".into() } else { out.chars().take(60).collect() }
}

/// Every retained message the snapshot asks for, by topic: discovery configs and states (the
/// caller sends only what changed, and empties the configs of entities that are gone).
pub fn messages(snap: &Snapshot, t: &Topics, allowed: &dyn Fn(Control) -> bool) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for d in &snap.devices {
        let mut device = json!({
            "identifiers": [format!("sm_{}_{}", t.instance, d.id)],
            "name": d.name,
            "manufacturer": "Sentry Manager",
            "model": d.model,
            "sw_version": snap.version,
        });
        if d.id != "server" {
            device["via_device"] = json!(format!("sm_{}_server", t.instance));
        }
        for e in &d.entities {
            if e.control.is_some_and(|c| !allowed(c)) {
                continue;
            }
            let mut c = Map::new();
            c.insert("name".into(), json!(e.name));
            c.insert("unique_id".into(), json!(format!("sm_{}_{}_{}", t.instance, d.id, e.id)));
            c.insert("availability_topic".into(), json!(t.availability()));
            c.insert("device".into(), device.clone());
            if e.component == "event" && d.id == "server" && e.id == "alert" {
                c.insert("state_topic".into(), json!(t.alert_topic()));
            } else if e.state.is_some() {
                c.insert("state_topic".into(), json!(t.of(&d.id, &e.id, "state")));
            }
            if e.attributes.is_some() {
                c.insert("json_attributes_topic".into(), json!(t.of(&d.id, &e.id, "attributes")));
            }
            if e.control.is_some() {
                c.insert("command_topic".into(), json!(t.of(&d.id, &e.id, "set")));
            }
            if let Some(extra) = e.config.as_object() {
                for (k, v) in extra {
                    c.insert(k.clone(), v.clone());
                }
            }
            out.insert(t.config(e.component, &d.id, &e.id), Value::Object(c).to_string());
            if e.component != "event" {
                if let Some(s) = &e.state {
                    out.insert(t.of(&d.id, &e.id, "state"), s.clone());
                }
            }
            if let Some(a) = &e.attributes {
                out.insert(t.of(&d.id, &e.id, "attributes"), a.to_string());
            }
        }
    }
    out
}

/// The entity a command names, when it is shown and may be controlled.
pub fn commandable<'a>(snap: &'a Snapshot, device: &str, entity: &str, allowed: &dyn Fn(Control) -> bool) -> Option<&'a Entity> {
    snap.devices.iter().find(|d| d.id == device)?.entities.iter().find(|e| e.id == entity && e.control.is_some_and(allowed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> Snapshot {
        Snapshot {
            version: "Build 177".into(),
            devices: vec![
                Device {
                    id: "server".into(),
                    name: "Sentry Manager".into(),
                    model: "Server",
                    entities: vec![
                        Entity::new("free", "sensor", "Free space").with("unit_of_measurement", json!("B")).number(Some(1234.0)),
                        Entity::new("paused", "switch", "Conversions paused").on(true).control(Control::Conversions),
                        Entity::new("health_run", "button", "Run health check").control(Control::Maintenance),
                        Entity::new("alert", "event", "Alert").with("event_types", json!(["critical"])),
                    ],
                },
                Device { id: "vehicle_car1".into(), name: "Model Y".into(), model: "Vehicle", entities: vec![Entity::new("share", "binary_sensor", "Share").on(false).attrs(json!({ "error": "gone" }))] },
            ],
            alerts: vec![],
        }
    }

    const T: Topics = Topics { prefix: "homeassistant", base: "sentry-manager", instance: "ab12" };

    #[test]
    fn discovery_names_topics_device_and_controls() {
        let m = messages(&snap(), &T, &|c| c != Control::Maintenance);
        let free: Value = serde_json::from_str(&m["homeassistant/sensor/sm_ab12/server_free/config"]).unwrap();
        assert_eq!(free["unique_id"], "sm_ab12_server_free");
        assert_eq!(free["state_topic"], "sentry-manager/server/free/state");
        assert_eq!(free["availability_topic"], "sentry-manager/status");
        assert_eq!(free["unit_of_measurement"], "B");
        assert_eq!(free["device"]["identifiers"][0], "sm_ab12_server");
        assert_eq!(free["device"]["sw_version"], "Build 177");
        assert!(free.get("command_topic").is_none());
        assert_eq!(m["sentry-manager/server/free/state"], "1234");
        let sw: Value = serde_json::from_str(&m["homeassistant/switch/sm_ab12/server_paused/config"]).unwrap();
        assert_eq!(sw["command_topic"], "sentry-manager/server/paused/set");
        assert!(!m.contains_key("homeassistant/button/sm_ab12/server_health_run/config"), "a control group that is off is not shown");
        let ev: Value = serde_json::from_str(&m["homeassistant/event/sm_ab12/server_alert/config"]).unwrap();
        assert_eq!(ev["state_topic"], "sentry-manager/server/alert/state");
        assert!(!m.contains_key("sentry-manager/server/alert/state"), "an event is never retained");
        let car: Value = serde_json::from_str(&m["homeassistant/binary_sensor/sm_ab12/vehicle_car1_share/config"]).unwrap();
        assert_eq!(car["device"]["via_device"], "sm_ab12_server");
        assert_eq!(car["json_attributes_topic"], "sentry-manager/vehicle_car1/share/attributes");
        assert_eq!(m["sentry-manager/vehicle_car1/share/attributes"], r#"{"error":"gone"}"#);
    }

    #[test]
    fn commands_are_only_for_shown_controls() {
        let s = snap();
        assert_eq!(T.command_of("sentry-manager/server/paused/set"), Some(("server".into(), "paused".into())));
        assert_eq!(T.command_of("sentry-manager/server/paused/state"), None);
        assert_eq!(T.command_of("other/server/paused/set"), None);
        assert!(commandable(&s, "server", "paused", &|_| true).is_some());
        assert!(commandable(&s, "server", "paused", &|c| c != Control::Conversions).is_none());
        assert!(commandable(&s, "server", "free", &|_| true).is_none(), "a sensor takes no command");
        assert!(commandable(&s, "vehicle_x", "share", &|_| true).is_none());
    }

    #[test]
    fn only_a_cars_own_values_are_car_topics() {
        for yes in ["sentry-manager/vehicle_car1/location/attributes", "home/sm/vehicle_car1/car_battery/state"] {
            assert!(car_topic(yes), "{yes}");
        }
        for no in ["sentry-manager/server/free/state", "sentry-manager/vehicle_car1/share/attributes", "sentry-manager/vehicle_car1/car_battery/set", "sentry-manager/other/location/attributes", "location/attributes"] {
            assert!(!car_topic(no), "{no}");
        }
    }

    #[test]
    fn numbers_and_slugs() {
        assert_eq!(Entity::new("a", "sensor", "A").number(None).state.unwrap(), "None");
        assert_eq!(Entity::new("a", "sensor", "A").number(Some(2.5)).state.unwrap(), "2.50");
        assert_eq!(Entity::new("a", "sensor", "A").number(Some(f64::NAN)).state.unwrap(), "None");
        assert_eq!(slug("Model Y (2024)!"), "model_y_2024");
        assert_eq!(slug("***"), "x");
    }
}
