//! The first slice's routes, field for field as server/index.js answers
//! them: a vehicle's days, its recordings, one recording and its thumbnail,
//! and /api/media (src/wire puts them in core's router). Also the
//! percent-decoding every area uses.

use crate::app::{App, Vehicle};
use crate::inventory::{self, num, Recording};
use crate::media;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Response, StatusCode};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Res = Response<Body>;

pub fn json_response(status: StatusCode, v: &Value) -> Res {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::from(v.to_string()))
        .unwrap()
}

/// json_response of JSON already written out.
fn json_text_response(status: StatusCode, text: Vec<u8>) -> Res {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::from(text))
        .unwrap()
}

fn error(status: StatusCode, msg: &str) -> Res {
    json_response(status, &json!({ "error": msg }))
}

fn ok(v: Value) -> Res {
    json_response(StatusCode::OK, &v)
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

/// Percent-decoding. `query`: as URLSearchParams (+ is a space, a bad escape stays as it is,
/// bad UTF-8 is replaced); else as decodeURIComponent (either is refused).
pub fn decode(s: &str, query: bool) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                if i + 2 < b.len() {
                    if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                        out.push(h * 16 + l);
                        i += 3;
                        continue;
                    }
                }
                if !query {
                    return None;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' if query => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    if query { Some(String::from_utf8_lossy(&out).into_owned()) } else { String::from_utf8(out).ok() }
}

/// JavaScript's Number(string): NaN as None.
fn js_number(s: Option<&String>) -> Option<f64> {
    let t = s.map_or("", |s| s.trim());
    if t.is_empty() {
        return Some(0.0);
    }
    match t {
        "Infinity" | "+Infinity" => return Some(f64::INFINITY),
        "-Infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    for (p, r) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(d) = t.strip_prefix(p) {
            return u64::from_str_radix(d, r).ok().map(|n| n as f64);
        }
    }
    if !t.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    t.parse::<f64>().ok()
}

/// list.slice(start, end) with JavaScript's conversions (start, end >= 0 here).
fn slice<T: Clone>(list: &[T], start: f64, end: f64) -> Vec<T> {
    let clamp = |x: f64| if x.is_nan() { 0 } else { x.trunc().clamp(0.0, list.len() as f64) as usize };
    let (s, e) = (clamp(start), clamp(end));
    if s >= e { Vec::new() } else { list[s..e].to_vec() }
}

fn valid_day(s: Option<&String>) -> Option<&str> {
    s.map(String::as_str).filter(|d| crate::footage::is_day_shape(d))
}

/// index.js filtered: category, then date, else from / to.
fn filtered<'a>(recs: &'a [Recording], q: &HashMap<String, String>) -> Vec<&'a Recording> {
    let mut list: Vec<&Recording> = recs.iter().collect();
    if let Some(c) = q.get("category").filter(|c| !c.is_empty() && *c != "all") {
        list.retain(|r| r.category == c);
    }
    if let Some(d) = q.get("date").filter(|d| !d.is_empty()) {
        list.retain(|r| &r.day == d);
    } else {
        if let Some(f) = valid_day(q.get("from")) {
            list.retain(|r| r.day.as_str() >= f);
        }
        if let Some(t) = valid_day(q.get("to")) {
            list.retain(|r| r.day.as_str() <= t);
        }
    }
    if q.get("protected").is_some_and(|p| p == "1") {
        list.retain(|r| r.protected);
    }
    list
}

/// filtered, and with protected=nostar only the protected ones no star marks.
fn asked<'a>(app: &App, v: &Vehicle, recs: &'a [Recording], q: &HashMap<String, String>) -> Result<Vec<&'a Recording>, String> {
    let list = filtered(recs, q);
    if q.get("protected").is_some_and(|p| p == "nostar") {
        return crate::footage::stars::without_a_star(app, &v.id, list).map_err(|e| e.to_string());
    }
    Ok(list)
}

fn paging(q: &HashMap<String, String>, max: f64, default: f64) -> (f64, f64) {
    let or = |x: Option<f64>, d: f64| x.filter(|v| !v.is_nan() && *v != 0.0).unwrap_or(d);
    let offset = or(js_number(q.get("offset")), 0.0).max(0.0);
    let limit = or(js_number(q.get("limit")), default).max(1.0).min(max);
    (offset, limit)
}

fn dates(recs: &[Recording]) -> Vec<String> {
    let mut d: Vec<String> = recs.iter().map(|r| r.day.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    d.reverse();
    d
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// path.join(root, rel)
fn join(root: &Path, rel: &str) -> String {
    if rel == "." || rel.is_empty() {
        return path_str(root);
    }
    path_str(&root.join(rel))
}

/// What a page needs could not be read (manager.db): logged as "METHOD path: error", answered 500.
fn failed(app: &App, what: &str, e: &str) -> Res {
    app.core.log("server", crate::footage::ctx::Level::Error, &format!("{what}: {e}"));
    error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
}

fn state_fields(st: Option<&crate::app::VehicleState>, out: &mut Map<String, Value>) {
    out.insert("scannedAt".into(), st.and_then(|s| s.scanned_at).filter(|t| *t != 0.0).map_or(Value::Null, num));
    out.insert("scanning".into(), json!(st.is_some_and(|s| s.scanning)));
    out.insert("error".into(), json!(st.and_then(|s| s.last_error.clone())));
}

/// The recordings asked for but for the day: with those that began earlier and run into it, whose
/// minutes after midnight are that day's.
fn of_any_day<'a>(app: &App, v: &Vehicle, recs: &'a [Recording], q: &HashMap<String, String>) -> Result<Vec<&'a Recording>, String> {
    let mut other = q.clone();
    for k in ["date", "from", "to"] {
        other.remove(k);
    }
    asked(app, v, recs, &other)
}

/// One page of day summaries (newest day first) with how many days and recordings there are in
/// all. Only the page's days are summed up: a day's summary is of its own recordings, its minutes
/// of those of `every` (of_any_day) too.
fn day_page(list: &[&Recording], every: &[&Recording], codecs: &inventory::Codecs, late: inventory::LateOf, start: f64, end: f64) -> (Vec<Map<String, Value>>, usize, usize) {
    let days: Vec<&str> = list.iter().map(|r| r.day.as_str()).collect::<std::collections::BTreeSet<_>>().into_iter().rev().collect();
    let page: std::collections::HashSet<&str> = slice(&days, start, end).into_iter().collect();
    let on_page: Vec<&Recording> = list.iter().copied().filter(|r| page.contains(r.day.as_str())).collect();
    let minutes = inventory::minutes_shown(every, &page, late);
    (inventory::summarize_days(&on_page, codecs, &minutes), days.len(), list.len())
}

fn days(app: &App, v: &Vehicle, q: &HashMap<String, String>) -> Res {
    let st = app.state_of(&v.id);
    let empty = Arc::new(Vec::new());
    let recs = st.as_ref().map_or(empty, |s| s.recordings.clone());
    let codecs = st.as_ref().map(|s| s.codecs.clone()).unwrap_or_default();
    let list = match asked(app, v, &recs, q) {
        Ok(l) => l,
        Err(e) => return failed(app, &format!("GET /api/vehicles/{}/days", v.id), &e),
    };
    let every = if ["date", "from", "to"].iter().any(|k| q.contains_key(*k)) { of_any_day(app, v, &recs, q) } else { Ok(list.clone()) };
    let every = match every {
        Ok(l) => l,
        Err(e) => return failed(app, &format!("GET /api/vehicles/{}/days", v.id), &e),
    };
    let lates = crate::viewer::clip_starts::lates(&v.id);
    let late = |rel: &str| lates.as_ref().and_then(|l| l.of(rel));
    let (offset, limit) = paging(q, 100.0, 30.0);
    let (mut shown, total, recordings) = day_page(&list, &every, &codecs, &late, offset, offset + limit);
    let wanted: Vec<String> = shown.iter().map(|d| d["day"].as_str().unwrap_or("").to_string()).collect();
    let idx = crate::viewer::get().map(|viewer| viewer.speed_index.progress(&v.id, &wanted)).unwrap_or_default();
    let gaps = crate::viewer::get().map(|viewer| viewer.archive.for_days(&v.id)).unwrap_or_default();
    let car_files = crate::viewer::get().map(|viewer| viewer.archive.car_files(&v.id)).unwrap_or(Value::Null);
    // how many of each day's recordings have CAN Bridge data (the green "CAN" tag)
    let has_can = match app.core.has_can(&v.id) {
        Ok(h) => h,
        Err(e) => return failed(app, &format!("GET /api/vehicles/{}/days", v.id), &e.message),
    };
    let mut can_days: HashMap<&str, u64> = HashMap::new();
    if let Some(f) = &has_can {
        for r in &list {
            if wanted.iter().any(|d| *d == r.day) && f(r) {
                *can_days.entry(r.day.as_str()).or_insert(0) += 1;
            }
        }
    }
    for d in &mut shown {
        let (clips, indexed) = idx.get(d["day"].as_str().unwrap_or("")).copied().unwrap_or((0, 0));
        d.insert("speedIndex".into(), json!({ "clips": clips, "indexed": indexed }));
        // footage that looks only partly copied to the share yet (the "Partly archived?" tag), and
        // what Sentry USB's list says the car wrote that day, beside the share's own counts
        let day = d["day"].as_str().unwrap_or("").to_string();
        d.insert("archive".into(), gaps.get(&day).cloned().unwrap_or(Value::Null));
        d.insert("carFiles".into(), car_files["days"].get(&day).cloned().unwrap_or(Value::Null));
        if has_can.is_some() {
            let n = can_days.get(d["day"].as_str().unwrap_or("")).copied().unwrap_or(0);
            d.insert("canRecordings".into(), json!(n));
        }
    }
    let mut out = Map::new();
    // Sentry USB's status file on this share (as GET /api/vehicles/:id/sentry-usb)
    out.insert("sentryUsb".into(), app.core.sentry_usb(&v.id));
    out.insert("total".into(), json!(total));
    out.insert("recordings".into(), json!(recordings));
    // (the size of every day asked for, shown or not: only when asked)
    if q.get("sum").is_some_and(|s| s == "1") {
        out.insert("bytes".into(), json!(list.iter().map(|r| r.bytes).sum::<u64>()));
    }
    out.insert("offset".into(), num(offset));
    out.insert("limit".into(), num(limit));
    state_fields(st.as_ref(), &mut out);
    out.insert("dates".into(), json!(dates(&recs)));
    out.insert("days".into(), json!(shown));
    // (days whose footage was deleted here or is in the Recycle Bin: not missing)
    match crate::footage::bin::removed_days(app, &v.id) {
        Ok(d) if !d.is_empty() => {
            out.insert("removedDays".into(), json!(d));
        }
        Ok(_) => {}
        Err(e) => return failed(app, &format!("GET /api/vehicles/{}/days", v.id), &e.message),
    }
    ok(Value::Object(out))
}

/// An event's reason, when it was read before (the day's recordings, the event map): this answer
/// reads nothing from the share.
fn known_reason(v: &Vehicle, files: &Arc<crate::scanner::FileList>, rec: &Recording) -> Value {
    let info = crate::viewer::get().and_then(|viewer| viewer.spots.known(&v.id, files, rec)).map(Value::Object);
    let info = info.or_else(|| rec.event_json().and_then(|rel| EVENT_JSON.lock().unwrap().last(&v.root.join(rel))));
    info.and_then(|i| i.get("reason").filter(|r| r.as_str().is_some_and(|s| !s.is_empty())).cloned()).unwrap_or(Value::Null)
}

/// A day by the clock: one entry an hour with footage, earliest first, for the Footage page's
/// "By hour" list and the Viewer's hour buttons. `category` and `protected` as for the recordings.
fn hours(app: &App, v: &Vehicle, q: &HashMap<String, String>) -> Res {
    let Some(day) = valid_day(q.get("date")) else { return error(StatusCode::BAD_REQUEST, "date is a day: YYYY-MM-DD.") };
    let what = || format!("GET /api/vehicles/{}/hours", v.id);
    let st = app.state_of(&v.id).unwrap_or_default();
    // (a drive past midnight is listed under its first day: its minutes of this day count here)
    let list = match of_any_day(app, v, &st.recordings, q) {
        Ok(l) => l,
        Err(e) => return failed(app, &what(), &e),
    };
    let list: Vec<&Recording> = list.into_iter().filter(|r| r.day.as_str() <= day && r.last_day.as_str() >= day).collect();
    let has_can = match app.core.has_can(&v.id) {
        Ok(h) => h,
        Err(e) => return failed(app, &what(), &e.message),
    };
    let later = crate::viewer::clock_back::later(&st.file_list, &v.timezone);
    let lates = crate::viewer::clip_starts::lates(&v.id);
    let late = |rel: &str| lates.as_ref().and_then(|l| l.of(rel));
    let rows = inventory::day_hours(&list, &st.codecs, day, &later, &late);
    // each event in the hour it happened, or the nearest of its hours with footage
    let mut marks: Vec<Vec<Value>> = vec![Vec::new(); rows.len()];
    for r in &list {
        let Some(at) = r.event_at.as_deref().filter(|at| at.len() == 19 && &at[..10] == day) else { continue };
        let (Ok(hour), Ok(minute), Ok(second)) = (at[11..13].parse::<usize>(), at[14..16].parse::<usize>(), at[17..19].parse::<usize>()) else { continue };
        let mine = rows.iter().enumerate().filter(|(_, h)| h.recs.iter().any(|(x, _)| x.id == r.id));
        let Some((i, h)) = mine.min_by_key(|(_, h)| h.hour.abs_diff(hour)) else { continue };
        let minute = if h.hour == hour { minute.min(59) } else if h.hour < hour { 59 } else { 0 };
        marks[i].push(json!({ "recording": r.id, "category": r.category, "minute": minute, "second": second, "at": at, "reason": known_reason(v, &st.file_list, r) }));
    }
    let mut seen: Vec<&Recording> = Vec::new();
    let mut shown = Vec::with_capacity(rows.len());
    for (h, mut events) in rows.iter().zip(marks) {
        events.sort_by_key(|e| e["minute"].as_u64());
        let mut by = Map::new();
        for (r, _) in &h.recs {
            let n = by.get(r.category).and_then(Value::as_u64).unwrap_or(0);
            by.insert(r.category.into(), json!(n + 1));
            if !seen.iter().any(|x| x.id == r.id) {
                seen.push(r);
            }
        }
        // (the recording with the most of the hour; the picture route takes `at`)
        let most = h.recs.iter().rev().max_by_key(|(_, n)| *n).map(|(r, _)| r);
        let mut row = json!({
            "hour": h.hour, "map": h.map, "minutes": h.minutes, "bytes": h.bytes, "clips": h.clips, "cameras": h.cameras,
            "events": events, "byCategory": by, "encoded": h.encoded.json(),
            "recordings": h.recs.iter().map(|(r, _)| r.id.as_str()).collect::<Vec<_>>(),
            "protected": h.recs.iter().filter(|(r, _)| r.protected).count(),
            "picture": most.map(|r| json!({ "recording": r.id, "at": format!("{day}_{:02}", h.hour) }))
        });
        if has_can.as_ref().is_some_and(|has| h.recs.iter().any(|(r, _)| has(r))) {
            row["can"] = json!(true);
        }
        if h.repeated {
            row["repeated"] = json!(true);
        }
        shown.push(row);
    }
    seen.sort_by(|a, b| a.start_key.cmp(&b.start_key));
    let mut out = Map::new();
    out.insert("day".into(), json!(day));
    out.insert("minutes".into(), json!(rows.iter().map(|h| h.minutes).sum::<usize>()));
    out.insert("bytes".into(), json!(rows.iter().map(|h| h.bytes).sum::<u64>()));
    out.insert("protected".into(), json!(seen.iter().filter(|r| r.protected).count()));
    state_fields(Some(&st), &mut out);
    // (the recordings the hours are of, earliest first: a Viewer loads those of the hour it plays)
    out.insert("recordings".into(), json!(seen.iter().map(|r| json!({ "id": r.id, "startKey": r.start_key, "start": r.start, "end": r.end, "day": r.day, "category": r.category })).collect::<Vec<_>>()));
    out.insert("hours".into(), json!(shown));
    ok(Value::Object(out))
}

fn recordings(app: &App, v: &Vehicle, q: &HashMap<String, String>) -> Res {
    let st = app.state_of(&v.id);
    let empty = Arc::new(Vec::new());
    let recs = st.as_ref().map_or(empty, |s| s.recordings.clone());
    let codecs = st.as_ref().map(|s| s.codecs.clone()).unwrap_or_default();
    let list = match asked(app, v, &recs, q) {
        Ok(l) => l,
        Err(e) => return failed(app, &format!("GET /api/vehicles/{}/recordings", v.id), &e),
    };
    let (offset, limit) = paging(q, 500.0, 100.0);
    let page = slice(&list, offset, offset + limit);
    let mut out = Map::new();
    out.insert("total".into(), json!(list.len()));
    out.insert("offset".into(), num(offset));
    out.insert("limit".into(), num(limit));
    state_fields(st.as_ref(), &mut out);
    out.insert("dates".into(), json!(dates(&recs)));
    // (one day: its minutes with footage, as its card has them. The recordings' own share minutes)
    if let Some(day) = valid_day(q.get("date")) {
        let every = match of_any_day(app, v, &recs, q) {
            Ok(l) => l,
            Err(e) => return failed(app, &format!("GET /api/vehicles/{}/recordings", v.id), &e),
        };
        let lates = crate::viewer::clip_starts::lates(&v.id);
        let late = |rel: &str| lates.as_ref().and_then(|l| l.of(rel));
        let minutes = inventory::minutes_shown(&every, &std::collections::HashSet::from([day]), &late);
        out.insert("dayMinutes".into(), json!(minutes.get(day).copied().unwrap_or(0)));
    }
    let has_can = match app.core.has_can(&v.id) {
        Ok(h) => h,
        Err(e) => return failed(app, &format!("GET /api/vehicles/{}/recordings", v.id), &e.message),
    };
    let mut tags = match crate::viewer::get().map(|viewer| viewer.place_tags(&v.id, &page)) {
        Some(Ok(tags)) => tags.map(Vec::into_iter),
        None => None,
        // (saved places that cannot be read: not a page without them, as Node throws)
        Some(Err(e)) => return failed(app, &format!("GET /api/vehicles/{}/recordings", v.id), &e),
    };
    // the answer is written a recording at a time, each made only as it is written (500 of them
    // made at once were about 2 MB a request): the same text as `out` with "recordings" last
    let mut body = Value::Object(out).to_string().into_bytes();
    body.pop();
    body.extend_from_slice(br#","recordings":["#);
    for (i, r) in page.iter().enumerate() {
        if i > 0 {
            body.push(b',');
        }
        let mut t = inventory::public(r, &codecs);
        if has_can.as_ref().is_some_and(|has| has(r)) {
            t.insert("can".into(), json!(true));
        }
        if let Some(extra) = tags.as_mut().and_then(Iterator::next) {
            t.extend(extra);
        }
        // (a map of JSON values always writes)
        let _ = serde_json::to_writer(&mut body, &t);
    }
    body.extend_from_slice(b"]}");
    json_text_response(StatusCode::OK, body)
}

const EVENT_JSON_MAX: u64 = 64 * 1024;
const EVENT_JSON_KEPT: usize = 512;

/// event.json files read lately, by path, with the file they were then (device, inode, size, mtime, ctime)
#[derive(Default)]
struct EventJsonCache {
    tick: u64,
    kept: HashMap<PathBuf, (FileStamp, u64, Value)>,
}

impl EventJsonCache {
    fn get(&mut self, path: &Path, stamp: &FileStamp) -> Option<Value> {
        self.tick += 1;
        let tick = self.tick;
        let (was, used, info) = self.kept.get_mut(path)?;
        if was != stamp {
            return None;
        }
        *used = tick;
        Some(info.clone())
    }

    /// What was read of it last, whatever the file is now.
    fn last(&self, path: &Path) -> Option<Value> {
        self.kept.get(path).map(|k| k.2.clone())
    }

    fn keep(&mut self, path: PathBuf, stamp: FileStamp, info: Value) {
        if self.kept.len() >= EVENT_JSON_KEPT && !self.kept.contains_key(&path) {
            if let Some(oldest) = self.kept.iter().min_by_key(|(_, (_, used, _))| *used).map(|(p, _)| p.clone()) {
                self.kept.remove(&oldest);
            }
        }
        self.tick += 1;
        self.kept.insert(path, (stamp, self.tick, info));
    }
}

static EVENT_JSON: std::sync::LazyLock<std::sync::Mutex<EventJsonCache>> = std::sync::LazyLock::new(Default::default);

type FileStamp = (u64, u64, u64, i64, i64, i64, i64);

fn file_stamp(md: &std::fs::Metadata) -> FileStamp {
    use std::os::unix::fs::MetadataExt;
    (md.dev(), md.ino(), md.len(), md.mtime(), md.mtime_nsec(), md.ctime(), md.ctime_nsec())
}

/// A local disk, where a file's stamp is the kernel's own (not a network or FUSE mount's cached copy)
fn local_disk(file: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(file.as_raw_fd(), &mut st) } != 0 {
        return false;
    }
    local_fs_type(st.f_type as u32)
}

/// local_disk of what is at a path (statfs)
pub(crate) fn local_disk_at(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return false };
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return false;
    }
    local_fs_type(st.f_type as u32)
}

fn local_fs_type(t: u32) -> bool {
    // ext2/3/4, xfs, btrfs, f2fs, fat, exfat, ntfs3, zfs, tmpfs
    matches!(t, 0xEF53 | 0x5846_5342 | 0x9123_683E | 0xF2F5_2010 | 0x4D44 | 0x2011_BAB0 | 0x7366_746E | 0x2FC1_2FC1 | 0x0102_1994)
}

/// Unchanged for the last few seconds, so a write still to come cannot keep its stamp
fn settled(md: &std::fs::Metadata, now: std::time::SystemTime) -> bool {
    use std::os::unix::fs::MetadataExt;
    now.duration_since(std::time::UNIX_EPOCH).is_ok_and(|d| md.ctime() <= d.as_secs() as i64 - 3)
}

/// event.json of a Sentry / Saved event, when present and small (inventory.js eventInfo).
pub(crate) fn event_info(v: &Vehicle, rec: &Recording) -> Value {
    event_info_at(v, rec, std::time::SystemTime::now())
}

fn event_info_at(v: &Vehicle, rec: &Recording, now: std::time::SystemTime) -> Value {
    use std::io::Read;
    if rec.event_id.is_none() {
        return Value::Null;
    }
    let Some(rel) = rec.event_json() else { return Value::Null };
    let abs = v.root.join(rel);
    let Ok(file) = std::fs::File::open(&abs) else { return Value::Null };
    let Ok(md) = file.metadata() else { return Value::Null };
    if md.len() > EVENT_JSON_MAX {
        return Value::Null;
    }
    let stamp = (settled(&md, now) && local_disk(&file)).then(|| file_stamp(&md));
    if let Some(info) = stamp.as_ref().and_then(|s| EVENT_JSON.lock().unwrap().get(&abs, s)) {
        return info;
    }
    let mut text = String::new();
    if (&file).take(EVENT_JSON_MAX + 1).read_to_string(&mut text).is_err() || text.len() as u64 > EVENT_JSON_MAX {
        return Value::Null;
    }
    let info = match serde_json::from_str::<Value>(&text) {
        Ok(data) => inventory::event_pick(&data).map_or(Value::Null, Value::Object),
        Err(_) => Value::Null,
    };
    if let Some(stamp) = stamp {
        EVENT_JSON.lock().unwrap().keep(abs, stamp, info.clone());
    }
    info
}

/// The files of a recording's detail. `later`: the clips from after the clocks went back that day,
/// which the Viewers play after the rest; `late`: how late a clip is named, for the times shown.
fn detail_files(v: &Vehicle, rec: &Recording, codecs: &inventory::Codecs, later: &std::collections::HashSet<String>, late: inventory::LateOf) -> Vec<Value> {
    rec.files()
        .map(|(rel, size)| {
            let mut f = json!({ "rel": rel, "path": join(&v.root, rel), "size": size });
            if rel.to_lowercase().ends_with(".mp4") {
                f["codec"] = json!(codecs.get(rel).flatten());
            }
            if later.contains(rel) {
                f["clockBack"] = json!(true);
            }
            if let Some(s) = late(rel) {
                f["lateS"] = json!(s);
            }
            f
        })
        .collect()
}

fn recording(app: &App, v: &Vehicle, rid: &str) -> Res {
    let st = app.state_of(&v.id);
    let Some(st) = st else { return error(StatusCode::NOT_FOUND, "Recording not found (it may have moved; refresh the inventory).") };
    let Some(rec) = st.recordings.iter().find(|r| r.id == rid) else {
        return error(StatusCode::NOT_FOUND, "Recording not found (it may have moved; refresh the inventory).");
    };
    let mut out = inventory::public(rec, &st.codecs);
    let later = crate::viewer::clock_back::later(&st.file_list, &v.timezone);
    let lates = crate::viewer::clip_starts::lates(&v.id);
    let files = detail_files(v, rec, &st.codecs, &later, &|rel| lates.as_ref().and_then(|l| l.of(rel)));
    out.insert("root".into(), json!(path_str(&v.root)));
    out.insert("folderPath".into(), json!(join(&v.root, &rec.folder)));
    out.insert("files".into(), json!(files));
    out.insert("event".into(), event_info(v, rec));
    ok(Value::Object(out))
}

fn roots(app: &App) -> Vec<PathBuf> {
    app.vehicles.list().into_iter().map(|v| v.root).collect()
}

/// What /api/media may send for `p`: the real path and the roots its open is checked against.
/// Studio's readable guard when the viewer runs (the vehicles' folders, the converted copies and
/// other output folders, the thumbnails, filmstrips and exports, its deny list kept), else, or
/// when that guard refuses, the vehicles' folders alone as before. Never the Recycle Bin.
#[cfg(test)]
fn media_target(p: &str, vehicle_roots: &[PathBuf], guard: Option<crate::viewer::studio::Guard>) -> Option<(PathBuf, Vec<PathBuf>)> {
    media_target_real(p, vehicle_roots, &media::RealRoots::of(vehicle_roots), guard, None)
}

/// media_target with the vehicles' real paths found already. `only`: a watch-only caller, who
/// gets nothing but the footage of the vehicles' folders.
fn media_target_real(p: &str, vehicle_roots: &[PathBuf], real_roots: &media::RealRoots, guard: Option<crate::viewer::studio::Guard>, only: Option<&crate::viewer::studio::FootageOnly>) -> Option<(PathBuf, Vec<PathBuf>)> {
    let found = guard.and_then(|g| g.resolve(p).map(|real| (real, g.roots)));
    let found = found.or_else(|| media::resolve_inside_real(p, real_roots).map(|real| (real, vehicle_roots.to_vec())));
    found.filter(|(real, _)| !media::hidden_path(&path_str(real)) && only.is_none_or(|o| o.serves(real, false)))
}

fn media(app: &App, method: &Method, headers: &HeaderMap, q: &HashMap<String, String>) -> Res {
    let p = q.get("path").cloned().unwrap_or_default();
    let vehicle_roots = roots(app);
    // (the vehicles' real paths found once, for both checks)
    let real_roots = media::RealRoots::of(&vehicle_roots);
    let viewer = crate::viewer::get();
    let guard = viewer.map(|v| crate::viewer::studio::readable(&*v.ctx));
    let only = viewer.and_then(|v| crate::viewer::studio::FootageOnly::of(&*v.ctx));
    match media_target_real(&p, &vehicle_roots, &real_roots, guard, only.as_ref()) {
        // footage playing (bytes of a clip sent, not a HEAD or a refusal): background reading
        // slows to one clip at a time while they go out, and for a while after (not for a
        // filmstrip, thumbnail or other file outside the vehicles' folders)
        Some((real, allowed)) => {
            let footage = real_roots.holds(&real);
            media::send_media_held(method, headers, &real, &allowed, || (footage && method == Method::GET).then(|| viewer.map(|v| v.watching())).flatten())
        }
        None => error(StatusCode::FORBIDDEN, "Outside the vehicle shares."),
    }
}

/// The clips a card picture is tried from, best first: the recording's front clip, its next two
/// front clips, then the first clip of another camera. An empty one gives no picture. `at`: only
/// its clips whose name's time starts with that (picture_at); all of them when it is empty.
fn picture_clips<'a>(rec: &'a Recording, at: &str) -> Vec<&'a str> {
    let clips: Vec<(&str, u64)> = rec.files().filter(|(rel, size)| *size > 0 && rel.to_lowercase().ends_with(".mp4") && is_at(rel, at)).collect();
    let is_front = |rel: &str| rel.to_lowercase().ends_with("-front.mp4");
    let mut out: Vec<&str> = clips.iter().map(|c| c.0).filter(|r| rec.front_rel.as_deref() == Some(*r)).collect();
    let fronts: Vec<&str> = clips.iter().map(|c| c.0).filter(|r| is_front(r) && !out.contains(r)).take(2).collect();
    out.extend(fronts);
    let other = clips.iter().map(|c| c.0).find(|r| !is_front(r) && !out.contains(r));
    out.extend(other);
    out
}

/// Whether a clip is named for a time that starts with `at`.
fn is_at(rel: &str, at: &str) -> bool {
    at.is_empty() || crate::footage::ts_from(inventory::basename(rel)).is_some_and(|ts| ts.starts_with(at))
}

/// Where to look when the first clip's picture is black: front clips from all along the recording
/// (its middle, three quarters, a quarter, its end).
fn clips_along<'a>(rec: &'a Recording, at: &str) -> Vec<&'a str> {
    let fronts: Vec<&str> = rec.files().filter(|(rel, size)| *size > 0 && rel.to_lowercase().ends_with("-front.mp4") && is_at(rel, at)).map(|f| f.0).collect();
    let n = fronts.len();
    if n == 0 { Vec::new() } else { [n / 2, n * 3 / 4, n / 4, n - 1].into_iter().map(|i| fronts[i]).collect() }
}

/// The thumbnail's `at`: an hour (YYYY-MM-DD_HH) or a clip's time (YYYY-MM-DD_HH-MM-SS) of the
/// recording; "" when it is not asked for, None when it is neither.
fn picture_at(q: &HashMap<String, String>) -> Option<&str> {
    let at = q.get("at").map_or("", String::as_str);
    let whole = if at.len() == 13 { format!("{at}-00-00") } else { at.to_string() };
    (at.is_empty() || (whole.len() == 19 && crate::footage::ts_from(&whole) == Some(whole.as_str()))).then_some(at)
}

/// No further clip is tried for a picture once the ones before took this long
const PICTURE_TIME: std::time::Duration = std::time::Duration::from_secs(45);
/// Nor, once there is one but it is black, after this long: the next request looks further
const DARK_TIME: std::time::Duration = std::time::Duration::from_secs(15);

fn thumbnail(app: &App, v: &Vehicle, rid: &str, q: &HashMap<String, String>, method: &Method, headers: &HeaderMap) -> Res {
    let Some(at) = picture_at(q) else { return error(StatusCode::BAD_REQUEST, "at is an hour (YYYY-MM-DD_HH) or a clip time (YYYY-MM-DD_HH-MM-SS).") };
    let st = app.state_of(&v.id);
    let rec = st.as_ref().and_then(|s| s.recordings.iter().find(|r| r.id == rid));
    let Some(rec) = rec else { return error(StatusCode::NOT_FOUND, "Not found") };
    // Tesla's own thumb.png unless it is empty (no bytes, or a picture of nothing), else one frame
    // of a clip (thumbnails.rs, with ffmpeg)
    let roots = roots(app);
    let teslas = |also_nothing: bool| {
        let real = rec.thumb_rel.as_ref().and_then(|t| media::resolve_inside(&join(&v.root, t), &roots))?;
        let there = std::fs::metadata(&real).is_ok_and(|m| m.len() > 0) && (also_nothing || !app.thumbnails.is_empty(&real));
        there.then(|| media::send_media(method, headers, &real, &roots))
    };
    if at.is_empty() {
        if let Some(r) = teslas(false) {
            return r;
        }
    }
    let began = std::time::Instant::now();
    let mut failed = false;
    // a black picture sends it along the recording for a better one; of a night that is black all
    // through, the brightest (each clip's picture is kept, so it is worked out once)
    let mut dark: Option<(u32, PathBuf)> = None;
    let mut todo: std::collections::VecDeque<&str> = picture_clips(rec, at).into();
    let mut tried: std::collections::HashSet<&str> = Default::default();
    while let Some(clip) = todo.pop_front() {
        let limit = if dark.is_some() { DARK_TIME } else { PICTURE_TIME };
        if began.elapsed() > limit {
            break;
        }
        if !tried.insert(clip) {
            continue;
        }
        let Some(real) = media::resolve_inside(&join(&v.root, clip), &roots) else { continue };
        match app.thumbnails.picture(&real) {
            Ok(Some(p)) => {
                let Some(light) = p.dark else { return media::send_media(method, headers, &p.file, std::slice::from_ref(&app.thumbnails.dir)) };
                if dark.is_none() {
                    clips_along(rec, at).into_iter().rev().for_each(|c| todo.push_front(c));
                }
                if dark.as_ref().map_or(true, |d| light > d.0) {
                    dark = Some((light, p.file));
                }
            }
            Ok(None) => {}
            Err(_) => failed = true,
        }
    }
    // (Tesla's own picture of the event, when it happened in the hour asked for)
    let event_at = rec.event_at.as_deref().map(|e| e.replace(' ', "_").replace(':', "-"));
    if at.len() == 13 && event_at.is_some_and(|e| e.starts_with(at)) {
        if let Some(r) = teslas(false) {
            return r;
        }
    }
    if let Some((_, file)) = dark {
        return media::send_media(method, headers, &file, std::slice::from_ref(&app.thumbnails.dir));
    }
    // (no clip gives a picture: Tesla's, whatever it shows)
    if at.is_empty() {
        if let Some(r) = teslas(true) {
            return r;
        }
    }
    if failed {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
    }
    error(StatusCode::NOT_FOUND, "No thumbnail")
}

/// The first slice's routes core sends here: a vehicle's days, a day's hours, recordings, one
/// recording and its thumbnail (`raw_path`: as sent; each part is decoded as the router decodes params).
/// None for any other path.
pub fn slice_route(app: &Arc<App>, method: &Method, raw_path: &str, q: &HashMap<String, String>, headers: &HeaderMap) -> Option<Res> {
    if method != Method::GET && method != Method::HEAD {
        return None;
    }
    let parts: Vec<String> = raw_path.trim_start_matches("/api/").split('/').map(|s| decode(s, false)).collect::<Option<_>>()?;
    let seg: Vec<&str> = parts.iter().map(String::as_str).collect();
    let ["vehicles", id, rest @ ..] = seg.as_slice() else { return None };
    if !matches!(rest, ["days"] | ["hours"] | ["recordings"] | ["recordings", _] | ["recordings", _, "thumbnail"]) {
        return None;
    }
    let v = match app.vehicles.try_get(id) {
        Ok(Some(v)) => v,
        Ok(None) => return Some(error(StatusCode::NOT_FOUND, "No such vehicle.")),
        // (the vehicles cannot be read: not "no such vehicle")
        Err(e) => return Some(failed(app, &format!("GET {raw_path}"), &e.to_string())),
    };
    Some(match rest {
        ["days"] => days(app, &v, q),
        ["hours"] => hours(app, &v, q),
        ["recordings"] => recordings(app, &v, q),
        ["recordings", rid] => recording(app, &v, rid),
        ["recordings", rid, "thumbnail"] => thumbnail(app, &v, rid, q, method, headers),
        _ => return None,
    })
}

/// /api/media: a file's bytes with Range support, inside what Studio may read (media_target).
pub fn media_route(app: &App, method: &Method, headers: &HeaderMap, q: &HashMap<String, String>) -> Res {
    media(app, method, headers, q)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::{FileEntry, FileList};

    fn event_recording(root: &Path) -> (Vec<Recording>, PathBuf) {
        let _ = std::fs::remove_dir_all(root);
        let dir = "TeslaCam/SavedClips/2026-11-10_06-00-00";
        std::fs::create_dir_all(root.join(dir)).unwrap();
        let clip = format!("{dir}/2026-11-10_05-59-00-front.mp4");
        std::fs::write(root.join(&clip), b"x").unwrap();
        let ev = root.join(dir).join("event.json");
        std::fs::write(&ev, r#"{"reason":"aaaa"}"#).unwrap();
        let files: Vec<FileEntry> = [clip, format!("{dir}/event.json")]
            .into_iter()
            .map(|rel| {
                let c = crate::footage::classify(&rel).unwrap();
                FileEntry { identity: None, rel: rel.into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2026-11-10".into(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        (inventory::build_recordings(&Arc::new(FileList::from(files)), "v1"), ev)
    }

    fn kept(path: &Path) -> bool {
        EVENT_JSON.lock().unwrap().kept.contains_key(path)
    }

    #[test]
    fn a_card_picture_is_tried_from_the_next_good_clip_when_the_first_is_empty() {
        let dir = "TeslaCam/SentryClips/2026-11-10_06-00-00";
        let rec = |files: &[(&str, u64)]| {
            let list: Vec<FileEntry> = files
                .iter()
                .map(|(name, size)| {
                    let rel = format!("{dir}/{name}");
                    let c = crate::footage::classify(&rel).unwrap();
                    FileEntry { identity: None, rel: rel.into(), size: *size, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2026-11-10".into(), camera: c.camera, event_id: c.event_id }
                })
                .collect();
            inventory::build_recordings(&Arc::new(FileList::from(list)), "v1").remove(0)
        };
        let names = |r: &Recording| picture_clips(r, "").iter().map(|p| p.rsplit('/').next().unwrap().to_string()).collect::<Vec<_>>();
        let r = rec(&[("2026-11-10_05-58-00-back.mp4", 5), ("2026-11-10_05-58-00-front.mp4", 0), ("2026-11-10_05-59-00-front.mp4", 5), ("2026-11-10_06-00-00-front.mp4", 5), ("2026-11-10_06-01-00-front.mp4", 5), ("thumb.png", 0)]);
        assert_eq!(names(&r), ["2026-11-10_05-59-00-front.mp4", "2026-11-10_06-00-00-front.mp4", "2026-11-10_05-58-00-back.mp4"]);
        assert!(names(&rec(&[("2026-11-10_05-58-00-front.mp4", 0), ("thumb.png", 0)])).is_empty());
    }

    #[test]
    fn a_recording_with_an_empty_thumb_png_and_a_bad_first_clip_still_gets_a_picture() {
        let f = crate::footage::testing::on_core("api-picture");
        let ev = f.dir.join("footage/car/TeslaCam/SentryClips/2026-11-10_06-00-00");
        std::fs::create_dir_all(&ev).unwrap();
        std::fs::write(ev.join("thumb.png"), b"").unwrap();
        std::fs::write(ev.join("2026-11-10_05-58-00-front.mp4"), b"cut").unwrap();
        std::fs::write(ev.join("2026-11-10_05-59-00-front.mp4"), b"good").unwrap();
        f.app.scan_now("car", false).unwrap();
        let v = f.app.vehicle("car").unwrap();
        let id = f.app.state_of("car").unwrap().recordings[0].id.clone();
        let ask = |at: &str| thumbnail(&f.app, &v, &id, &HashMap::from([("at".to_string(), at.to_string())]), &Method::GET, &HeaderMap::new());
        let get = || ask("");
        // (pictures kept already for the good clip only: nothing has to run to show which is sent)
        std::fs::create_dir_all(&f.app.thumbnails.dir).unwrap();
        let good = std::fs::canonicalize(ev.join("2026-11-10_05-59-00-front.mp4")).unwrap();
        let key = crate::thumbnails::Thumbnails::key(&good, &std::fs::metadata(&good).unwrap());
        std::fs::write(f.app.thumbnails.dir.join(format!("{key}.jpg")), b"jpeg").unwrap();
        let r = get();
        assert_eq!((r.status(), r.headers()[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "image/jpeg"));
        // a thumb.png with something in it is sent as it is
        std::fs::write(ev.join("thumb.png"), b"png").unwrap();
        assert_eq!(get().headers()[header::CONTENT_TYPE].to_str().unwrap(), "image/png");
        // a clip of it by its time, or the hour it is in; only times, and only its own clips
        for at in ["2026-11-10_05-59-00", "2026-11-10_05"] {
            assert_eq!(ask(at).headers()[header::CONTENT_TYPE].to_str().unwrap(), "image/jpeg", "{at}");
        }
        assert_eq!(ask("2026-11-10_07").status(), StatusCode::NOT_FOUND);
        for at in ["2026-11-10", "../../../etc/passwd", "2026-11-10_0x", "2026-11-10_05-59-00-front"] {
            assert_eq!(ask(at).status(), StatusCode::BAD_REQUEST, "{at}");
        }
    }

    #[test]
    fn a_black_first_clip_gives_way_to_a_better_one_of_the_recording() {
        let f = crate::footage::testing::on_core("api-picture-dark");
        let clips = f.dir.join("footage/car/TeslaCam/RecentClips");
        std::fs::create_dir_all(&clips).unwrap();
        for m in 0..8 {
            std::fs::write(clips.join(format!("2026-11-10_05-0{m}-00-front.mp4")), format!("clip {m}")).unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let v = f.app.vehicle("car").unwrap();
        let id = f.app.state_of("car").unwrap().recordings[0].id.clone();
        let dir = &f.app.thumbnails.dir;
        std::fs::create_dir_all(dir).unwrap();
        let cached = |m: u32, ext: &str| {
            let real = std::fs::canonicalize(clips.join(format!("2026-11-10_05-0{m}-00-front.mp4"))).unwrap();
            dir.join(format!("{}{ext}", crate::thumbnails::Thumbnails::key(&real, &std::fs::metadata(&real).unwrap())))
        };
        // (pictures kept already: the first clip is known to be black, the middle one is not)
        std::fs::write(cached(0, ".dark.jpg"), b"black").unwrap();
        std::fs::write(cached(4, ".jpg"), b"a street").unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let r = thumbnail(&f.app, &v, &id, &HashMap::new(), &Method::GET, &HeaderMap::new());
        assert_eq!(rt.block_on(axum::body::to_bytes(r.into_body(), 99)).unwrap().as_ref(), b"a street");
        // of a recording that is black all through: the best there is, not none
        for m in 1..8 {
            let _ = std::fs::remove_file(cached(m, ".jpg"));
            std::fs::write(cached(m, ".dark.jpg"), b"black").unwrap();
        }
        let r = thumbnail(&f.app, &v, &id, &HashMap::new(), &Method::GET, &HeaderMap::new());
        assert_eq!(rt.block_on(axum::body::to_bytes(r.into_body(), 99)).unwrap().as_ref(), b"black");
    }

    #[test]
    fn a_day_by_the_hour_with_its_events_and_the_drive_from_the_night_before() {
        let f = crate::footage::testing::on_core("api-hours");
        let car = f.dir.join("footage/car/TeslaCam");
        let event = car.join("SentryClips/2026-11-10_08-00-05");
        std::fs::create_dir_all(car.join("RecentClips")).unwrap();
        std::fs::create_dir_all(&event).unwrap();
        for t in ["2026-11-09_23-59-00", "2026-11-10_00-00-00", "2026-11-10_07-59-00"] {
            std::fs::write(car.join(format!("RecentClips/{t}-front.mp4")), b"clip").unwrap();
        }
        std::fs::write(event.join("2026-11-10_07-59-00-front.mp4"), b"clip").unwrap();
        std::fs::write(event.join("event.json"), br#"{"reason":"sentry_aware_object_detection"}"#).unwrap();
        f.app.scan_now("car", false).unwrap();
        let v = f.app.vehicle("car").unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let ask = |pairs: &[(&str, &str)]| {
            let r = hours(&f.app, &v, &pairs.iter().map(|(k, x)| (k.to_string(), x.to_string())).collect());
            let status = r.status();
            (status, serde_json::from_slice::<Value>(&rt.block_on(axum::body::to_bytes(r.into_body(), usize::MAX)).unwrap()).unwrap())
        };
        let (status, d) = ask(&[("date", "2026-11-10")]);
        assert_eq!(status, StatusCode::OK);
        let rows = d["hours"].as_array().unwrap();
        assert_eq!(rows.iter().map(|h| h["hour"].as_u64().unwrap()).collect::<Vec<_>>(), [0, 7]);
        assert_eq!((&rows[0]["minutes"], &rows[0]["map"].as_str().unwrap()[..2]), (&json!(1), "10"));
        let h = &rows[1];
        assert_eq!((&h["minutes"], &h["bytes"], &h["clips"]), (&json!(1), &json!(8), &json!(2)));
        assert_eq!(h["byCategory"], json!({ "Recent": 1, "Sentry": 1 }));
        // (the event was at 8:00:05, its footage is of the hour before)
        assert_eq!((&h["events"][0]["minute"], &h["events"][0]["category"], &h["events"][0]["at"]), (&json!(59), &json!("Sentry"), &json!("2026-11-10 08:00:05")));
        assert_eq!(h["events"][0]["reason"], Value::Null, "not read from the share for this");
        assert_eq!(h["picture"]["at"], json!("2026-11-10_07"));
        assert_eq!((d["recordings"].as_array().unwrap().len(), &d["recordings"][0]["day"]), (3, &json!("2026-11-09")));
        // (as GET …/recordings has it: when the last clip began, here after midnight)
        assert_eq!((&d["recordings"][0]["start"], &d["recordings"][0]["end"]), (&json!("2026-11-09 23:59:00"), &json!("2026-11-10 00:00:00")));
        let (_, d) = ask(&[("date", "2026-11-10"), ("category", "Sentry")]);
        assert_eq!((d["hours"].as_array().unwrap().len(), &d["hours"][0]["bytes"]), (1, &json!(4)));
        assert_eq!(ask(&[]).0, StatusCode::BAD_REQUEST);
        assert_eq!(ask(&[("date", "yesterday")]).0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn a_day_s_minutes_are_the_same_on_its_card_in_its_hours_and_in_its_recordings() {
        let f = crate::footage::testing::on_core("api-day-minutes");
        let car = f.dir.join("footage/car/TeslaCam");
        for dir in ["RecentClips", "SavedClips/2026-11-10_08-02-30", "SentryClips/2026-11-10_08-02-50"] {
            std::fs::create_dir_all(car.join(dir)).unwrap();
        }
        // a drive over midnight, then three minutes of which two are in events too
        for t in ["2026-11-09_23-59-00", "2026-11-10_00-00-00", "2026-11-10_00-01-00", "2026-11-10_08-00-00", "2026-11-10_08-01-00", "2026-11-10_08-02-00"] {
            std::fs::write(car.join(format!("RecentClips/{t}-front.mp4")), b"clip").unwrap();
        }
        for copy in ["SavedClips/2026-11-10_08-02-30/2026-11-10_08-01-00", "SavedClips/2026-11-10_08-02-30/2026-11-10_08-02-00", "SentryClips/2026-11-10_08-02-50/2026-11-10_08-02-00"] {
            std::fs::write(car.join(format!("{copy}-front.mp4")), b"clip").unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let v = f.app.vehicle("car").unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let ask = |route: fn(&App, &Vehicle, &HashMap<String, String>) -> Res, pairs: &[(&str, &str)]| {
            let r = route(&f.app, &v, &pairs.iter().map(|(k, x)| (k.to_string(), x.to_string())).collect());
            assert_eq!(r.status(), StatusCode::OK);
            serde_json::from_slice::<Value>(&rt.block_on(axum::body::to_bytes(r.into_body(), usize::MAX)).unwrap()).unwrap()
        };
        let card = |d: &Value, day: &str| d["days"].as_array().unwrap().iter().find(|x| x["day"] == json!(day)).map(|x| x["minutes"].clone());
        let all = ask(days, &[]);
        assert_eq!((card(&all, "2026-11-10"), card(&all, "2026-11-09")), (Some(json!(5)), Some(json!(1))));
        // (from this day on, or this day alone: the drive from the evening before counts all the same)
        assert_eq!(card(&ask(days, &[("from", "2026-11-10")]), "2026-11-10"), Some(json!(5)));
        for (category, minutes) in [("all", 5), ("Recent", 5), ("Saved", 2), ("Sentry", 1)] {
            let q = [("date", "2026-11-10"), ("category", category)];
            assert_eq!(card(&ask(days, &q), "2026-11-10"), Some(json!(minutes)), "{category}");
            assert_eq!(ask(hours, &q)["minutes"], json!(minutes), "{category}");
            assert_eq!(ask(recordings, &q)["dayMinutes"], json!(minutes), "{category}");
        }
        let list = ask(recordings, &[]);
        assert!(list.get("dayMinutes").is_none(), "only of one day");
        // each recording keeps its own
        let mut own: Vec<u64> = list["recordings"].as_array().unwrap().iter().map(|r| r["minutes"].as_u64().unwrap()).collect();
        own.sort();
        assert_eq!(own, [1, 2, 3, 3]);
        // with nothing that starts after midnight, the day has no card: its minutes stay with the drive
        for e in std::fs::read_dir(car.join("RecentClips")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("_08-")) {
            std::fs::remove_file(e.path()).unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let q = [("category", "Recent")];
        let alone = ask(days, &q);
        assert_eq!((card(&alone, "2026-11-09"), card(&alone, "2026-11-10")), (Some(json!(3)), None));
        assert_eq!(ask(recordings, &[("category", "Recent"), ("date", "2026-11-09")])["dayMinutes"], json!(3));
        // (the events' day has a card, with the minutes after midnight on it)
        let all = ask(days, &[]);
        assert_eq!((card(&all, "2026-11-09"), card(&all, "2026-11-10")), (Some(json!(1)), Some(json!(4))));
    }

    #[test]
    fn a_recording_says_which_clips_are_named_late() {
        let f = crate::footage::testing::on_core("api-late-names");
        let clips = f.dir.join("footage/car/TeslaCam/RecentClips");
        std::fs::create_dir_all(&clips).unwrap();
        for name in ["12-59-21-front", "13-00-51-front", "13-00-51-back", "13-01-26-front"] {
            std::fs::write(clips.join(format!("2024-05-01_{name}.mp4")), b"clip").unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let v = f.app.vehicle("car").unwrap();
        let st = f.app.state_of("car").unwrap();
        assert_eq!(st.recordings.len(), 1, "one drive, as by the names");
        let files = detail_files(&v, &st.recordings[0], &st.codecs, &Default::default(), &|rel| rel.contains("_13-00-51-").then_some(25));
        let told: Vec<Option<&Value>> = files.iter().map(|f| f.get("lateS")).collect();
        assert_eq!(told, [None, Some(&json!(25)), Some(&json!(25)), None]);
    }

    #[test]
    fn a_recording_says_which_clips_are_from_after_the_clocks_went_back() {
        let f = crate::footage::testing::on_core("api-clock-back");
        let clips = f.dir.join("footage/car/TeslaCam/RecentClips");
        std::fs::create_dir_all(&clips).unwrap();
        // 01:10 and 01:11 in summer time (UTC-4), then the same minutes again (UTC-5)
        // (2024-11-03 01:10:00 as if UTC)
        const AT: u64 = 1_730_596_200;
        for (name, after, offset) in [("01-10-00", 0, 4), ("01-11-00", 60, 4), ("01-10-30", 30, 5), ("01-11-30", 90, 5)] {
            let p = clips.join(format!("2024-11-03_{name}-front.mp4"));
            std::fs::write(&p, b"clip").unwrap();
            let written = std::time::UNIX_EPOCH + std::time::Duration::from_secs(AT + after + offset * 3600 + 60);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(written).unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let mut v = f.app.vehicle("car").unwrap();
        v.timezone = "America/New_York".into();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut told: Vec<(String, Option<Value>)> = Vec::new();
        for r in f.app.state_of("car").unwrap().recordings.iter() {
            let body = rt.block_on(axum::body::to_bytes(recording(&f.app, &v, &r.id).into_body(), usize::MAX)).unwrap();
            let answer: Value = serde_json::from_slice(&body).unwrap();
            for x in answer["files"].as_array().unwrap() {
                told.push((x["rel"].as_str().unwrap().rsplit('/').next().unwrap()[11..19].to_string(), x.get("clockBack").cloned()));
            }
        }
        told.sort_by(|a, b| a.0.cmp(&b.0));
        let want = [("01-10-00", None), ("01-10-30", Some(json!(true))), ("01-11-00", None), ("01-11-30", Some(json!(true)))];
        assert_eq!(told, want.map(|(n, c)| (n.to_string(), c)));
    }

    #[test]
    fn media_answers_the_files_studio_hands_out_but_not_the_bin_or_a_link_out() {
        use crate::viewer::studio::Guard;
        let root = std::env::temp_dir().join(format!("lean-media-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (car, data, outside) = (root.join("car"), root.join("data"), root.join("outside"));
        for d in [car.join(".sentry-recycle-bin"), data.join("clip-thumbnails"), data.join("converted"), data.join("secret"), outside.clone()] {
            std::fs::create_dir_all(d).unwrap();
        }
        let files = [car.join("a.mp4"), car.join(".sentry-recycle-bin/b.mp4"), data.join("clip-thumbnails/s.jpg"), data.join("converted/c.mp4"), data.join("secret/k"), outside.join("o.jpg")];
        for f in &files {
            std::fs::write(f, b"x").unwrap();
        }
        std::os::unix::fs::symlink(outside.join("o.jpg"), data.join("clip-thumbnails/link.jpg")).unwrap();
        let guard = || Some(Guard { roots: vec![car.clone(), data.join("converted"), data.join("clip-thumbnails")], deny: vec![data.clone()] });
        let vehicles = vec![car.clone()];
        let ok = |p: &Path| media_target(&path_str(p), &vehicles, guard()).map(|(real, _)| real);
        assert!(ok(&files[0]).is_some(), "footage");
        assert!(ok(&files[2]).is_some(), "a filmstrip");
        assert!(ok(&files[3]).is_some(), "a converted copy");
        assert!(ok(&files[1]).is_none(), "the bin");
        assert!(ok(&files[4]).is_none(), "the data folder outside its allowed parts");
        assert!(ok(&data.join("clip-thumbnails/link.jpg")).is_none(), "a link out of the allowed folders");
        assert!(ok(Path::new("/etc/passwd")).is_none());
        let (_, allowed) = media_target(&path_str(&files[2]), &vehicles, guard()).unwrap();
        assert!(allowed.contains(&data.join("clip-thumbnails")), "the open is checked against the same roots");
        assert!(media_target(&path_str(&files[0]), &vehicles, None).is_some(), "without the viewer: the vehicles' folders");
        assert!(media_target(&path_str(&files[2]), &vehicles, None).is_none());
        // the bin under another spelling, as a share that ignores letter case opens it
        let spelled = car.join(".Sentry-Recycle-BIN/b.mp4");
        std::fs::create_dir_all(spelled.parent().unwrap()).unwrap();
        std::fs::write(&spelled, b"x").unwrap();
        assert!(ok(&spelled).is_none() && media_target(&path_str(&spelled), &vehicles, None).is_none(), "the bin in another letter case");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn media_gives_a_watch_only_caller_only_footage_of_a_vehicles_folder() {
        use crate::viewer::studio::{readable, FootageOnly};
        let car = crate::viewer::testkit::Car::new("media-watch-only");
        std::fs::create_dir_all(car.data.join("clip-thumbnails")).unwrap();
        let (clip, thumb, other, strip) = (car.root.join("a.mp4"), car.root.join("thumb.png"), car.root.join("notes.txt"), car.data.join("clip-thumbnails/s.jpg"));
        for f in [&clip, &thumb, &other, &strip] {
            std::fs::write(f, b"x").unwrap();
        }
        let vehicles = vec![car.root.clone()];
        let real = media::RealRoots::of(&vehicles);
        // (with the viewer's guard, and with the vehicles' folders alone)
        let gives = |p: &Path, guarded: bool| {
            let only = FootageOnly::of(&*car.ctx);
            media_target_real(&path_str(p), &vehicles, &real, guarded.then(|| readable(&*car.ctx)), only.as_ref()).is_some()
        };
        assert!(gives(&other, true) && gives(&other, false), "an admin: as before");
        car.ctx.watch_only.store(true, std::sync::atomic::Ordering::SeqCst);
        for guarded in [true, false] {
            assert!(gives(&clip, guarded) && gives(&thumb, guarded));
            assert!(!gives(&other, guarded));
        }
        assert!(gives(&strip, true), "a filmstrip");
    }

    #[test]
    fn an_event_json_rewritten_or_replaced_with_the_same_size_and_time_is_read_again() {
        let root = std::env::temp_dir().join(format!("lean-event-json-{}", std::process::id()));
        let (recs, ev) = event_recording(&root);
        let rec = recs.iter().find(|r| r.event_id.is_some()).unwrap();
        let v = crate::footage::vehicles::folder_vehicle("v1", "Car", "UTC", root.clone());
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
        let when = std::fs::metadata(&ev).unwrap().modified().unwrap();
        assert_eq!(event_info_at(&v, rec, later)["reason"], json!("aaaa"));
        assert!(kept(&ev), "a settled file on a local disk is kept");
        assert_eq!(event_info_at(&v, rec, later)["reason"], json!("aaaa"));
        std::fs::write(&ev, r#"{"reason":"bbbb"}"#).unwrap();
        std::fs::File::options().write(true).open(&ev).unwrap().set_modified(when).unwrap();
        assert_eq!(event_info_at(&v, rec, later)["reason"], json!("bbbb"), "rewritten in place");
        let next = ev.with_file_name("event.json.new");
        std::fs::write(&next, r#"{"reason":"cccc"}"#).unwrap();
        std::fs::File::options().write(true).open(&next).unwrap().set_modified(when).unwrap();
        std::fs::rename(&next, &ev).unwrap();
        assert_eq!(event_info_at(&v, rec, later)["reason"], json!("cccc"), "replaced by another file");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_event_json_changed_in_the_last_seconds_is_read_every_time() {
        let root = std::env::temp_dir().join(format!("lean-event-json-fresh-{}", std::process::id()));
        let (recs, ev) = event_recording(&root);
        let rec = recs.iter().find(|r| r.event_id.is_some()).unwrap();
        let v = crate::footage::vehicles::folder_vehicle("v1", "Car", "UTC", root.clone());
        assert_eq!(event_info(&v, rec)["reason"], json!("aaaa"));
        assert!(!kept(&ev));
        std::fs::write(&ev, &[b' '; 70 * 1024]).unwrap();
        assert_eq!(event_info(&v, rec), Value::Null, "over 64 KiB");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_page_of_days_is_that_part_of_all_the_days_summed_up() {
        let mut rels: Vec<(String, &str)> = Vec::new();
        for (day, hour) in [("2026-11-01", "08"), ("2026-11-03", "08"), ("2026-11-03", "20"), ("2026-11-02", "09"), ("2026-11-05", "07"), ("2026-11-04", "10")] {
            rels.push((format!("TeslaCam/RecentClips/{day}_{hour}-00-00-front.mp4"), day));
        }
        rels.push(("TeslaCam/SentryClips/2026-11-02_12-30-00/2026-11-02_12-29-00-front.mp4".into(), "2026-11-02"));
        let files: Vec<FileEntry> = rels
            .iter()
            .map(|(rel, day)| {
                let c = crate::footage::classify(rel).unwrap();
                FileEntry { identity: None, rel: rel.into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: (*day).into(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        let mut recs = inventory::build_recordings(&Arc::new(FileList::from(files)), "v1");
        recs[0].day = String::new();
        let list: Vec<&Recording> = recs.iter().collect();
        let codecs = inventory::Codecs::default();
        let every_day: std::collections::HashSet<&str> = list.iter().map(|r| r.day.as_str()).collect();
        let all = inventory::summarize_days(&list, &codecs, &inventory::minutes_shown(&list, &every_day, &|_| None));
        assert!(all.len() >= 5 && all.iter().any(|d| d["recordings"] == json!(2)) && all.iter().any(|d| d["day"] == json!("")), "{all:?}");
        for (start, end) in [(0.0, 30.0), (0.0, 1.0), (1.0, 3.0), (2.0, 4.0), (4.0, 9.0), (9.0, 12.0), (3.0, 3.0)] {
            let (shown, total, recordings) = day_page(&list, &list, &codecs, &|_| None, start, end);
            assert_eq!(shown, slice(&all, start, end), "days {start}..{end}");
            assert_eq!(total, all.len());
            assert_eq!(recordings as u64, all.iter().map(|d| d["recordings"].as_u64().unwrap()).sum::<u64>());
        }
        // protected=1: only the days with a protected recording, counting only those
        let at = recs.iter().position(|r| r.day == "2026-11-03").unwrap();
        recs[at].protected = true;
        let ask = |p: &str| filtered(&recs, &HashMap::from([("protected".to_string(), p.to_string())]));
        assert_eq!((ask("0").len(), ask("").len()), (recs.len(), recs.len()));
        let (shown, total, recordings) = day_page(&ask("1"), &ask("1"), &codecs, &|_| None, 0.0, 30.0);
        assert_eq!((total, recordings), (1, 1));
        assert_eq!((&shown[0]["day"], &shown[0]["recordings"]), (&json!("2026-11-03"), &json!(1)));
    }

    #[test]
    fn the_event_json_cache_lets_go_of_the_one_used_longest_ago() {
        let mut c = EventJsonCache::default();
        let stamp: FileStamp = (1, 2, 3, 4, 5, 6, 7);
        let path = |i: usize| PathBuf::from(format!("/x/{i}/event.json"));
        for i in 0..EVENT_JSON_KEPT {
            c.keep(path(i), stamp, json!(i));
        }
        assert_eq!(c.get(&path(0), &stamp), Some(json!(0)));
        assert_eq!(c.get(&path(1), &(1, 2, 3, 4, 5, 6, 8)), None);
        c.keep(path(EVENT_JSON_KEPT), stamp, json!(EVENT_JSON_KEPT));
        assert_eq!(c.kept.len(), EVENT_JSON_KEPT);
        assert_eq!(c.get(&path(0), &stamp), Some(json!(0)));
        assert_eq!(c.get(&path(1), &stamp), None);
        assert_eq!(c.get(&path(2), &stamp), Some(json!(2)));
        c.keep(path(2), stamp, json!("again"));
        assert_eq!(c.kept.len(), EVENT_JSON_KEPT);
        assert_eq!(c.get(&path(2), &stamp), Some(json!("again")));
    }
}
