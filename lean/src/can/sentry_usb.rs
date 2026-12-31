//! Sentry USB's files on a car's share (server/sentryUsb.js, sentryUsbDevice.js,
//! sentryUsbCar.js, carFiles.js; docs/sentry-usb.md): its status file
//! (.sentryusb/archive-status.json: the last archive, a transfer in progress,
//! the snapshots), its info file (device-status.json: version, storage, the
//! car's readings) and its list of what the car wrote (car-files.tsv). Read
//! only, re-read when their size or time changed, never indexed as footage.

use super::ctx::{CanCtx, Car};
use super::json::{self, n};
use super::tz;
use super::util::{self, mtime_ms};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex};

pub const DIR: &str = ".sentryusb";
pub const FILE: &str = "archive-status.json";
pub const MAX_BYTES: u64 = 256 * 1024;
const ARRIVED_MS: f64 = 1000.0;
/// How far back the measured speed of a transfer looks, how long it must span, and how long
/// without a new byte before it is no longer trusted.
const RATE_WINDOW_MS: f64 = 10.0 * 60_000.0;
const RATE_MIN_SPAN_MS: f64 = 60_000.0;
const RATE_STALL_MS: f64 = 2.0 * 60_000.0;

/// The bytes a second clips reached the share at, over the counts kept (oldest first): None
/// before a minute of counts, or when nothing new arrived in the last two minutes.
pub fn speed_of(samples: &[(f64, u64)]) -> Option<f64> {
    let (&(t0, b0), &(t1, b1)) = (samples.first()?, samples.last()?);
    if t1 - t0 < RATE_MIN_SPAN_MS || b1 <= b0 {
        return None;
    }
    // (stalled: the bytes now were already there two minutes ago)
    if samples.iter().any(|&(t, b)| t1 - t >= RATE_STALL_MS && b >= b1) {
        return None;
    }
    Some((b1 - b0) as f64 / ((t1 - t0) / 1000.0))
}
/// The bytes a second of a transfer since it started: `bytes` are those of the clips that reached
/// the share since then. It needs no page open and survives a restart.
/// None in the first minute, before a clip has arrived, or when the newest one arrived more than
/// RATE_WINDOW_MS ago (the car left: the average would put the finish later and later).
pub fn average_speed(started_ms: f64, newest_ms: f64, now_ms: f64, bytes: u64) -> Option<f64> {
    let span = now_ms - started_ms;
    (span >= RATE_MIN_SPAN_MS && bytes > 0 && now_ms - newest_ms <= RATE_WINDOW_MS).then(|| bytes as f64 / (span / 1000.0))
}

/// A clip of a transfer as last looked at: its size, and when it reached the share (its status
/// change: a copy keeps the car's modification time).
#[derive(Clone, Copy)]
struct Clip {
    size: u64,
    at: f64,
    looked: f64,
}
/// A clip this new when it was looked at may still be growing: it is looked at again.
const CLIP_SETTLED_MS: f64 = 60_000.0;
const IDLE_LOOK_MS: f64 = 5000.0;

/// A folder of a transfer's range as last listed. A look is then one stat of it: it is listed again
/// when its modified time is another one.
struct Folder {
    mtime: (i64, i64),
    /// when this modified time was first seen here (this server's clock, not the share's)
    since: f64,
    listed: f64,
    /// its clips of the range, and for a top folder its day and event folders of those days
    clips: Vec<String>,
    folders: Vec<String>,
}
/// A folder that changed less than this ago is listed at every look: a share may give its times in
/// whole seconds, or late.
const FOLDER_SETTLED_MS: f64 = 2.0 * 60_000.0;
/// Every folder is listed again this often anyway, for shares whose folder times do not change.
const FOLDER_RELIST_MS: f64 = 60_000.0;

/// What `arrived` keeps of a car's transfer.
struct Arrived {
    /// the transfer (its folder and range): another one starts anew
    key: String,
    /// when it was last counted, and that count
    at: f64,
    last: Option<Value>,
    clips: HashMap<PathBuf, Clip>,
    folders: HashMap<PathBuf, Folder>,
    /// folders listed (the tests count them)
    #[cfg(test)]
    lists: u32,
}
impl Arrived {
    fn new(key: String) -> Arrived {
        Arrived {
            key,
            at: 0.0,
            last: None,
            clips: HashMap::new(),
            folders: HashMap::new(),
            #[cfg(test)]
            lists: 0,
        }
    }

    /// A folder's clips from `first` to `last` (names' times), and with `top` its folders of those
    /// days: as kept, or listed now. None when it is not there or does not answer; nothing is kept
    /// of it then.
    fn folder(&mut self, dir: &Path, top: bool, now: f64, first: &str, last: &str) -> Option<&Folder> {
        let Ok(st) = std::fs::metadata(dir) else {
            self.folders.remove(dir);
            return None;
        };
        // (read before the listing: a clip that comes meanwhile changes it for the next look)
        let mtime = (st.mtime(), st.mtime_nsec());
        let had = self.folders.get(dir).filter(|f| f.mtime == mtime).map(|f| (f.since, f.listed));
        let since = had.map_or(now, |h| h.0);
        let stands = had.is_some_and(|(since, listed)| now - since >= FOLDER_SETTLED_MS && (0.0..FOLDER_RELIST_MS).contains(&(now - listed)));
        if !stands {
            #[cfg(test)]
            {
                self.lists += 1;
            }
            let Ok(rd) = std::fs::read_dir(dir) else {
                self.folders.remove(dir);
                return None;
            };
            let mut f = Folder { mtime, since, listed: now, clips: Vec::new(), folders: Vec::new() };
            for e in rd {
                let Ok(e) = e else {
                    // (cut short: what came counts now, and it is listed again at the next look)
                    f.listed = f64::NEG_INFINITY;
                    continue;
                };
                let Ok(name) = e.file_name().into_string() else { continue };
                if name.starts_with('.') {
                    continue;
                }
                if name.ends_with(".mp4") {
                    let t: String = name.chars().take(19).collect();
                    if t.as_str() >= first && t.as_str() <= last {
                        f.clips.push(name);
                    }
                } else if top {
                    let day = |s: &str| s.chars().take(10).collect::<String>();
                    let d = day(&name);
                    if d >= day(first) && d <= day(last) && e.file_type().is_ok_and(|t| t.is_dir()) {
                        f.folders.push(name);
                    }
                }
            }
            self.folders.insert(dir.to_path_buf(), f);
        }
        self.folders.get(dir)
    }
}
pub const DEFAULT_INTERVAL_S: i64 = 3480;
const SNAP_MARGIN_S: i64 = 7 * 60;
const CAR_KEEPS_S: i64 = 60 * 60;
const MAX_SNAPSHOTS: usize = 1000;
const STALE_MS: f64 = 24.0 * 3600.0 * 1000.0;

fn int(v: Option<&Value>) -> Option<i64> {
    v.and_then(json::safe_int).filter(|x| *x >= 0)
}
fn is_obj(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Object(_)))
}
fn text(v: Option<&Value>, max: usize) -> Option<String> {
    let s = v?.as_str()?;
    if s.encode_utf16().count() > 1024 {
        return None;
    }
    let clean: String = s.chars().filter(|c| !((*c as u32) < 0x20 || *c as u32 == 0x7f)).collect();
    Some(util::utf16_slice(&clean, max))
}
fn relpath(v: Option<&Value>) -> Option<String> {
    let s = text(v, 512).filter(|s| !s.is_empty())?;
    if s.starts_with('/') || s.split('/').any(|p| p == ".." || p.is_empty()) {
        return None;
    }
    Some(s)
}
fn clip_name(rel: &Option<String>) -> Option<String> {
    rel.as_ref().map(|r| r.rsplit('/').next().unwrap_or(r).to_string())
}
fn interval_of(v: Option<&Value>) -> Option<i64> {
    v.and_then(json::safe_int).filter(|x| (60..=86400).contains(x))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub name: Option<String>,
    pub started_unix: i64,
}

fn snapshots_of(v: Option<&Value>) -> Option<Vec<Snapshot>> {
    let a = v?.as_array()?;
    let mut by: Vec<Snapshot> = Vec::new();
    let mut idx: HashMap<i64, usize> = HashMap::new();
    for e in a.iter().take(MAX_SNAPSHOTS * 4) {
        let Value::Object(e) = e else { continue };
        let Some(t) = e.get("started_unix").and_then(json::safe_int).filter(|t| (1262304000..=4102444800).contains(t)) else { continue };
        let mut name = None;
        match e.get("name") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) => name = Some(s.clone()),
            _ => continue,
        }
        match idx.get(&t) {
            Some(&i) => {
                if by[i].name.is_none() && name.is_some() {
                    by[i] = Snapshot { name, started_unix: t };
                }
            }
            None => {
                idx.insert(t, by.len());
                by.push(Snapshot { name, started_unix: t });
            }
        }
    }
    by.sort_by_key(|s| s.started_unix);
    let k = by.len().saturating_sub(MAX_SNAPSHOTS);
    Some(by[k..].to_vec())
}

#[derive(Debug, Clone)]
pub struct Gap {
    pub from_unix: i64,
    pub to_unix: i64,
    pub seconds: i64,
    pub lost_to_unix: Option<i64>,
}

pub fn snapshot_gaps(snaps: &[Snapshot], interval_s: i64) -> Vec<Gap> {
    if snaps.len() < 2 {
        return Vec::new();
    }
    let every = if (60..=86400).contains(&interval_s) { interval_s } else { DEFAULT_INTERVAL_S };
    let mut out = Vec::new();
    for i in 1..snaps.len() {
        let (from, to) = (snaps[i - 1].started_unix, snaps[i].started_unix);
        if to - from <= every + SNAP_MARGIN_S {
            continue;
        }
        let lost = to - CAR_KEEPS_S;
        out.push(Gap { from_unix: from, to_unix: to, seconds: to - from, lost_to_unix: (lost > from).then_some(lost) });
    }
    out
}

/// The file's JSON as a normalized status (schema 1), or None.
#[derive(Debug, Clone)]
pub struct Status {
    pub device: Option<String>,
    pub written_unix: Option<i64>,
    pub archive: Archive,
    pub verification: Option<Verification>,
    pub auto_delete: Option<bool>,
    pub state: &'static str,
    pub transfer: Option<Transfer>,
    pub snapshot_interval_s: Option<i64>,
    pub snapshots: Option<Vec<Snapshot>>,
    pub raw_json: Value,
}
#[derive(Debug, Clone, Default)]
pub struct Archive {
    pub result: Option<String>,
    pub started_unix: Option<i64>,
    pub finished_unix: Option<i64>,
    pub files_archived: Option<i64>,
    pub files_not_archived: Option<i64>,
    pub last_clip: Option<String>,
}
#[derive(Debug, Clone, Default)]
pub struct Verification {
    pub enabled: bool,
    pub ran: bool,
    pub matched: Option<i64>,
    pub converted: Option<i64>,
    pub resending: Option<i64>,
    pub no_pi_copy: Option<i64>,
    pub still_queued: Option<i64>,
    pub stopped: Option<String>,
}
#[derive(Debug, Clone, Default)]
pub struct Transfer {
    pub started_unix: Option<i64>,
    pub files: Option<i64>,
    pub bytes: Option<i64>,
    pub first_clip: Option<String>,
    pub last_clip: Option<String>,
    pub expected_finish_unix: Option<i64>,
    pub give_up_unix: Option<i64>,
}

fn opt_i(v: Option<i64>) -> Value {
    v.map(Value::from).unwrap_or(Value::Null)
}
#[allow(dead_code)]
fn opt_s(v: &Option<String>) -> Value {
    v.clone().map(Value::String).unwrap_or(Value::Null)
}

impl Status {
    /// The normalized status as the Node code keeps it (JSON.stringify compares it for changes).
    pub fn to_json(&self) -> Value {
        let a = &self.archive;
        json!({
            "schema": 1, "device": self.device, "writtenUnix": opt_i(self.written_unix),
            "archive": { "result": a.result, "startedUnix": opt_i(a.started_unix), "finishedUnix": opt_i(a.finished_unix), "filesArchived": opt_i(a.files_archived), "filesNotArchived": opt_i(a.files_not_archived), "lastClip": a.last_clip },
            "verification": self.verification.as_ref().map(|v| json!({ "enabled": v.enabled, "ran": v.ran, "matched": opt_i(v.matched), "converted": opt_i(v.converted), "resending": opt_i(v.resending), "noPiCopy": opt_i(v.no_pi_copy), "stillQueued": opt_i(v.still_queued), "stopped": v.stopped })),
            "autoDeleteEnabled": self.auto_delete, "state": self.state,
            "transfer": self.transfer.as_ref().map(|t| json!({ "startedUnix": opt_i(t.started_unix), "files": opt_i(t.files), "bytes": opt_i(t.bytes), "firstClip": t.first_clip, "lastClip": t.last_clip, "expectedFinishUnix": opt_i(t.expected_finish_unix), "giveUpUnix": opt_i(t.give_up_unix) })),
            "snapshotIntervalS": opt_i(self.snapshot_interval_s),
            "snapshots": self.snapshots.as_ref().map(|s| s.iter().map(|x| json!({ "name": x.name, "startedUnix": x.started_unix })).collect::<Vec<_>>())
        })
    }
}

pub fn parse_status(text_in: &str) -> Option<Status> {
    let raw: Value = serde_json::from_str(text_in).ok()?;
    let Value::Object(r) = &raw else { return None };
    if r.get("schema").and_then(|s| s.as_f64()) != Some(1.0) {
        return None;
    }
    let a = r.get("archive").filter(|x| is_obj(Some(x)) || x.is_array()).cloned().unwrap_or(json!({}));
    let v = r.get("verification").filter(|x| is_obj(Some(x)) || x.is_array()).cloned().unwrap_or(json!({}));
    let has_v = is_obj(r.get("verification"));
    let t = r.get("transfer").filter(|x| is_obj(Some(x))).cloned();
    let results = ["in_progress", "ok", "failed", "nothing_new"];
    Some(Status {
        device: text(r.get("device"), 64),
        written_unix: int(r.get("written_unix")),
        archive: Archive {
            result: a.get("result").and_then(|x| x.as_str()).filter(|x| results.contains(x)).map(String::from),
            started_unix: int(a.get("started_unix")),
            finished_unix: int(a.get("finished_unix")),
            files_archived: int(a.get("files_archived")),
            files_not_archived: int(a.get("files_not_archived")),
            last_clip: relpath(a.get("last_clip")),
        },
        verification: has_v.then(|| Verification {
            enabled: v.get("enabled") == Some(&Value::Bool(true)),
            ran: v.get("ran") == Some(&Value::Bool(true)),
            matched: int(v.get("matched")),
            converted: int(v.get("converted")),
            resending: int(v.get("resending")),
            no_pi_copy: int(v.get("no_pi_copy")),
            still_queued: int(v.get("still_queued")),
            stopped: text(v.get("stopped"), 200),
        }),
        auto_delete: r.get("auto_delete_enabled").and_then(|x| x.as_bool()),
        state: if r.get("state").and_then(|s| s.as_str()) == Some("transferring") { "transferring" } else { "idle" },
        transfer: t.map(|t| Transfer {
            started_unix: int(t.get("started_unix")),
            files: int(t.get("files")),
            bytes: int(t.get("bytes")),
            first_clip: relpath(t.get("first_clip")),
            last_clip: relpath(t.get("last_clip")),
            expected_finish_unix: int(t.get("expected_finish_unix")),
            give_up_unix: int(t.get("give_up_unix")),
        }),
        snapshot_interval_s: interval_of(r.get("snapshot_interval_s")),
        snapshots: snapshots_of(r.get("snapshots")),
        raw_json: raw.clone(),
    })
}

#[derive(Debug, Clone, Default)]
pub struct Now {
    pub transferring: bool,
    pub overdue: bool,
    pub range: Option<(String, String)>,
}

pub fn interpret(status: Option<&Status>, now_ms: f64) -> Now {
    let Some(s) = status else { return Now::default() };
    let transferring = s.state == "transferring";
    let t = s.transfer.as_ref();
    let give_up = t.and_then(|t| t.give_up_unix.or_else(|| t.started_unix.or(s.written_unix).map(|x| x + crate::arrival::holds::GIVE_UP_S as i64)));
    let overdue = transferring && give_up.is_some_and(|g| now_ms / 1000.0 > g as f64);
    let mut range = None;
    if transferring {
        if let Some(t) = t {
            // (the same range the converter holds back)
            range = crate::arrival::holds::range_of(t.first_clip.as_deref(), t.last_clip.as_deref());
        }
    }
    Now { transferring, overdue, range }
}

fn plural(n: i64, w: &str) -> String {
    format!("{} {}{}", n, w, if n == 1 { "" } else { "s" })
}
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sept", "Oct", "Nov", "Dec"];
fn zone_or_utc(z: &str) -> &str {
    if z.is_empty() { "UTC" } else { z }
}
/// clock(): "15:07" in the car's zone, with "5 Nov" before it when not today.
fn clock(unix: Option<i64>, zone: &str, now_ms: f64) -> Option<String> {
    let u = unix.filter(|u| *u != 0)?;
    let z = zone_or_utc(zone);
    if !tz::known(z) && z != "UTC" {
        return Some(tz::iso(u * 1000)[11..16].to_string());
    }
    let (y, mo, d, h, mi, _) = tz::parts(z, u * 1000);
    let (ny, nmo, nd, ..) = tz::parts(z, now_ms as i64);
    let time = format!("{:02}:{:02}", h, mi);
    Some(if (y, mo, d) == (ny, nmo, nd) { time } else { format!("{} {} {}", d, MONTHS[(mo - 1) as usize], time) })
}
/// clipClock(): "12:59" of a clip name (the car's clock), with its date when not today.
fn clip_clock(name: &str, zone: &str, now_ms: f64) -> Option<String> {
    let ts = super::search::ts_from(name)?;
    let z = zone_or_utc(zone);
    let today = if tz::known(z) || z == "UTC" {
        let (y, mo, d, ..) = tz::parts(z, now_ms as i64);
        Some(format!("{:04}-{:02}-{:02}", y, mo, d))
    } else {
        None
    };
    let day = &ts[..10];
    let time = format!("{}:{}", &ts[11..13], &ts[14..16]);
    if Some(day) == today.as_deref() {
        return Some(time);
    }
    let d: i64 = ts[8..10].parse().ok()?;
    let mo: usize = ts[5..7].parse().ok()?;
    // (new Date('YYYY-MM-DDT12:00:00Z') of a day that does not exist is Invalid Date)
    if !(1..=12).contains(&mo) || d < 1 || d > 31 {
        return Some(format!("Invalid Date {}", time));
    }
    let t = tz::utc_ms(ts[..4].parse().ok()?, mo as i64, d, 12, 0, 0);
    let (_, m2, d2) = tz::civil_from_days(t.div_euclid(86_400_000));
    Some(format!("{} {} {}", d2, MONTHS[(m2 - 1) as usize], time))
}

/// describe(): the status in words, and its tone.
pub fn describe(s: &Status, now_ms: f64, zone: &str) -> (String, Option<String>, &'static str) {
    let now = interpret(Some(s), now_ms);
    let a = &s.archive;
    let v = s.verification.clone().unwrap_or_default();
    let t = s.transfer.clone();
    let mut tone = "ok";
    let summary;
    if now.overdue {
        tone = "waiting";
        let t = t.clone().unwrap_or_default();
        summary = format!(
            "Waiting for Sentry USB since {}: its transfer{} stopped part way (the car most likely drove off or lost Wi-Fi). Nothing is lost: the clips stay on the Sentry USB and the rest arrives at its next archive.",
            clock(t.started_unix, zone, now_ms).unwrap_or_else(|| "its last transfer".into()),
            t.files.filter(|f| *f != 0).map(|f| format!(" of {}", plural(f, "file"))).unwrap_or_default()
        );
    } else if now.transferring {
        tone = "info";
        let range = now
            .range
            .as_ref()
            .and_then(|(f, l)| {
                let from = clip_clock(f, zone, now_ms)?;
                // (an event's file last: no clip to name as the end)
                Some(clip_clock(l, zone, now_ms).map_or_else(|| format!(" (from {from})"), |to| format!(" ({from}–{to})")))
            })
            .unwrap_or_default();
        let tt = t.clone().unwrap_or_default();
        summary = format!(
            "Sentry USB is copying {}{}{}{}. Those clips are not converted or reported missing until they are in.",
            tt.files.filter(|f| *f != 0).map(|f| plural(f, "file")).unwrap_or_else(|| "clips".into()),
            range,
            tt.started_unix.filter(|x| *x != 0).map(|x| format!(" since {}", clock(Some(x), zone, now_ms).unwrap_or_default())).unwrap_or_default(),
            tt.expected_finish_unix.filter(|x| *x != 0).map(|x| format!(", expected by {}", clock(Some(x), zone, now_ms).unwrap_or_default())).unwrap_or_default()
        );
    } else {
        let when = clock(a.finished_unix.filter(|x| *x != 0).or(s.written_unix), zone, now_ms);
        let w = when.map(|w| format!(" ({})", w)).unwrap_or_default();
        let mut parts = Vec::new();
        match a.result.as_deref() {
            Some("failed") => {
                tone = "amber";
                let nn = a.files_not_archived.unwrap_or(0);
                parts.push(format!(
                    "Sentry USB's last archive{} copied {}{}",
                    w,
                    plural(a.files_archived.unwrap_or(0), "file"),
                    if nn != 0 { format!("; {} did not make it and {} tried again at its next archive", plural(nn, "file"), if nn == 1 { "is" } else { "are" }) } else { String::new() }
                ));
            }
            Some("nothing_new") => parts.push(format!("Sentry USB's last archive{} had nothing new", w)),
            _ => parts.push(format!("Sentry USB's last archive{} copied {}", w, plural(a.files_archived.unwrap_or(0), "file"))),
        }
        if let Some(lc) = &a.last_clip {
            let nm = clip_name(&Some(lc.clone())).unwrap();
            parts.push(format!("newest clip {}", clip_clock(&nm, zone, now_ms).unwrap_or(nm)));
        }
        summary = format!("{}.", parts.join(", "));
    }
    let detail = if v.enabled && v.ran {
        let mut bits = vec![format!("{} matched", v.matched.unwrap_or(0))];
        if let Some(c) = v.converted.filter(|x| *x != 0) {
            bits.push(format!("{} converted here", c));
        }
        if let Some(c) = v.resending.filter(|x| *x != 0) {
            bits.push(format!("{} being sent again", c));
        }
        if let Some(c) = v.still_queued.filter(|x| *x != 0) {
            bits.push(format!("{} still to check", c));
        }
        Some(format!("Checksums: {}.", bits.join(", ")))
    } else if v.enabled {
        Some("Checksums: on, none checked in its last archive.".into())
    } else {
        None
    };
    (summary, detail, tone)
}

fn ms(unix: Option<i64>) -> Value {
    unix.map(|u| json!(u * 1000)).unwrap_or(Value::Null)
}

fn snapshots_view(s: &Status) -> Value {
    let Some(list) = &s.snapshots else { return Value::Null };
    let interval = s.snapshot_interval_s.unwrap_or(DEFAULT_INTERVAL_S);
    let gaps = snapshot_gaps(list, interval);
    json!({
        "interval": interval, "intervalReported": s.snapshot_interval_s.is_some(), "count": list.len(),
        "firstAt": list.first().map(|x| json!(x.started_unix * 1000)), "lastAt": list.last().map(|x| json!(x.started_unix * 1000)),
        "times": list.iter().map(|x| json!(x.started_unix * 1000)).collect::<Vec<_>>(),
        "missed": gaps.iter().map(|g| json!({ "from": g.from_unix * 1000, "to": g.to_unix * 1000, "minutes": n(json::round(g.seconds as f64 / 60.0)), "lostTo": g.lost_to_unix.map(|x| x * 1000) })).collect::<Vec<_>>()
    })
}

/// apiView: GET /api/vehicles/:id/sentry-usb (without its record part).
pub fn api_view(status: Option<&Status>, now_ms: f64, zone: &str, read_at: Option<f64>, error: Option<&str>) -> Value {
    let Some(s) = status else {
        return match error {
            Some(e) => json!({ "present": false, "error": e }),
            None => json!({ "present": false }),
        };
    };
    let now = interpret(Some(s), now_ms);
    let a = &s.archive;
    let written = s.written_unix.map(|u| (u * 1000) as f64);
    let (summary, detail, tone) = describe(s, now_ms, zone);
    let t = s.transfer.as_ref().filter(|t| t.started_unix.is_some() && t.first_clip.is_some());
    json!({
        "present": true, "readAt": read_at.map(n), "writtenAt": written.map(n), "device": s.device,
        "state": if now.overdue { "waiting" } else if now.transferring { "transferring" } else { "idle" },
        "archive": { "result": a.result, "startedAt": ms(a.started_unix), "finishedAt": ms(a.finished_unix), "filesArchived": opt_i(a.files_archived), "filesNotArchived": opt_i(a.files_not_archived), "lastClip": a.last_clip },
        "verification": s.verification.as_ref().map(|v| json!({ "enabled": v.enabled, "ran": v.ran, "matched": opt_i(v.matched), "converted": opt_i(v.converted), "resending": opt_i(v.resending), "noPiCopy": opt_i(v.no_pi_copy), "stillQueued": opt_i(v.still_queued), "stopped": v.stopped })),
        "autoDeleteEnabled": s.auto_delete,
        "transfer": t.map(|t| json!({ "startedAt": ms(t.started_unix), "files": opt_i(t.files), "bytes": opt_i(t.bytes), "firstClip": t.first_clip, "lastClip": t.last_clip.clone().or(t.first_clip.clone()), "expectedFinishAt": ms(t.expected_finish_unix), "giveUpAt": ms(t.give_up_unix) })),
        "stale": written.is_none_or(|w| now_ms - w > STALE_MS),
        "summary": summary, "detail": detail, "tone": tone,
        "snapshots": snapshots_view(s)
    })
}

/// archivedSince: when the Pi's newest archive that went through started (unix), or None.
pub fn archived_since(s: Option<&Status>) -> Option<i64> {
    let s = s?;
    if s.state == "transferring" {
        return s.transfer.as_ref().and_then(|t| t.started_unix);
    }
    let a = &s.archive;
    match a.result.as_deref() {
        Some("ok") | Some("nothing_new") => a.started_unix,
        Some("failed") if a.files_not_archived == Some(0) => a.started_unix,
        _ => None,
    }
}

/// The Pi still holds footage it has not copied: an archive is running, was cut off, or failed
/// with files left.
pub fn archive_unfinished(s: Option<&Status>) -> bool {
    s.is_some_and(|s| {
        s.state == "transferring"
            || match s.archive.result.as_deref() {
                Some("in_progress") => true,
                Some("failed") => s.archive.files_not_archived != Some(0),
                _ => false,
            }
    })
}

// ---- the info file (sentryUsbDevice.js, sentryUsbCar.js)
pub const DEVICE_FILE: &str = "device-status.json";
pub const DEVICE_MAX: u64 = 16 * 1024;
const EARLIEST: i64 = 1_500_000_000;
const AHEAD: i64 = 86_400;

fn round1(x: f64) -> f64 {
    json::round(x * 10.0) / 10.0
}

/// A reading: only the known keys, each passing its check, the required ones there, `at` sane.
fn reading(v: Option<&Value>, checks: &[(&str, &dyn Fn(&Value) -> Option<Value>)], required: &[&str], now_s: i64) -> Option<Map<String, Value>> {
    let Some(Value::Object(m)) = v else { return None };
    let mut out = Map::new();
    for k in json::ordered_keys(m) {
        let x = &m[k];
        if k == "at" {
            let t = x.as_f64().filter(|t| t.fract() == 0.0)?;
            if t < EARLIEST as f64 || t > (now_s + AHEAD) as f64 {
                return None;
            }
            out.insert("at".into(), x.clone());
            continue;
        }
        let Some((_, check)) = checks.iter().find(|c| c.0 == k) else { continue };
        out.insert(k.clone(), check(x)?);
    }
    required.iter().all(|k| out.contains_key(*k)).then_some(out)
}

fn num_in(lo: f64, hi: f64) -> impl Fn(&Value) -> Option<Value> {
    move |x: &Value| x.as_f64().filter(|v| v.is_finite() && *v >= lo && *v <= hi).map(|v| n(round1(v)))
}
fn boolean(x: &Value) -> Option<Value> {
    x.as_bool().map(Value::Bool)
}
fn one_of(list: &'static [&'static str]) -> impl Fn(&Value) -> Option<Value> {
    move |x: &Value| x.as_str().filter(|s| list.contains(s)).map(|s| Value::String(s.into()))
}

/// cleanCar: the checked car object, or None (units dropped as parseDevice drops them).
pub fn clean_car(car: Option<&Value>, now_ms: f64) -> Option<Map<String, Value>> {
    let car = car.filter(|c| is_obj(Some(c)))?;
    let now_s = (now_ms / 1000.0).floor() as i64;
    let mut out = Map::new();
    let pct = num_in(0.0, 100.0);
    if let Some(b) = reading(car.get("battery"), &[("pct", &pct), ("charging", &boolean)], &["pct"], now_s) {
        out.insert("battery".into(), Value::Object(b));
    }
    let ic = num_in(-60.0, 100.0);
    if let Some(r) = reading(car.get("interior"), &[("c", &ic)], &["c"], now_s) {
        out.insert("interior".into(), Value::Object(r));
    }
    let ec = num_in(-70.0, 70.0);
    if let Some(r) = reading(car.get("exterior"), &[("c", &ec)], &["c"], now_s) {
        out.insert("exterior".into(), Value::Object(r));
    }
    if let Some(tires) = car.get("tires").filter(|t| is_obj(Some(t))) {
        let mut t = Map::new();
        let kpa = num_in(0.0, 1000.0);
        for p in ["fl", "fr", "rl", "rr"] {
            if let Some(r) = reading(tires.get(p), &[("kpa", &kpa)], &["kpa"], now_s) {
                t.insert(p.into(), Value::Object(r));
            }
        }
        if !t.is_empty() {
            if let Some(s) = tires.get("state").and_then(|s| s.as_str()).filter(|s| ["optimal", "check", "unsafe"].contains(s)) {
                t.insert("state".into(), json!(s));
            }
            out.insert("tires".into(), Value::Object(t));
        }
    }
    let state = one_of(&["parked", "driving"]);
    let since = move |x: &Value| x.as_f64().filter(|v| v.fract() == 0.0 && *v >= EARLIEST as f64 && *v <= (now_s + AHEAD) as f64).map(|_| x.clone());
    if let Some(r) = reading(car.get("drive"), &[("state", &state), ("since", &since)], &["state"], now_s) {
        out.insert("drive".into(), Value::Object(r));
    }
    (!out.is_empty()).then_some(out)
}

/// parseDevice: the checked info file, or None.
pub fn parse_device(text_in: &str, now_ms: f64) -> Option<Value> {
    let raw: Value = serde_json::from_str(text_in).ok()?;
    if !is_obj(Some(&raw)) || raw.get("schema").and_then(|s| s.as_f64()) != Some(1.0) {
        return None;
    }
    let now_s = (now_ms / 1000.0).floor() as i64;
    let written = raw.get("written_unix").and_then(|w| w.as_f64()).filter(|w| w.fract() == 0.0 && *w >= EARLIEST as f64 && *w <= (now_s + AHEAD) as f64)?;
    let ver = raw.get("version").and_then(|v| v.as_str()).map(|s| {
        let c: String = s.chars().map(|c| if (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)) || c == '\u{2028}' || c == '\u{2029}' { ' ' } else { c }).collect();
        util::utf16_slice(c.trim(), 64)
    });
    let bytes = |v: Option<&Value>| v.and_then(json::safe_int).filter(|x| *x >= 0);
    let mut storage = Value::Null;
    if let Some(s) = raw.get("storage").filter(|s| is_obj(Some(s))) {
        let (mut total, used, free) = (bytes(s.get("total_bytes")), bytes(s.get("used_bytes")), bytes(s.get("free_bytes")));
        if let Some(t) = total {
            if used.unwrap_or(0) > t || free.unwrap_or(0) > t {
                total = None;
            }
        }
        if total.is_some() || used.is_some() || free.is_some() {
            storage = json!({ "totalBytes": total, "usedBytes": used, "freeBytes": free });
        }
    }
    let mut drives = Vec::new();
    if let Some(Value::Array(a)) = raw.get("drives") {
        let mut seen = HashSet::new();
        for d in a.iter().take(8) {
            let Some(name) = d.get("name").and_then(|x| x.as_str()).filter(|x| ["cam", "music", "lightshow", "boombox"].contains(x)) else { continue };
            if !is_obj(Some(d)) || seen.contains(name) {
                continue;
            }
            let Some(size) = bytes(d.get("size_bytes")) else { continue };
            seen.insert(name.to_string());
            drives.push(json!({ "name": name, "sizeBytes": size }));
        }
    }
    let cpu = raw.get("cpu_temp_c").and_then(|v| v.as_f64()).filter(|v| v.is_finite() && *v >= -40.0 && *v <= 125.0).map(|v| n(round1(v)));
    let car = clean_car(raw.get("car"), now_ms);
    Some(json!({ "writtenUnix": n(written), "version": ver.filter(|v| !v.is_empty()), "storage": storage, "drives": drives, "cpuTempC": cpu, "car": car }))
}

// ---- what the car wrote (carFiles.js)
pub const CAR_FILES: &str = "car-files.tsv";
pub const CAR_FILES_MAX: u64 = 32 * 1024 * 1024;
const MAX_CLIPS: usize = 400_000;

#[derive(Debug, Clone)]
pub struct CarClip {
    pub path: String,
    pub kind: &'static str,
    pub event: Option<String>,
    pub name: String,
    pub size: f64,
    pub mtime_unix: f64,
    pub first_seen_unix: f64,
    pub last_seen_unix: f64,
}

pub fn clip_path(p: &str) -> Option<(String, &'static str, Option<String>, String)> {
    if p.is_empty() || p.encode_utf16().count() > 512 || p.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f) || p.contains('\\') || p.starts_with('/') {
        return None;
    }
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return None;
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > 4 || parts.iter().any(|x| x.is_empty() || *x == "." || *x == "..") {
        return None;
    }
    let name = parts[parts.len() - 1];
    let nb = name.as_bytes();
    let ok = nb.len() > 24 && nb.is_ascii() && super::search::ts_from(&name[..19]).as_deref() == Some(&name[..19]) && nb[19] == b'-' && name.ends_with(".mp4") && name[20..name.len() - 4].bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
    if !ok {
        return None;
    }
    let kind = match parts[0].to_lowercase().as_str() {
        "recentclips" => "RecentClips",
        "sentryclips" => "SentryClips",
        "savedclips" => "SavedClips",
        "teslatrackmode" => "TeslaTrackMode",
        _ => "Other",
    };
    let event = ((kind == "SentryClips" || kind == "SavedClips") && parts.len() >= 3).then(|| parts[parts.len() - 2].to_string());
    Some((p.to_string(), kind, event, name.to_string()))
}

#[derive(Debug, Clone, Default)]
pub struct CarFiles {
    pub clips: indexmap::IndexMap<String, CarClip>,
    pub lines: usize,
    pub bad: usize,
    pub first_seen_unix: Option<f64>,
    pub last_seen_unix: Option<f64>,
}

pub fn parse_car_files(s: &str) -> CarFiles {
    const COLUMNS: [&str; 4] = ["first_seen_unix", "path", "size", "mtime_unix"];
    let mut out = CarFiles::default();
    let mut order = [0usize, 1, 2, 3];
    let unix_of = |s: &str| -> Option<f64> {
        if s.is_empty() || s.len() > 12 || !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let v: f64 = s.parse().ok()?;
        (1262304000.0..=4102444800.0).contains(&v).then_some(v)
    };
    let digits = |s: &str, max: usize| -> Option<f64> { (!s.is_empty() && s.len() <= max && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.parse().unwrap()) };
    for line in s.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.trim().is_empty() {
            continue;
        }
        if let Some(h) = line.strip_prefix('#') {
            let names: Vec<String> = h.trim().split('\t').map(|x| x.trim().to_lowercase()).collect();
            if names.len() == 4 && COLUMNS.iter().all(|c| names.iter().any(|x| x == c)) {
                for (i, c) in COLUMNS.iter().enumerate() {
                    order[i] = names.iter().position(|x| x == c).unwrap();
                }
            }
            continue;
        }
        out.lines += 1;
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 4 {
            out.bad += 1;
            continue;
        }
        let (seen, clip, size, mtime) = (unix_of(f[order[0]]), clip_path(f[order[1]]), digits(f[order[2]], 15), digits(f[order[3]], 12));
        let (Some(seen), Some(clip), Some(size), Some(mtime)) = (seen, clip, size, mtime) else {
            out.bad += 1;
            continue;
        };
        if let Some(had) = out.clips.get_mut(&clip.0) {
            had.size = had.size.max(size);
            had.mtime_unix = had.mtime_unix.max(mtime);
            had.first_seen_unix = had.first_seen_unix.min(seen);
            had.last_seen_unix = had.last_seen_unix.max(seen);
        } else {
            if out.clips.len() >= MAX_CLIPS {
                out.bad += 1;
                continue;
            }
            out.clips.insert(clip.0.clone(), CarClip { path: clip.0, kind: clip.1, event: clip.2, name: clip.3, size, mtime_unix: mtime, first_seen_unix: seen, last_seen_unix: seen });
        }
        out.first_seen_unix = Some(out.first_seen_unix.map_or(seen, |x| x.min(seen)));
        out.last_seen_unix = Some(out.last_seen_unix.map_or(seen, |x| x.max(seen)));
    }
    out
}

/// dailyCounts: the Pi's daily counts from the list.
pub fn daily_counts<'a>(entries: impl Iterator<Item = &'a CarClip>) -> Map<String, Value> {
    let mut out: indexmap::IndexMap<String, [usize; 4]> = indexmap::IndexMap::new();
    let mut minutes: HashMap<String, HashSet<String>> = HashMap::new();
    let mut events: HashMap<(String, &str), HashSet<String>> = HashMap::new();
    for c in entries {
        let day = c.name[..10].to_string();
        let d = out.entry(day.clone()).or_insert([0; 4]);
        if c.kind == "RecentClips" {
            d[0] += 1;
            minutes.entry(day.clone()).or_default().insert(c.name[..16].to_string());
        } else if let Some(e) = &c.event {
            if c.kind == "SentryClips" || c.kind == "SavedClips" {
                events.entry((day.clone(), c.kind)).or_default().insert(e.clone());
            }
        }
    }
    for (day, set) in minutes {
        out.get_mut(&day).unwrap()[1] = set.len();
    }
    for ((day, kind), set) in events {
        out.get_mut(&day).unwrap()[if kind == "SentryClips" { 2 } else { 3 }] = set.len();
    }
    out.into_iter().map(|(k, d)| (k, json!({ "recentFiles": d[0], "minutes": d[1], "sentryEvents": d[2], "savedEvents": d[3] }))).collect()
}

// ---- the service
#[derive(Clone)]
struct Read {
    file: Option<PathBuf>,
    size: Option<u64>,
    mtime: Option<f64>,
    status: Option<Status>,
    error: Option<String>,
    read_at: f64,
}

#[derive(Clone)]
pub struct Device {
    pub file: PathBuf,
    pub size: u64,
    pub mtime: f64,
    pub info: Option<Value>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct CarFilesRead {
    pub file: PathBuf,
    pub size: u64,
    pub mtime: f64,
    pub list: Option<Arc<CarFiles>>,
    pub error: Option<String>,
}

pub struct SentryUsb {
    ctx: Arc<dyn CanCtx>,
    pub now: Box<dyn Fn() -> f64 + Send + Sync>,
    cache: Mutex<HashMap<String, Read>>,
    devices: Mutex<HashMap<String, Option<Device>>>,
    car_files: Mutex<HashMap<String, Option<CarFilesRead>>>,
    /// per car, each with its own lock: a slow share holds up only its own car
    arrived: Mutex<HashMap<String, Arc<Mutex<Arrived>>>>,
    /// per car: (transfer key, (when, bytes on the share) counts of the last RATE_WINDOW_MS)
    speeds: Mutex<HashMap<String, (String, std::collections::VecDeque<(f64, u64)>)>>,
    pub on_change: Box<dyn Fn(&str) + Send + Sync>,
}

impl SentryUsb {
    pub fn new(ctx: Arc<dyn CanCtx>) -> SentryUsb {
        SentryUsb { ctx, now: Box::new(util::now_ms), cache: Mutex::new(HashMap::new()), devices: Mutex::new(HashMap::new()), car_files: Mutex::new(HashMap::new()), arrived: Mutex::new(HashMap::new()), speeds: Mutex::new(HashMap::new()), on_change: Box::new(|_| {}) }
    }

    fn files_of(v: &Car) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        if let Some(s) = &v.studio_root {
            out.push(s.join(DIR).join(FILE));
        }
        if let Some(r) = &v.root {
            let f = r.join(DIR).join(FILE);
            if !out.contains(&f) {
                out.push(f);
            }
        }
        out
    }

    fn read_device(&self, vid: &str, dirs: &[PathBuf]) -> Option<Device> {
        let before = self.devices.lock().unwrap().get(vid).cloned().flatten();
        for dir in dirs {
            let file = dir.join(DEVICE_FILE);
            let Ok(st) = std::fs::metadata(&file) else { continue };
            if !st.is_file() {
                continue;
            }
            if let Some(b) = &before {
                if b.file == file && b.size == st.len() && b.mtime == mtime_ms(&st) {
                    return Some(b.clone());
                }
            }
            let (mut info, mut error) = (None, None);
            if st.len() > DEVICE_MAX {
                error = Some("too large".into());
            } else {
                match std::fs::read_to_string(&file) {
                    Ok(t) => {
                        info = parse_device(&t, (self.now)());
                        if info.is_none() {
                            error = Some("not a schema 1 info file".into());
                        }
                    }
                    // (there, but the share did not give it: what was read last stays)
                    Err(_) if before.is_some() => return before,
                    Err(_) => error = Some("unreadable".into()),
                }
            }
            return Some(Device { file, size: st.len(), mtime: mtime_ms(&st), info, error });
        }
        None
    }

    fn read_car_files(&self, dir: &Path, before: Option<&CarFilesRead>) -> Option<CarFilesRead> {
        let file = dir.join(CAR_FILES);
        let st = std::fs::metadata(&file).ok()?;
        if !st.is_file() {
            return None;
        }
        if let Some(b) = before.filter(|b| b.file == file && b.size == st.len() && b.mtime == mtime_ms(&st)) {
            return Some(b.clone());
        }
        let (mut list, mut error) = (None, None);
        if st.len() > CAR_FILES_MAX {
            error = Some("too large".into());
        } else {
            match std::fs::read(&file) {
                Ok(b) if b.len() as u64 > CAR_FILES_MAX => error = Some("too large".into()),
                Ok(b) => list = Some(Arc::new(parse_car_files(&String::from_utf8_lossy(&b)))),
                Err(_) if before.is_some() => return before.cloned(),
                Err(_) => error = Some("unreadable".into()),
            }
        }
        Some(CarFilesRead { file, size: st.len(), mtime: mtime_ms(&st), list, error })
    }

    /// refresh(vid): the status file read again when it changed; the car files and the info file beside it.
    pub fn refresh(&self, vid: &str) -> Option<Status> {
        let Some(v) = self.ctx.vehicle(vid) else {
            self.cache.lock().unwrap().remove(vid);
            return None;
        };
        let before = self.cache.lock().unwrap().get(vid).cloned();
        let now = (self.now)();
        let mut found: Option<(PathBuf, std::fs::Metadata)> = None;
        let away = before.is_some() && !self.ctx.share_healthy(vid);
        let mut no_answer = false;
        for f in Self::files_of(&v) {
            if away {
                break;
            }
            match std::fs::metadata(&f) {
                Ok(st) if st.is_file() => {
                    found = Some((f, st));
                    break;
                }
                Ok(_) => {}
                // (no answer is not the same as no file)
                Err(e) => no_answer |= !matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR) | Some(libc::EACCES)),
            }
        }
        let down = away || (no_answer && found.is_none());
        // (the share is down: what was read last stays, the car files and the info file too)
        if let Some(b) = before.as_ref().filter(|_| down) {
            if let Some(c) = self.cache.lock().unwrap().get_mut(vid) {
                c.read_at = now;
            }
            return b.status.clone();
        }
        let next = match &found {
            None => Read { file: None, size: None, mtime: None, status: None, error: None, read_at: now },
            Some((f, st)) => match before.as_ref().filter(|b| b.file.as_ref() == Some(f) && b.size == Some(st.len()) && b.mtime == Some(mtime_ms(st))) {
                Some(b) => Read { read_at: now, ..b.clone() },
                None => {
                    let (mut status, mut error) = (None, None);
                    let mut last = None;
                    if st.len() > MAX_BYTES {
                        error = Some("too large".into());
                    } else {
                        match std::fs::read_to_string(f) {
                            Ok(t) => {
                                status = parse_status(&t);
                                if status.is_none() {
                                    error = Some("not a schema 1 status file".into());
                                }
                            }
                            // (there, but the share did not give it: what was read last stays, and
                            // it is read again at the next look)
                            Err(_) => match before.as_ref().filter(|b| b.status.is_some()) {
                                Some(b) => last = Some(Read { read_at: now, ..b.clone() }),
                                None => error = Some("unreadable".into()),
                            },
                        }
                    }
                    last.unwrap_or(Read { file: Some(f.clone()), size: Some(st.len()), mtime: Some(mtime_ms(st)), status, error, read_at: now })
                }
            },
        };
        self.cache.lock().unwrap().insert(vid.to_string(), next.clone());
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some((f, _)) = &found {
            dirs.push(f.parent().unwrap().to_path_buf());
        }
        for f in Self::files_of(&v) {
            let d = f.parent().unwrap().to_path_buf();
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
        let cf_before = self.car_files.lock().unwrap().get(vid).cloned().flatten();
        let mut cf = None;
        for d in &dirs {
            cf = self.read_car_files(d, cf_before.as_ref());
            if cf.is_some() {
                break;
            }
        }
        self.car_files.lock().unwrap().insert(vid.to_string(), cf);
        let dev = self.read_device(vid, &dirs);
        self.devices.lock().unwrap().insert(vid.to_string(), dev);
        let was = before.as_ref().and_then(|b| b.status.as_ref()).map(|s| json::stringify(&s.to_json()));
        let is = next.status.as_ref().map(|s| json::stringify(&s.to_json()));
        // (the info file and the list of car files are rewritten every few minutes, and no list of
        // footage comes from them: the pages that show them ask for themselves)
        if was != is {
            (self.on_change)(vid);
        }
        next.status
    }

    /// fresh(vid): looked at again when the last look is older than a second (transferring) or 5 s.
    pub fn fresh(&self, vid: &str) {
        let c = self.cache.lock().unwrap().get(vid).cloned();
        let age = c.as_ref().map_or(f64::INFINITY, |c| (self.now)() - c.read_at);
        let wait = if c.as_ref().and_then(|c| c.status.as_ref()).is_some_and(|s| s.state == "transferring") { ARRIVED_MS } else { IDLE_LOOK_MS };
        if age >= wait {
            self.refresh(vid);
        }
    }

    pub fn get(&self, vid: &str) -> Option<Status> {
        self.cache.lock().unwrap().get(vid).and_then(|c| c.status.clone())
    }

    pub fn api(&self, vid: &str) -> Value {
        let c = self.cache.lock().unwrap().get(vid).cloned();
        let zone = self.ctx.vehicle(vid).map(|v| v.timezone).unwrap_or_default();
        api_view(c.as_ref().and_then(|c| c.status.as_ref()), (self.now)(), zone_or_utc(&zone), c.as_ref().map(|c| c.read_at), c.as_ref().and_then(|c| c.error.as_deref()))
    }

    /// device(vid): { present, error, info, readAt } or None.
    pub fn device(&self, vid: &str) -> Option<Value> {
        let d = self.devices.lock().unwrap().get(vid).cloned().flatten()?;
        let read_at = self.cache.lock().unwrap().get(vid).map(|c| c.read_at);
        Some(json!({ "present": true, "error": d.error, "info": d.info, "readAt": read_at.map(n) }))
    }

    pub fn car_files(&self, vid: &str) -> Option<CarFilesRead> {
        self.car_files.lock().unwrap().get(vid).cloned().flatten()
    }

    pub fn now(&self, vid: &str) -> Now {
        interpret(self.get(vid).as_ref(), (self.now)())
    }

    /// arrived(vid): while a transfer runs, the clips of its range on the share already.
    pub fn arrived(&self, vid: &str) -> Value {
        let c = self.cache.lock().unwrap().get(vid).cloned();
        let nw = interpret(c.as_ref().and_then(|c| c.status.as_ref()), (self.now)());
        let (Some(range), Some(file)) = (nw.range.clone().filter(|_| nw.transferring), c.as_ref().and_then(|c| c.file.clone())) else { return Value::Null };
        let root = file.parent().and_then(|p| p.parent()).unwrap().to_path_buf();
        let key = format!("{}|{}|{}", root.display(), range.0, range.1);
        let healthy = self.ctx.share_healthy(vid);
        let own = self.arrived.lock().unwrap().entry(vid.to_string()).or_insert_with(|| Arc::new(Mutex::new(Arrived::new(key.clone())))).clone();
        let mut held = own.lock().unwrap();
        let a = &mut *held;
        if a.key != key {
            *a = Arrived::new(key.clone());
        }
        if let Some(last) = a.last.as_ref().filter(|_| (self.now)() - a.at < ARRIVED_MS) {
            return last.clone();
        }
        // (the share is down: the last count, never none arrived)
        if !healthy {
            return a.last.clone().unwrap_or(Value::Null);
        }
        let stamp = |s: &str| s.chars().take(19).collect::<String>();
        let (first, last) = (stamp(&range.0), stamp(&range.1));
        let looked = (self.now)();
        let mut clips: Vec<PathBuf> = Vec::new();
        let mut used: HashSet<PathBuf> = HashSet::new();
        for top in ["RecentClips", "SentryClips", "SavedClips", "TeslaTrackMode"] {
            let dir = root.join(top);
            let Some(f) = a.folder(&dir, true, looked, &first, &last) else { continue };
            clips.extend(f.clips.iter().map(|n| dir.join(n)));
            let subs: Vec<PathBuf> = f.folders.iter().map(|n| dir.join(n)).collect();
            used.insert(dir);
            for sub in subs {
                if let Some(f) = a.folder(&sub, false, looked, &first, &last) {
                    clips.extend(f.clips.iter().map(|n| sub.join(n)));
                }
                used.insert(sub);
            }
        }
        a.folders.retain(|k, _| used.contains(k));
        let started = c.as_ref().and_then(|c| c.status.as_ref()).and_then(|s| s.transfer.as_ref()).and_then(|t| t.started_unix).map(|s| s as f64 * 1000.0);
        let (mut files, mut bytes, mut since, mut newest) = (0u64, 0u64, 0u64, 0f64);
        let mut seen = HashSet::new();
        for f in clips {
            let clip = match a.clips.get(&f) {
                Some(c) if c.looked - c.at >= CLIP_SETTLED_MS => *c,
                _ => match std::fs::metadata(&f) {
                    Ok(st) if st.is_file() => {
                        let c = Clip { size: st.len(), at: crate::scanner::ms_of(st.ctime(), st.ctime_nsec()), looked };
                        a.clips.insert(f.clone(), c);
                        c
                    }
                    _ => continue,
                },
            };
            seen.insert(f);
            files += 1;
            bytes += clip.size;
            if started.is_some_and(|s| clip.at >= s) {
                since += clip.size;
                newest = newest.max(clip.at);
            }
        }
        a.clips.retain(|k, _| seen.contains(k));
        let now = (self.now)();
        let speed = {
            let mut sp = self.speeds.lock().unwrap();
            let s = sp.entry(vid.to_string()).or_insert_with(|| (key.clone(), Default::default()));
            if s.0 != key {
                *s = (key.clone(), Default::default());
            }
            s.1.push_back((now, bytes));
            while s.1.front().is_some_and(|(t, _)| now - t > RATE_WINDOW_MS) {
                s.1.pop_front();
            }
            started.and_then(|s| average_speed(s, newest, now, since)).or_else(|| speed_of(s.1.make_contiguous()))
        };
        let r = json!({ "files": files, "bytes": bytes, "countedAt": n(now), "bytesPerSecond": speed.map_or(Value::Null, n) });
        a.at = (self.now)();
        a.last = Some(r.clone());
        r
    }

    /// poll(): every minute, every car whose share is reachable: a Pi that was idle and has
    /// started a transfer since is seen within the minute (a look is a stat; the status file is
    /// read again only when it changed), so its clips are held while they are copied.
    pub fn poll(&self) {
        for v in self.ctx.vehicles() {
            if !self.ctx.share_healthy(&v.id) {
                continue;
            }
            self.refresh(&v.id);
        }
    }

    pub fn forget(&self, vid: &str) {
        self.speeds.lock().unwrap().remove(vid);
        self.cache.lock().unwrap().remove(vid);
        self.arrived.lock().unwrap().remove(vid);
        self.car_files.lock().unwrap().remove(vid);
        self.devices.lock().unwrap().remove(vid);
    }
}

#[cfg(test)]
mod poll_tests {
    use super::*;
    use std::path::Path;

    pub(super) struct OneCar {
        pub root: PathBuf,
        pub healthy: std::sync::atomic::AtomicBool,
    }
    impl CanCtx for OneCar {
        fn data_dir(&self) -> PathBuf {
            self.root.clone()
        }
        fn setting(&self, _: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn set_setting(&self, _: &str, _: Value) -> Result<(), String> {
            Ok(())
        }
        fn vehicles(&self) -> Vec<Car> {
            vec![Car { id: "car1".into(), name: "Car".into(), timezone: String::new(), root: Some(self.root.clone()), studio_root: None, car: None }]
        }
        fn scan_of(&self, _: &str) -> Option<super::super::ctx::Scan> {
            None
        }
        fn rescan(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn share_healthy(&self, _: &str) -> bool {
            self.healthy.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn announce(&self, _: &str) {}
        fn audit(&self, _: &str, _: &str) {}
    }

    pub(super) fn write_state(root: &Path, state: &str) {
        std::fs::create_dir_all(root.join(DIR)).unwrap();
        // a different length each time, so the change is seen whatever the clock's resolution
        let pad = if state == "idle" { "" } else { "     " };
        std::fs::write(root.join(DIR).join(FILE), format!("{{\"schema\":1,\"state\":\"{state}\"{pad}}}")).unwrap();
    }

    // the first look at a transfer that has run for ten minutes has a speed already, made only of
    // the clips that arrived since it started
    #[test]
    fn the_first_look_at_a_running_transfer_has_its_average_speed() {
        let root = std::env::temp_dir().join(format!("sentry-usb-average-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let clips = root.join("RecentClips");
        std::fs::create_dir_all(&clips).unwrap();
        std::fs::create_dir_all(root.join(DIR)).unwrap();
        std::fs::write(clips.join("2026-12-13_10-53-00-front.mp4"), vec![0u8; 9000]).unwrap();
        let before = util::now_ms();
        // (the start is a whole second: the clips of the transfer come after one)
        let start = (before / 1000.0).floor() as i64 + 1;
        while util::now_ms() < start as f64 * 1000.0 + 50.0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::fs::write(clips.join("2026-12-13_10-54-00-front.mp4"), vec![0u8; 6000]).unwrap();
        std::fs::write(
            root.join(DIR).join(FILE),
            json!({ "schema": 1, "state": "transferring", "written_unix": start, "archive": { "result": "in_progress", "started_unix": start },
                "transfer": { "started_unix": start, "files": 4, "bytes": 30000, "first_clip": "RecentClips/2026-12-13_10-53-00-front.mp4",
                    "last_clip": "RecentClips/2026-12-13_10-56-00-front.mp4", "expected_finish_unix": start + 9000, "give_up_unix": start + 20000 } }).to_string(),
        )
        .unwrap();
        let mut usb = SentryUsb::new(Arc::new(OneCar { root: root.clone(), healthy: std::sync::atomic::AtomicBool::new(true) }));
        let now = start as f64 * 1000.0 + 600_000.0;
        usb.now = Box::new(move || now);
        usb.fresh("car1");
        let a = usb.arrived("car1");
        assert_eq!((a["files"].as_f64(), a["bytes"].as_f64()), (Some(2.0), Some(15000.0)), "{a}");
        assert_eq!(a["bytesPerSecond"].as_f64(), Some(10.0), "{a}");
        // a clip that was still growing when first seen is counted at its full size, however long
        // until the next look
        let seen = util::now_ms();
        let mut usb = SentryUsb::new(Arc::new(OneCar { root: root.clone(), healthy: std::sync::atomic::AtomicBool::new(true) }));
        usb.now = Box::new(move || seen);
        usb.fresh("car1");
        assert_eq!(usb.arrived("car1")["bytes"].as_f64(), Some(15000.0));
        std::fs::write(clips.join("2026-12-13_10-54-00-front.mp4"), vec![0u8; 8000]).unwrap();
        usb.now = Box::new(move || seen + 120_000.0);
        assert_eq!(usb.arrived("car1")["bytes"].as_f64(), Some(17000.0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_look_at_a_running_transfer_lists_only_the_folders_that_changed() {
        let root = std::env::temp_dir().join(format!("sentry-usb-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (recent, one, two) = (root.join("RecentClips"), root.join("SentryClips/2026-12-13_10-55-00"), root.join("SentryClips/2026-12-13_10-56-00"));
        for d in [&recent, &one, &two, &root.join("SentryClips/2026-12-01_10-00-00"), &root.join(DIR)] {
            std::fs::create_dir_all(d).unwrap();
        }
        let put = |dir: &Path, minute: u32| std::fs::write(dir.join(format!("2026-12-13_10-{minute}-00-front.mp4")), vec![0u8; 1000]).unwrap();
        put(&recent, 53);
        put(&one, 54);
        put(&two, 55);
        put(&recent, 10); // before the range
        let start = (util::now_ms() / 1000.0).floor();
        let status = |last: u32| {
            let start = start as i64;
            json!({ "schema": 1, "state": "transferring", "written_unix": start, "archive": { "result": "in_progress", "started_unix": start },
                "transfer": { "started_unix": start, "files": 9, "bytes": 30000, "first_clip": "RecentClips/2026-12-13_10-53-00-front.mp4",
                    "last_clip": format!("RecentClips/2026-12-13_10-{last}-00-front.mp4"), "expected_finish_unix": start + 9000, "give_up_unix": start + 20000 } }).to_string()
        };
        std::fs::write(root.join(DIR).join(FILE), status(58)).unwrap();
        let clock = Arc::new(Mutex::new(start * 1000.0));
        let mut usb = SentryUsb::new(Arc::new(OneCar { root: root.clone(), healthy: true.into() }));
        let c = clock.clone();
        usb.now = Box::new(move || *c.lock().unwrap());
        usb.fresh("car1");
        // (the clips counted, the folders listed) at this many seconds
        let look = |s: f64| {
            *clock.lock().unwrap() = (start + s) * 1000.0;
            let files = usb.arrived("car1")["files"].as_f64().unwrap() as u32;
            let own = usb.arrived.lock().unwrap()["car1"].clone();
            let lists = std::mem::take(&mut own.lock().unwrap().lists);
            (files, lists)
        };
        // (a change right after the last one still gives the folder another time)
        let tick = || std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(look(0.0), (3, 4), "the folder of another day is not looked at");
        assert_eq!(look(5.0), (3, 4), "just seen: listed at each look");
        assert_eq!(look(121.0), (3, 4));
        assert_eq!(look(125.0), (3, 0), "nothing changed");
        tick();
        put(&one, 56);
        assert_eq!(look(130.0), (4, 1), "only the folder with the new clip");
        tick();
        std::fs::remove_file(two.join("2026-12-13_10-55-00-front.mp4")).unwrap();
        assert_eq!(look(135.0), (3, 2));
        // a share that does not give the folder another time: seen within the minute
        let was = std::fs::metadata(&recent).unwrap().modified().unwrap();
        put(&recent, 57);
        std::fs::File::open(&recent).unwrap().set_modified(was).unwrap();
        assert_eq!(look(140.0), (3, 2));
        assert_eq!(look(182.0), (4, 4));
        // another transfer starts anew
        std::fs::write(root.join(DIR).join(FILE), format!("{} ", status(56))).unwrap();
        usb.refresh("car1");
        assert_eq!(look(190.0), (3, 4));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_the_archive_status_makes_the_pages_load_their_lists_again() {
        let root = std::env::temp_dir().join(format!("sentry-usb-told-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_state(&root, "idle");
        let info = |version: &str| {
            let at = (util::now_ms() / 1000.0).floor() as i64;
            std::fs::write(root.join(DIR).join(DEVICE_FILE), json!({ "schema": 1, "written_unix": at, "version": version }).to_string()).unwrap();
        };
        let files = |lines: usize| {
            let line = "1762800000\tRecentClips/2026-11-10_12-00-00-front.mp4\t30000000\t1762790000\n";
            std::fs::write(root.join(DIR).join(CAR_FILES), format!("# first_seen_unix\tpath\tsize\tmtime_unix\n{}", line.repeat(lines))).unwrap();
        };
        info("one");
        files(1);
        let mut usb = SentryUsb::new(Arc::new(OneCar { root: root.clone(), healthy: true.into() }));
        let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let t = told.clone();
        usb.on_change = Box::new(move |_| {
            t.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let told = || told.load(std::sync::atomic::Ordering::SeqCst);
        usb.refresh("car1");
        assert_eq!(told(), 1);
        let size = usb.car_files("car1").unwrap().size;
        // both written again with something new: read, and nobody is told
        info("another");
        files(2);
        usb.refresh("car1");
        assert_eq!(usb.device("car1").unwrap()["info"]["version"], "another");
        assert!(usb.car_files("car1").unwrap().size > size);
        assert_eq!(told(), 1);
        write_state(&root, "transferring");
        usb.refresh("car1");
        assert_eq!(told(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_minute_poll_sees_a_transfer_that_started_after_an_idle_read() {
        let root = std::env::temp_dir().join(format!("sentry-usb-poll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_state(&root, "idle");
        let ctx = Arc::new(OneCar { root: root.clone(), healthy: true.into() });
        let usb = SentryUsb::new(ctx.clone());
        usb.poll();
        assert_eq!(usb.get("car1").map(|s| s.state), Some("idle"));
        write_state(&root, "transferring");
        // a share that is not answering is left alone
        ctx.healthy.store(false, std::sync::atomic::Ordering::SeqCst);
        usb.poll();
        assert_eq!(usb.get("car1").map(|s| s.state), Some("idle"));
        ctx.healthy.store(true, std::sync::atomic::Ordering::SeqCst);
        usb.poll();
        assert_eq!(usb.get("car1").map(|s| s.state), Some("transferring"));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod down_tests {
    use super::poll_tests::{write_state, OneCar};
    use super::*;

    #[test]
    fn what_was_read_last_stays_when_the_files_are_there_but_cannot_be_read() {
        let root = std::env::temp_dir().join(format!("sentry-usb-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_state(&root, "idle");
        let usb = SentryUsb::new(Arc::new(OneCar { root: root.clone(), healthy: true.into() }));
        usb.refresh("car1");
        // (not text: the read of it fails, as one the share breaks off does)
        std::fs::write(root.join(DIR).join(FILE), [0xff, 0xfe, 0xfd]).unwrap();
        assert_eq!(usb.refresh("car1").map(|s| s.state), Some("idle"));
        assert_eq!(usb.api("car1")["present"], true);
        write_state(&root, "transferring");
        assert_eq!(usb.refresh("car1").map(|s| s.state), Some("transferring"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn what_was_read_last_stays_while_the_share_is_down() {
        let root = std::env::temp_dir().join(format!("sentry-usb-down-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_state(&root, "idle");
        std::fs::write(root.join(DIR).join(DEVICE_FILE), "{}").unwrap();
        std::fs::write(root.join(DIR).join(CAR_FILES), "# first_seen_unix\tpath\tsize\tmtime_unix\n").unwrap();
        let ctx = Arc::new(OneCar { root: root.clone(), healthy: true.into() });
        let usb = SentryUsb::new(ctx.clone());
        usb.refresh("car1");
        let there = || (usb.get("car1").is_some(), usb.device("car1").is_some(), usb.car_files("car1").is_some());
        assert_eq!(there(), (true, true, true));
        // unmounted: an empty folder is there instead
        std::fs::remove_dir_all(root.join(DIR)).unwrap();
        ctx.healthy.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(usb.refresh("car1").is_some());
        assert_eq!(there(), (true, true, true));
        // back, and the files are really gone
        ctx.healthy.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(usb.refresh("car1").is_none());
        assert_eq!(there(), (false, false, false));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod speed_tests {
    use super::{average_speed, speed_of};

    #[test]
    fn the_average_speed_counts_from_the_start_of_the_transfer() {
        let start = 1_000_000.0;
        // the first minute, and a transfer nothing has arrived of yet: none
        assert_eq!(average_speed(start, start + 58_000.0, start + 59_000.0, 5_000_000), None);
        assert_eq!(average_speed(start, 0.0, start + 120_000.0, 0), None);
        // a start in the future (the Pi's clock is ahead): none
        assert_eq!(average_speed(start, start, start - 60_000.0, 5_000_000), None);
        // nothing new for over ten minutes: none; a shorter pause only slows the average
        assert_eq!(average_speed(start, start + 100_000.0, start + 701_000.0, 5_000_000), None);
        assert_eq!(average_speed(start, start + 100_000.0, start + 500_000.0, 5_000_000), Some(10_000.0));
        assert_eq!(average_speed(start, start + 99_000.0, start + 100_000.0, 500_000_000), Some(5_000_000.0));
    }

    #[test]
    fn the_speed_is_measured_over_the_counts_kept_and_dropped_when_it_stalls() {
        let mb = 1_000_000u64;
        // under a minute of counts: no speed yet (the Pi's guess stands)
        assert_eq!(speed_of(&[(0.0, 0), (30_000.0, 10 * mb)]), None);
        // 120 MB in two minutes: 1 MB a second
        let s = speed_of(&[(0.0, 0), (60_000.0, 60 * mb), (120_000.0, 120 * mb)]).unwrap();
        assert!((s - 1_000_000.0).abs() < 1.0, "{s}");
        // clips already there before the transfer do not count: only what arrived since
        let s = speed_of(&[(0.0, 900 * mb), (60_000.0, 930 * mb)]).unwrap();
        assert!((s - 500_000.0).abs() < 1.0, "{s}");
        // nothing new for two minutes: stalled, no speed
        assert_eq!(speed_of(&[(0.0, 0), (60_000.0, 60 * mb), (180_000.0, 60 * mb)]), None);
        assert_eq!(speed_of(&[(0.0, 5 * mb), (90_000.0, 5 * mb)]), None);
    }
}
