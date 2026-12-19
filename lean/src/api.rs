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

/// One page of day summaries (newest day first) with how many days and recordings there are in
/// all. Only the page's days are summed up: a day's summary is of its own recordings.
fn day_page(list: &[&Recording], codecs: &inventory::Codecs, start: f64, end: f64) -> (Vec<Map<String, Value>>, usize, usize) {
    let days: Vec<&str> = list.iter().map(|r| r.day.as_str()).collect::<std::collections::BTreeSet<_>>().into_iter().rev().collect();
    let page: std::collections::HashSet<&str> = slice(&days, start, end).into_iter().collect();
    let on_page: Vec<&Recording> = list.iter().copied().filter(|r| page.contains(r.day.as_str())).collect();
    (inventory::summarize_days(&on_page, codecs), days.len(), list.len())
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
    let (offset, limit) = paging(q, 100.0, 30.0);
    let (mut shown, total, recordings) = day_page(&list, &codecs, offset, offset + limit);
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
fn event_info(v: &Vehicle, rec: &Recording) -> Value {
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

fn recording(app: &App, v: &Vehicle, rid: &str) -> Res {
    let st = app.state_of(&v.id);
    let Some(st) = st else { return error(StatusCode::NOT_FOUND, "Recording not found (it may have moved; refresh the inventory).") };
    let Some(rec) = st.recordings.iter().find(|r| r.id == rid) else {
        return error(StatusCode::NOT_FOUND, "Recording not found (it may have moved; refresh the inventory).");
    };
    let mut out = inventory::public(rec, &st.codecs);
    // (the clips from after the clocks went back that day say so: the Viewers play them after the rest)
    let later = crate::viewer::clock_back::later(&st.file_list, &v.timezone);
    let files: Vec<Value> = rec
        .files()
        .map(|(rel, size)| {
            let mut f = json!({ "rel": rel, "path": join(&v.root, rel), "size": size });
            if rel.to_lowercase().ends_with(".mp4") {
                f["codec"] = json!(st.codecs.get(rel).flatten());
            }
            if later.contains(rel) {
                f["clockBack"] = json!(true);
            }
            f
        })
        .collect();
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
    media_target_real(p, vehicle_roots, &media::RealRoots::of(vehicle_roots), guard)
}

/// media_target with the vehicles' real paths found already.
fn media_target_real(p: &str, vehicle_roots: &[PathBuf], real_roots: &media::RealRoots, guard: Option<crate::viewer::studio::Guard>) -> Option<(PathBuf, Vec<PathBuf>)> {
    let found = guard.and_then(|g| g.resolve(p).map(|real| (real, g.roots)));
    let found = found.or_else(|| media::resolve_inside_real(p, real_roots).map(|real| (real, vehicle_roots.to_vec())));
    found.filter(|(real, _)| !media::hidden_path(&path_str(real)))
}

fn media(app: &App, method: &Method, headers: &HeaderMap, q: &HashMap<String, String>) -> Res {
    let p = q.get("path").cloned().unwrap_or_default();
    let vehicle_roots = roots(app);
    // (the vehicles' real paths found once, for both checks)
    let real_roots = media::RealRoots::of(&vehicle_roots);
    let viewer = crate::viewer::get();
    let guard = viewer.map(|v| crate::viewer::studio::readable(&*v.ctx));
    match media_target_real(&p, &vehicle_roots, &real_roots, guard) {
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
/// front clips, then the first clip of another camera. An empty one gives no picture.
fn picture_clips(rec: &Recording) -> Vec<&str> {
    let clips: Vec<(&str, u64)> = rec.files().filter(|(rel, size)| *size > 0 && rel.to_lowercase().ends_with(".mp4")).collect();
    let is_front = |rel: &str| rel.to_lowercase().ends_with("-front.mp4");
    let mut out: Vec<&str> = clips.iter().map(|c| c.0).filter(|r| rec.front_rel.as_deref() == Some(*r)).collect();
    let fronts: Vec<&str> = clips.iter().map(|c| c.0).filter(|r| is_front(r) && !out.contains(r)).take(2).collect();
    out.extend(fronts);
    let other = clips.iter().map(|c| c.0).find(|r| !is_front(r) && !out.contains(r));
    out.extend(other);
    out
}

/// No further clip is tried for a picture once the ones before took this long
const PICTURE_TIME: std::time::Duration = std::time::Duration::from_secs(45);

fn thumbnail(app: &App, v: &Vehicle, rid: &str, method: &Method, headers: &HeaderMap) -> Res {
    let st = app.state_of(&v.id);
    let rec = st.as_ref().and_then(|s| s.recordings.iter().find(|r| r.id == rid));
    let Some(rec) = rec else { return error(StatusCode::NOT_FOUND, "Not found") };
    // Tesla's own thumb.png unless it is empty, else one frame of a clip (thumbnails.rs, with ffmpeg)
    let roots = roots(app);
    if let Some(real) = rec.thumb_rel.as_ref().and_then(|t| media::resolve_inside(&join(&v.root, t), &roots)) {
        if std::fs::metadata(&real).is_ok_and(|m| m.len() > 0) {
            return media::send_media(method, headers, &real, &roots);
        }
    }
    let began = std::time::Instant::now();
    let mut failed = false;
    for clip in picture_clips(rec) {
        if began.elapsed() > PICTURE_TIME {
            break;
        }
        let Some(real) = media::resolve_inside(&join(&v.root, clip), &roots) else { continue };
        match app.thumbnails.for_clip(&real) {
            Ok(Some(file)) => return media::send_media(method, headers, &file, std::slice::from_ref(&app.thumbnails.dir)),
            Ok(None) => {}
            Err(_) => failed = true,
        }
    }
    if failed {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
    }
    error(StatusCode::NOT_FOUND, "No thumbnail")
}

/// The first slice's routes core sends here: a vehicle's days, recordings, one recording and
/// its thumbnail (`raw_path`: as sent; each part is decoded as the router decodes params).
/// None for any other path.
pub fn slice_route(app: &Arc<App>, method: &Method, raw_path: &str, q: &HashMap<String, String>, headers: &HeaderMap) -> Option<Res> {
    if method != Method::GET && method != Method::HEAD {
        return None;
    }
    let parts: Vec<String> = raw_path.trim_start_matches("/api/").split('/').map(|s| decode(s, false)).collect::<Option<_>>()?;
    let seg: Vec<&str> = parts.iter().map(String::as_str).collect();
    let ["vehicles", id, rest @ ..] = seg.as_slice() else { return None };
    if !matches!(rest, ["days"] | ["recordings"] | ["recordings", _] | ["recordings", _, "thumbnail"]) {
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
        ["recordings"] => recordings(app, &v, q),
        ["recordings", rid] => recording(app, &v, rid),
        ["recordings", rid, "thumbnail"] => thumbnail(app, &v, rid, method, headers),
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
                FileEntry { rel: rel.into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2026-11-10".into(), camera: c.camera, event_id: c.event_id }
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
                    FileEntry { rel: rel.into(), size: *size, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2026-11-10".into(), camera: c.camera, event_id: c.event_id }
                })
                .collect();
            inventory::build_recordings(&Arc::new(FileList::from(list)), "v1").remove(0)
        };
        let names = |r: &Recording| picture_clips(r).iter().map(|p| p.rsplit('/').next().unwrap().to_string()).collect::<Vec<_>>();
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
        let get = || thumbnail(&f.app, &v, &id, &Method::GET, &HeaderMap::new());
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
        let _ = std::fs::remove_dir_all(&root);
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
                FileEntry { rel: rel.into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: (*day).into(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        let mut recs = inventory::build_recordings(&Arc::new(FileList::from(files)), "v1");
        recs[0].day = String::new();
        let list: Vec<&Recording> = recs.iter().collect();
        let codecs = inventory::Codecs::default();
        let all = inventory::summarize_days(&list, &codecs);
        assert!(all.len() >= 5 && all.iter().any(|d| d["recordings"] == json!(2)) && all.iter().any(|d| d["day"] == json!("")), "{all:?}");
        for (start, end) in [(0.0, 30.0), (0.0, 1.0), (1.0, 3.0), (2.0, 4.0), (4.0, 9.0), (9.0, 12.0), (3.0, 3.0)] {
            let (shown, total, recordings) = day_page(&list, &codecs, start, end);
            assert_eq!(shown, slice(&all, start, end), "days {start}..{end}");
            assert_eq!(total, all.len());
            assert_eq!(recordings as u64, all.iter().map(|d| d["recordings"].as_u64().unwrap()).sum::<u64>());
        }
        // protected=1: only the days with a protected recording, counting only those
        let at = recs.iter().position(|r| r.day == "2026-11-03").unwrap();
        recs[at].protected = true;
        let ask = |p: &str| filtered(&recs, &HashMap::from([("protected".to_string(), p.to_string())]));
        assert_eq!((ask("0").len(), ask("").len()), (recs.len(), recs.len()));
        let (shown, total, recordings) = day_page(&ask("1"), &codecs, 0.0, 30.0);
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
