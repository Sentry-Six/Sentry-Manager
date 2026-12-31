//! The viewer area's routes, field for field as server/index.js answers them.

use super::js::{self, num};
use super::speed_index::{Minute, SpeedIndex, Stats};
use super::{drive_data, drives, places, recording_place, studio, work_limits, Viewer};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Response, StatusCode};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

type Res = Response<Body>;

pub struct Req<'a> {
    pub method: &'a Method,
    /// the decoded path, "/api/…"
    pub path: &'a str,
    pub query: &'a HashMap<String, String>,
    pub headers: &'a HeaderMap,
    pub body: &'a [u8],
}

fn json_res(status: u16, v: &Value) -> Res {
    crate::api::json_response(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), v)
}

fn ok(v: Value) -> Res {
    json_res(200, &v)
}

fn error(status: u16, msg: &str) -> Res {
    json_res(status, &json!({ "error": msg }))
}

fn refused((status, msg): (u16, String)) -> Res {
    if status >= 500 {
        // (only "Internal error" is answered; what failed is logged by route() with the request)
        let mut r = error(status, "Internal error");
        r.extensions_mut().insert(super::ctx::Failed(msg));
        return r;
    }
    error(status, &msg)
}

fn answer(r: Result<Value, (u16, String)>) -> Res {
    match r {
        Ok(v) => ok(v),
        Err(e) => refused(e),
    }
}

/// readJson: an empty body is undefined (Null here, read as missing fields), bad JSON a 400
fn body_of(req: &Req) -> Result<Value, Res> {
    let text = String::from_utf8_lossy(req.body);
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&text).map_err(|_| error(400, "Invalid JSON"))
}

fn is_day(s: &str) -> bool {
    crate::footage::is_day_shape(s)
}

fn clip_key_of(rel: &str) -> Value {
    js::stamp_in(rel).map_or(Value::Null, |(k, _)| json!(k))
}

/// Minutes added up: metres, seconds moving and the top speed.
fn sums_of(minutes: &[Minute]) -> (f64, u64, f64) {
    let (mut distance, mut driving, mut top) = (0.0, 0u64, 0.0);
    for m in minutes {
        for x in m.speeds.as_array().into_iter().flatten() {
            // (below zero in reverse, as speed_index::stats_of)
            let Some(x) = x.as_f64().filter(|x| x.is_finite()).map(f64::abs) else { continue };
            distance += x;
            if x > 0.5 {
                driving += 1;
            }
            if x > top {
                top = x;
            }
        }
    }
    (distance, driving, top)
}

/// The days from `first` to `last`, both included.
fn days_to(first: &str, last: &str) -> Vec<String> {
    let mut out = vec![first.to_string()];
    while out[out.len() - 1].as_str() < last {
        let next = js::add_days(&out[out.len() - 1], 1);
        if next <= out[out.len() - 1] {
            break;
        }
        out.push(next);
    }
    out
}

/// A clip read without driving data is one of the parked car when the car wrote such data that
/// day or at most this many days before (older car software writes none, driving or not).
const DATA_DAYS: i64 = 14;

/// How far CAN Bridge's GPS may be from the cameras' at the same end of a drive.
const CAN_NEAR_M: f64 = 1000.0;

fn join(root: &Path, rel: &str) -> String {
    root.join(rel).to_string_lossy().into_owned()
}

impl Viewer {
    fn vehicle_or_404(&self, id: &str) -> Result<super::ctx::VehicleRef, Res> {
        self.ctx.vehicle(id).ok_or_else(|| error(404, "No such vehicle."))
    }

    /// The route's answer, or None when the path is not the viewer's. What failed behind a 500 is
    /// logged here, with the request, as the other areas log theirs.
    pub fn route(self: &Arc<Self>, req: &Req) -> Option<Res> {
        let mut res = self.answer_route(req)?;
        if let Some(super::ctx::Failed(what)) = res.extensions_mut().remove::<super::ctx::Failed>() {
            self.ctx.log_error(&format!("{} {}: {what}", req.method, req.path));
        }
        Some(res)
    }

    fn answer_route(self: &Arc<Self>, req: &Req) -> Option<Res> {
        let seg: Vec<&str> = req.path.trim_start_matches("/api/").split('/').collect();
        let m = req.method;
        let get = m == Method::GET || m == Method::HEAD;
        let post = m == Method::POST;
        let ctx = &*self.ctx;
        let dec = |s: &str| crate::api::decode(s, false).unwrap_or_default();
        Some(match seg.as_slice() {
            ["telemetry"] if get => self.telemetry(req),
            ["telemetry", "speeds"] if post => self.telemetry_speeds(req),
            ["scrub"] if get => self.scrub(req),
            ["speeds", "status"] if get => ok(self.speed_index.status()),
            ["speeds", "index"] if post => self.admin(req, |v| {
                v.speed_index.retry();
                ok(v.speed_index.status())
            }),
            ["places"] if get => answer(places::place_list(ctx).map(|p| json!({ "places": p })).map_err(super::ctx::failed)),
            ["places"] if post => self.admin(req, |v| with_body(req, |b| answer(places::add(&*v.ctx, b)))),
            ["places", "near"] if get => self.near(req),
            ["places", "suggestions"] if get => answer(places::suggestions(ctx, &self.spots)),
            ["places", id] if m == Method::PATCH => self.admin(req, |v| with_body(req, |b| answer(places::patch(&*v.ctx, &dec(id), b)))),
            ["places", id] if m == Method::DELETE => self.admin(req, |v| answer(places::remove(&*v.ctx, &dec(id)))),
            ["settings", "work-limits"] if get => self.admin(req, |v| ok(v.limits.read().unwrap().view())),
            ["settings", "work-limits"] if m == Method::PUT => self.admin(req, |v| with_body(req, |b| v.set_work_limits(b))),
            ["studio", "context"] if get => ok(studio::context(ctx)),
            ["studio", "settings"] if get => answer(studio::settings(ctx)),
            ["studio", "settings"] if post => self.admin(req, |v| with_body(req, |b| answer(studio::set_setting(&*v.ctx, b)))),
            ["studio", "readDir"] if post => with_body(req, |b| answer(studio::read_dir_route(ctx, b))),
            ["studio", "readFile"] if post => with_body(req, |b| answer(studio::read_file_route(ctx, b))),
            ["studio", "exists"] if post => with_body(req, |b| ok(studio::exists_route(ctx, b))),
            ["studio", "stat"] if post => with_body(req, |b| ok(studio::stat_route(ctx, b))),
            ["studio", "durations"] if post => with_body(req, |b| answer(studio::durations_route(ctx, b))),
            ["studio", "thumbnail"] if post => with_body(req, |b| ok(studio::thumbnail_route(ctx, &self.strips, b))),
            ["studio", "browse"] if post => self.admin(req, |v| with_body(req, |b| answer(studio::browse(&*v.ctx, b)))),
            ["vehicles", id, "speeds"] if get => self.day_speeds(&dec(id), req.query),
            ["vehicles", id, "moments"] if get => self.moments(&dec(id), req.query),
            ["vehicles", id, "driving"] if get => self.driving(&dec(id), req.query),
            ["vehicles", id, "event-map"] if get => match self.vehicle_or_404(&dec(id)) {
                Ok(v) => answer(places::event_map(ctx, &self.spots, &v.id, req.query.get("before").map(String::as_str).filter(|b| !b.is_empty()))),
                Err(r) => r,
            },
            ["vehicles", id, "drives"] if get => self.drives(&dec(id), req.query),
            ["vehicles", id, "archive-gaps"] if get => match self.vehicle_or_404(&dec(id)) {
                Ok(v) => ok(self.archive.route(&v)),
                Err(r) => r,
            },
            _ => return None,
        })
    }

    fn admin(self: &Arc<Self>, req: &Req, f: impl FnOnce(&Arc<Self>) -> Res) -> Res {
        match self.ctx.refuse_admin(req.headers) {
            Some(e) => refused(e),
            None => f(self),
        }
    }

    fn telemetry(&self, req: &Req) -> Res {
        let p = req.query.get("path").cloned().unwrap_or_default();
        let Some(real) = studio::reach(&*self.ctx).find(&p) else { return error(403, "Outside the vehicle shares.") };
        let who = self.ctx.who();
        // (?every=8: what a line on the map needs, an eighth of the size; another answer, so it
        // has its own ETag)
        let line = req.query.get("every").map(String::as_str) == Some("8");
        let real = match self.telemetry.source(&real, &who, line) {
            Ok(x) => x,
            Err(super::telemetry_api::Refused(s, m)) => return error(s, &m),
        };
        let (md, key) = match self.telemetry.identity(&real) {
            Ok(x) => x,
            Err(super::telemetry_api::Refused(s, m)) => return error(s, &m),
        };
        let etag = if line { format!("\"{key}-8\"") } else { format!("\"{key}\"") };
        let b = Response::builder()
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .header(header::CACHE_CONTROL, "private, no-cache")
            .header(header::ETAG, &etag)
            .header(header::VARY, "Accept-Encoding")
            .header("X-Content-Type-Options", "nosniff");
        // (the key is the clip's path, size and time: a matching ETag, alone or in a list as
        // http.js splits it, is answered from those before the cached body, or the clip, is read)
        if crate::ui::http::none_match(req.headers, &etag) {
            return b.status(StatusCode::NOT_MODIFIED).body(Body::empty()).unwrap();
        }
        let body = if line { self.telemetry.line(&real, &md, &key, &who) } else { self.telemetry.body(&real, &md, &key, &who) };
        let body = match body {
            Ok(x) => x,
            Err(super::telemetry_api::Refused(s, m)) => return error(s, &m),
        };
        let accept = req.headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).unwrap_or("");
        let gzip = accept.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "gzip");
        if gzip {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
            let _ = e.write_all(&body);
            let z = e.finish().unwrap_or_default();
            return b.header(header::CONTENT_ENCODING, "gzip").body(Body::from(z)).unwrap();
        }
        b.body(Body::from(body)).unwrap()
    }

    fn scrub(&self, req: &Req) -> Res {
        let p = req.query.get("path").cloned().unwrap_or_default();
        let real = studio::reach(&*self.ctx).find(&p).filter(|r| r.to_string_lossy().to_lowercase().ends_with(".mp4"));
        let Some(real) = real else { return error(403, "Outside the vehicle shares.") };
        // (a HEAD, which core sends this raw route as it is, makes nothing: the grid's headers
        // when it is made, else no length)
        if req.method == Method::HEAD {
            let b = Response::builder().header(header::CONTENT_TYPE, "image/jpeg").header("X-Content-Type-Options", "nosniff");
            return match self.scrub.cached(&real).and_then(|g| std::fs::metadata(g).ok()) {
                Some(md) => b.header(header::CONTENT_LENGTH, md.len()).header(header::CACHE_CONTROL, "private, max-age=86400").body(Body::empty()).unwrap(),
                None => b.header(header::CACHE_CONTROL, "no-store").body(Body::empty()).unwrap(),
            };
        }
        let grid = match self.scrub.asked(&real, &self.ctx.who()) {
            Ok(Some(grid)) => grid,
            Ok(None) => return error(404, "No previews for this clip."),
            // (503: not that the clip has none, so web/scrub.js asks again)
            Err(super::scrub::Busy) => {
                let super::telemetry_api::Refused(s, m) = super::telemetry_api::busy();
                return error(s, &m);
            }
        };
        let Ok(bytes) = std::fs::read(&grid) else { return error(404, "No previews for this clip.") };
        let b = Response::builder()
            .header(header::CONTENT_TYPE, "image/jpeg")
            .header(header::CONTENT_LENGTH, bytes.len())
            .header(header::CACHE_CONTROL, "private, max-age=86400")
            .header("X-Content-Type-Options", "nosniff");
        if req.method == Method::HEAD {
            return b.body(Body::empty()).unwrap();
        }
        b.body(Body::from(bytes)).unwrap()
    }

    /// vehicleForReal: the car whose folder holds a real path, and the path below it
    fn owner_of(&self, real: &Path) -> Option<(String, String)> {
        for v in self.ctx.vehicles() {
            let root = std::fs::canonicalize(&v.root).unwrap_or(v.root.clone());
            if let Ok(rel) = real.strip_prefix(&root) {
                return Some((v.id, rel.to_string_lossy().into_owned()));
            }
        }
        None
    }

    fn telemetry_speeds(&self, req: &Req) -> Res {
        let body = match body_of(req) {
            Ok(b) => b,
            Err(r) => return r,
        };
        let paths: Vec<String> = body.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).take(40).collect()).unwrap_or_default();
        let reach = studio::reach(&*self.ctx);
        let busy = || {
            let super::telemetry_api::Refused(s, m) = super::telemetry_api::busy();
            error(s, &m)
        };
        // (a clip whose quick read does not do waits in the line of /api/telemetry)
        let Some(_place) = self.telemetry.waiting.take(&self.ctx.who()) else { return busy() };
        let until = std::time::Instant::now() + self.telemetry.line_wait;
        let mut speeds = Vec::new();
        for p in paths {
            let Some(real) = reach.find(&p) else {
                speeds.push(Value::Null);
                continue;
            };
            let Ok(md) = std::fs::metadata(&real) else {
                speeds.push(Value::Null);
                continue;
            };
            use std::os::unix::fs::MetadataExt;
            let owner = self.owner_of(&real);
            let mtime = crate::scanner::ms_of(md.mtime(), md.mtime_nsec());
            let Some(sp) = self.speed_index.clip_until(owner.as_ref().map(|o| o.0.as_str()), owner.as_ref().map(|o| o.1.as_str()), &real, md.size(), mtime, Some(until)) else { return busy() };
            speeds.push(sp);
        }
        ok(json!({ "speeds": speeds }))
    }

    fn near(&self, req: &Req) -> Res {
        let lat = js::query_number(req.query.get("lat"));
        let lon = js::query_number(req.query.get("lon"));
        let radius = js::or(js::query_number(req.query.get("radius")), 150.0).clamp(25.0, 5000.0);
        if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 || lon.abs() > 180.0 {
            return error(400, "Give a place (lat, lon).");
        }
        let list = self.ctx.vehicles();
        let mut hits = self.speed_index.near(&list.iter().map(|v| v.id.clone()).collect::<Vec<_>>(), lat, lon, radius, 300);
        // a hit's day is its recording's, which the Viewer opens: a drive past midnight is filed
        // under the day it began
        for v in &list {
            let Some(recs) = self.ctx.recordings(&v.id) else { continue };
            let mut of: HashMap<&str, &str> = HashMap::new();
            for r in recs.iter().filter(|r| r.last_day != r.day) {
                of.extend(r.clip_rels().map(|rel| (rel, r.day.as_str())));
            }
            for h in hits.iter_mut().filter(|h| h.vid == v.id) {
                if let Some(day) = of.get(h.rel.as_str()) {
                    h.day = day.to_string();
                }
            }
        }
        hits.sort_by(|a, b| b.day.cmp(&a.day));
        let mut files: HashMap<String, Option<super::ctx::Files>> = HashMap::new();
        let results: Vec<Value> = hits
            .into_iter()
            .filter(|h| files.entry(h.vid.clone()).or_insert_with(|| self.ctx.files(&h.vid)).as_ref().is_some_and(|f| f.contains_key(&h.rel)))
            .map(|h| {
                let v = list.iter().find(|v| v.id == h.vid);
                json!({ "vehicle": h.vid, "vehicleName": v.map_or(h.vid.clone(), |v| if v.name.is_empty() { h.vid.clone() } else { v.name.clone() }),
                    "day": h.day, "clip": clip_key_of(&h.rel), "path": v.map(|v| join(&v.root, &h.rel)), "second": num(h.second), "metres": num(h.metres) })
            })
            .collect();
        ok(json!({ "radius": num(radius), "results": results }))
    }

    fn day_speeds(&self, id: &str, q: &HashMap<String, String>) -> Res {
        let v = match self.vehicle_or_404(id) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let mut out = Map::new();
        for (rel, sp) in self.speed_index.day(&v.id, q.get("date").map_or("", String::as_str)) {
            out.insert(join(&v.root, &rel), sp);
        }
        ok(json!({ "speeds": out }))
    }

    fn moments(&self, id: &str, q: &HashMap<String, String>) -> Res {
        let v = match self.vehicle_or_404(id) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let day = q.get("date").cloned().unwrap_or_default();
        if !is_day(&day) {
            return error(400, "Give a day (date=YYYY-MM-DD).");
        }
        // the clips of the recordings filed under the day, as the Viewer lists them: a drive past
        // midnight whole under the day it began
        let recs = self.ctx.recordings(&v.id).unwrap_or_default();
        let files = self.ctx.files(&v.id);
        let of_day: Vec<_> = recs.iter().filter(|r| r.day == day).collect();
        let fronts: HashSet<&str> = of_day.iter().flat_map(|r| r.clip_rels()).filter(|rel| files.as_ref().and_then(|f| f.get(rel)).is_some_and(|f| f.camera.as_deref() == Some("front") && f.size > 0)).collect();
        let days: BTreeSet<String> = fronts.iter().filter_map(|rel| files.as_ref().and_then(|f| f.get(rel)).map(|f| f.day.to_string())).collect();
        let days: Vec<String> = days.into_iter().collect();
        let minutes = self.speed_index.minutes(&v.id, &days, &|rel| fronts.contains(rel));
        let list = SpeedIndex::moments_of(&minutes);
        let clips = fronts.len();
        let indexed: usize = days.iter().map(|d| self.speed_index.clips_read(&v.id, d).iter().filter(|rel| fronts.contains(rel.as_str())).count()).sum();
        let (distance, driving, top) = sums_of(&minutes);
        ok(json!({
            "moments": list.iter().map(|m| json!({ "kind": m.kind, "path": join(&v.root, &m.rel), "clip": clip_key_of(&m.rel), "second": m.second, "value": num(m.value) })).collect::<Vec<_>>(),
            "clips": clips, "indexed": indexed,
            "summary": { "distance": num(js::js_round(distance)), "driving": driving, "top": num(js::r2(top)) }
        }))
    }

    fn driving(&self, id: &str, q: &HashMap<String, String>) -> Res {
        let v = match self.vehicle_or_404(id) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let weeks = js::or(js::query_number(q.get("weeks")), 12.0).clamp(1.0, 52.0);
        let this_week = js::monday(&js::day_in_zone(js::now_ms(), if v.timezone.is_empty() { "UTC" } else { &v.timezone }));
        let first = js::add_days(&this_week, -(7.0 * (weeks - 1.0)).trunc() as i64);
        let mut order: Vec<String> = Vec::new();
        let mut out: HashMap<String, (f64, u64, f64, u64, u64, u64)> = HashMap::new();
        let mut i = 0.0;
        while i < weeks {
            let key = js::add_days(&first, 7 * i as i64);
            order.push(key.clone());
            out.insert(key, (0.0, 0, 0.0, 0, 0, 0));
            i += 1.0;
        }
        // (to the last day of each: a drive past midnight goes on into a day that may have no recording of its own)
        let recs = self.ctx.recordings(&v.id).unwrap_or_default();
        let days: BTreeSet<String> = recs.iter().filter(|r| !r.day.is_empty() && r.last_day >= first).flat_map(|r| days_to(&r.day, &r.last_day)).collect();
        for d in days.into_iter().filter(|d| *d >= first) {
            let Some(w) = out.get_mut(&js::monday(&d)) else { continue };
            let minutes = self.speed_index.minutes(&v.id, std::slice::from_ref(&d), &|_| true);
            let (distance, driving, top) = sums_of(&minutes);
            w.0 += distance;
            w.1 += driving;
            if top > w.2 {
                w.2 = top;
            }
            if driving > 0 {
                w.5 += 1;
            }
            for m in SpeedIndex::moments_of(&minutes) {
                if m.kind == "brake" {
                    w.3 += 1;
                } else if m.kind == "swerve" {
                    w.4 += 1;
                }
            }
        }
        ok(json!({ "weeks": order.iter().map(|k| {
            let w = out[k];
            json!({ "week": k, "distance": num(js::js_round(w.0)), "driving": w.1, "top": num(js::r2(w.2)), "hardBrakes": w.3, "swerves": w.4, "days": w.5 })
        }).collect::<Vec<_>>() }))
    }

    /// Drives grouped from the clips, for the API.
    fn clip_drives(&self, v: &super::ctx::VehicleRef, found: &[drives::Drive], stats_for: &dyn Fn(&drives::Clip) -> Option<Stats>, label: &drives::Label, has_can: Option<&super::ctx::CanCovers>) -> Vec<Map<String, Value>> {
        let files = self.ctx.files(&v.id);
        let mut read: HashMap<&str, HashSet<String>> = HashMap::new();
        let mut list: Vec<Map<String, Value>> = Vec::new();
        for d in found {
            let mut m = drives::describe(d, stats_for, label);
            // no distance, and every clip read (or without a front clip to read): there is none to come
            if m.get("distance").is_some_and(Value::is_null) {
                let empty = |c: &drives::Clip| !c.front || files.as_ref().and_then(|f| f.get(c.rel)).is_some_and(|f| f.size == 0);
                if d.clips.iter().all(|c| empty(c) || read.entry(c.day).or_insert_with(|| self.speed_index.clips_read(&v.id, c.day)).contains(c.rel)) {
                    m.insert("noData".into(), json!(true));
                }
            }
            if let (Some(f), Some(first), Some(last)) = (has_can, d.clips.first(), d.clips.last()) {
                m.insert("can".into(), json!(f(&mut [first.rel, last.rel].into_iter(), Some(first.key))));
            }
            list.push(m);
        }
        // where a drive with CAN Bridge data started and ended: its GPS (good fixes only) over the
        // cameras', unless the two are far apart: on a trip in another time zone the CAN data found
        // at the clips' times is another drive's
        if list.iter().any(|d| d.get("can") == Some(&json!(true))) {
            let mut keys = self.ctx.can_keys(&v.id);
            keys.sort();
            let stamp = |w: &Value| w.as_str().unwrap_or("").replace(' ', "_").replace(':', "-");
            for d in list.iter_mut().filter(|d| d.get("can") == Some(&json!(true))) {
                let from = recording_place::utc_of(&stamp(&d["start"]), &v.timezone);
                let to = recording_place::utc_of(&stamp(&d["end"]), &v.timezone);
                let (a, z) = self.can_gps.ends(&keys, from, to);
                for (end, can) in [("from", a), ("to", z)] {
                    let Some(p) = can else { continue };
                    let seen = d.get(end).and_then(|e| Some((e["lat"].as_f64()?, e["lon"].as_f64()?)));
                    if seen.is_none_or(|c| places::metres(c, p) <= CAN_NEAR_M) {
                        d.insert(end.into(), drives::end_of(can, label));
                    }
                }
            }
        }
        list
    }

    fn drives(&self, id: &str, q: &HashMap<String, String>) -> Res {
        let v = match self.vehicle_or_404(id) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let gap_min = match q.get("gap") {
            None => drives::DEFAULT_GAP_S / 60.0,
            Some(g) => js::number_str(g),
        };
        if !gap_min.is_finite() || !(1.0..=120.0).contains(&gap_min) {
            return error(400, "The gap is 1 to 120 minutes.");
        }
        let limit = js::or(js::query_number(q.get("limit")).floor(), 50.0).clamp(1.0, 200.0) as usize;
        let before = q.get("before").filter(|b| !b.is_empty()).cloned();
        if let Some(b) = &before {
            if !(b.len() == 19 && js::stamp_in(b).is_some_and(|x| x.0 == *b)) {
                return error(400, "before is a clip time (YYYY-MM-DD_HH-MM-SS).");
            }
        }
        let recs = self.ctx.recordings(&v.id).unwrap_or_default();
        // (the hour repeated when the clocks go back: its second pass after its first)
        let later = self.ctx.files(&v.id).map(|f| super::clock_back::later(&f, &v.timezone)).unwrap_or_default();
        let clips = drives::clips_of(&recs, &later);
        let by_day = std::cell::RefCell::new(HashMap::<String, HashMap<String, Stats>>::new());
        let read_day = |day: &str| {
            if !by_day.borrow().contains_key(day) {
                let s = self.speed_index.clip_stats(&v.id, day);
                by_day.borrow_mut().insert(day.to_string(), s);
            }
        };
        let stats_for = |c: &drives::Clip| by_day.borrow().get(c.day).and_then(|s| s.get(c.rel).cloned());
        // for the grouping: the car writes no driving data while it is parked, so a clip read
        // without any stands still, when this car does write it
        let mut read_clips: HashMap<String, HashSet<String>> = HashMap::new();
        let mut writes_data: HashMap<String, bool> = HashMap::new();
        let mut seen = |c: &drives::Clip| -> Option<Stats> {
            read_day(c.day);
            if let Some(s) = stats_for(c) {
                return Some(s);
            }
            if !read_clips.entry(c.day.to_string()).or_insert_with(|| self.speed_index.clips_read(&v.id, c.day)).contains(c.rel) {
                return None;
            }
            let writes = *writes_data.entry(c.day.to_string()).or_insert_with(|| {
                (0..=DATA_DAYS).any(|n| {
                    let d = js::add_days(c.day, -n);
                    read_day(&d);
                    by_day.borrow().get(&d).is_some_and(|s| !s.is_empty())
                })
            });
            writes.then(drives::still)
        };
        let places_list = match places::place_list(&*self.ctx) {
            Ok(p) => Arc::new(p),
            Err(e) => return refused(super::ctx::failed(e)),
        };
        let label_for = |need: bool| {
            let spots = if need { places::drive_spots(&*self.ctx, &self.spots, &v.id) } else { Vec::new() };
            drives::labeller(places_list.clone(), spots)
        };
        self.drive_data.check(&v.id, false);
        let dd = self.drive_data.view(&v.id);
        let usb = if dd.usable { self.drive_data.drives(&v.id, gap_min * 60.0) } else { Arc::new(Vec::new()) };
        let scanning = self.ctx.scanning(&v.id);
        let indexing = self.speed_index.unfinished();
        if !usb.is_empty() {
            let mut i = 0;
            if let Some(b) = &before {
                while i < usb.len() && drive_data::key_of_ms(usb[i].start_ms).as_str() >= b.as_str() {
                    i += 1;
                }
            }
            // trips since the drive data was written, from the clips: those from the end of its last
            // drive on (within the gap after it only the ones seen moving: it may have parked there)
            let end = usb.iter().map(|d| d.end_ms).fold(f64::NEG_INFINITY, f64::max) / 1000.0;
            // (on the clips' running clock: an hour on for each repeated hour before them)
            let ran = |t: f64| clips.iter().rev().find(|c| c.t <= t).map_or(t, |c| t + (c.run - c.t));
            let end = ran(end);
            let since = clips.partition_point(|c| c.run < end);
            let newer: Vec<drives::Clip> = clips[since..]
                .iter()
                .copied()
                .filter(|c| {
                    c.run > end + gap_min * 60.0 || {
                        read_day(c.day);
                        stats_for(c).is_some_and(|s| s.m > 0)
                    }
                })
                .collect();
            let (found, more_newer) = drives::group(&newer, &mut seen, gap_min * 60.0, limit, before.as_deref());
            let room = limit.saturating_sub(found.len());
            let page: Vec<&drive_data::UsbDrive> = usb.iter().skip(i).take(room).collect();
            // and once its drives are all listed, the trips from before its first one, likewise
            let (older_found, more) = if more_newer || i + page.len() < usb.len() {
                (Vec::new(), true)
            } else {
                let start = usb.iter().map(|d| d.start_ms).fold(f64::INFINITY, f64::min) / 1000.0;
                let start = ran(start);
                let older: Vec<drives::Clip> = clips[..clips.partition_point(|c| c.run + drives::CLIP_S <= start)]
                    .iter()
                    .copied()
                    .filter(|c| {
                        c.run + drives::CLIP_S < start - gap_min * 60.0 || {
                            read_day(c.day);
                            stats_for(c).is_some_and(|s| s.m > 0)
                        }
                    })
                    .collect();
                let left = room - page.len();
                let (older_found, more_older) = drives::group(&older, &mut seen, gap_min * 60.0, left.max(1), before.as_deref());
                if left == 0 { (Vec::new(), !older_found.is_empty()) } else { (older_found, more_older) }
            };
            let by_key: HashMap<&str, &drives::Clip> = clips.iter().map(|c| (c.key, c)).collect();
            for d in &page {
                for k in &d.keys {
                    if let Some(c) = by_key.get(k.as_str()) {
                        read_day(&c.day);
                    }
                }
            }
            let label = label_for(page.iter().any(|d| d.from.is_some() || d.to.is_some()) || found.iter().chain(&older_found).any(|d| d.clips.iter().any(|c| stats_for(c).is_some_and(|s| s.a.is_some()))));
            let tags = self.drive_data.tags(&v.id);
            let has_can = match self.ctx.has_can(&v.id) {
                Ok(h) => h,
                Err(e) => return refused(super::ctx::failed(e)),
            };
            let from_clips = |found: &[drives::Drive]| -> Vec<Value> {
                self.clip_drives(&v, found, &|c| stats_for(c), &label, has_can.as_ref())
                    .into_iter()
                    .map(|mut d| {
                        d.insert("source".into(), json!("clips"));
                        Value::Object(d)
                    })
                    .collect()
            };
            let mut list = from_clips(&found);
            list.extend(page
                .iter()
                .map(|d| {
                    let mut out = drive_data::describe_drive(d, tags.as_ref(), &|k| by_key.get(k).map(|c| **c), &|c| stats_for(c), &label);
                    // (the drive's first and last minutes, as the car names its Recent clips)
                    if let (Some(f), Some(first), Some(last)) = (has_can.as_ref(), d.keys.first(), d.keys.last()) {
                        let rels = [format!("RecentClips/{first}-front.mp4"), format!("RecentClips/{last}-front.mp4")];
                        out["can"] = json!(f(&mut rels.iter().map(String::as_str), Some(first)));
                    }
                    out
                }));
            list.extend(from_clips(&older_found));
            let next = if more { list.last().map(|d| d["id"].clone()).unwrap_or(Value::Null) } else { Value::Null };
            return ok(json!({ "drives": list, "more": more, "next": next, "gap": num(gap_min), "source": "sentry-usb", "driveData": dd.meta, "reading": dd.reading, "scanning": scanning, "indexing": indexing }));
        }
        let (found, more) = drives::group(&clips, &mut seen, gap_min * 60.0, limit, before.as_deref());
        let label = label_for(found.iter().any(|d| d.clips.iter().any(|c| stats_for(c).is_some_and(|s| s.a.is_some()))));
        let has_can = match self.ctx.has_can(&v.id) {
            Ok(h) => h,
            Err(e) => return refused(super::ctx::failed(e)),
        };
        let list: Vec<Value> = self.clip_drives(&v, &found, &|c| stats_for(c), &label, has_can.as_ref()).into_iter().map(Value::Object).collect();
        let next = if more { list.last().map(|d| d["id"].clone()).unwrap_or(Value::Null) } else { Value::Null };
        ok(json!({ "drives": list, "more": more, "next": next, "gap": num(gap_min), "source": "clips", "driveData": dd.meta, "reading": dd.reading, "scanning": scanning, "indexing": indexing }))
    }

    fn set_work_limits(&self, body: &Value) -> Res {
        let empty = json!({});
        let next = match work_limits::parse_override(if body.is_null() { &empty } else { body }) {
            Ok(n) => n,
            Err(e) => return error(400, &e),
        };
        if let Err(e) = self.ctx.set_setting("work-limits", next.clone()) {
            // (not in force either: the limits in force are the ones kept)
            return refused(super::ctx::failed(e));
        }
        let picked = work_limits::pick_limits(self.resources.clone(), Some(&next));
        *self.limits.write().unwrap() = picked;
        let set = next.as_object().unwrap();
        let text = if set.is_empty() { "automatic".to_string() } else { set.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ") };
        self.ctx.audit(&format!("Background work limits set to {text}: {}", self.ctx.who()));
        ok(self.limits.read().unwrap().view())
    }

    /// The place fields of a page of recordings (when places are saved), to merge into each; an
    /// error when the saved places cannot be read.
    pub fn place_tags(&self, vid: &str, page: &[&crate::inventory::Recording]) -> Result<Option<Vec<Map<String, Value>>>, String> {
        let list = places::place_list(&*self.ctx)?;
        if list.is_empty() {
            return Ok(None);
        }
        let files = self.ctx.files(vid);
        // CAN Bridge GPS for the recordings CAN data covers (the car's keys, sorted)
        let has_can = self.ctx.has_can(vid)?;
        let mut keys = if has_can.is_some() { self.ctx.can_keys(vid) } else { Vec::new() };
        keys.sort();
        let tz = self.ctx.vehicle(vid).map(|v| v.timezone).unwrap_or_default();
        let mut shared = recording_place::Page::new(&self.speed_index, vid, files.as_ref());
        let events = self.spots.positions(&*self.ctx, vid, files.as_ref(), page);
        Ok(Some(page.iter().zip(events).map(|(rec, ev)| {
            let covered = has_can.as_ref().is_some_and(|f| f(&mut rec.clip_rels(), rec.start_key.as_deref()));
            let side = recording_place::CanSide { gps: &self.can_gps, keys: if covered { keys.clone() } else { Vec::new() }, tz: &tz };
            recording_place::tag(&mut shared, rec, ev, &list, Some(&side))
        }).collect()))
    }
}

fn with_body(req: &Req, f: impl FnOnce(&Value) -> Res) -> Res {
    match body_of(req) {
        Ok(b) => f(&b),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{self, Car};
    use super::*;

    fn call(v: &Arc<Viewer>, method: Method, path: &str, clip: &Path, headers: &[(header::HeaderName, &str)]) -> Res {
        let q = HashMap::from([("path".to_string(), clip.to_string_lossy().into_owned())]);
        let mut h = HeaderMap::new();
        for (k, val) in headers {
            h.insert(k.clone(), val.parse().unwrap());
        }
        v.route(&Req { method: &method, path, query: &q, headers: &h, body: &[] }).expect("a viewer route")
    }

    fn bytes(r: Res) -> Vec<u8> {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(axum::body::to_bytes(r.into_body(), usize::MAX)).unwrap().to_vec()
    }

    fn front_clip(car: &Car) -> std::path::PathBuf {
        let clip = car.root.join("TeslaCam/RecentClips/2026-01-01_08-00-00-front.mp4");
        std::fs::create_dir_all(clip.parent().unwrap()).unwrap();
        testkit::drive(&clip, &[10.0, 20.0], 37.0, -122.0);
        clip
    }

    #[test]
    fn telemetry_answers_a_matching_etag_from_the_clip_s_size_and_time_alone() {
        use std::os::unix::fs::PermissionsExt;
        let car = Car::new("telemetry-304");
        let clip = front_clip(&car);
        let v = Viewer::new(car.ctx.clone());
        let get = call(&v, Method::GET, "/api/telemetry", &clip, &[]);
        assert_eq!(get.status(), StatusCode::OK);
        let etag = get.headers()[header::ETAG].to_str().unwrap().to_string();
        let body = bytes(get);
        assert!(body.starts_with(b"{\"v\":1,\"frames\":[["), "{}", String::from_utf8_lossy(&body));
        // the cache swept and the clip unreadable: a matching ETag is still answered, so nothing
        // was read
        let cache = car.data.join("telemetry");
        std::fs::remove_dir_all(&cache).unwrap();
        std::fs::set_permissions(&clip, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&clip).is_ok() {
            // (permissions do not stop root)
            std::fs::set_permissions(&clip, std::fs::Permissions::from_mode(0o644)).unwrap();
            return;
        }
        let not_modified = call(&v, Method::GET, "/api/telemetry", &clip, &[(header::IF_NONE_MATCH, &etag)]);
        let in_a_list = call(&v, Method::GET, "/api/telemetry", &clip, &[(header::IF_NONE_MATCH, &format!("\"another\", {etag}"))]);
        let other = call(&v, Method::GET, "/api/telemetry", &clip, &[(header::IF_NONE_MATCH, "\"another\"")]);
        std::fs::set_permissions(&clip, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(not_modified.headers()[header::ETAG], etag.as_str());
        assert_eq!(in_a_list.status(), StatusCode::NOT_MODIFIED, "the ETag in a list");
        assert_eq!(other.status(), StatusCode::INTERNAL_SERVER_ERROR, "another ETag reads the clip");
        assert!(!cache.exists(), "nothing was cached");
        // readable again: the same body, cached once
        assert_eq!(bytes(call(&v, Method::GET, "/api/telemetry", &clip, &[])), body);
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1);
    }

    #[test]
    fn telemetry_every_8_is_a_thinner_answer_with_its_own_etag_and_its_own_cached_body() {
        let car = Car::new("telemetry-every");
        let clip = front_clip(&car); // (8 frames)
        testkit::drive(&clip, &[10.0, 20.0, 30.0, 40.0, 50.0], 37.0, -122.0); // (20)
        let v = Viewer::new(car.ctx.clone());
        let ask = |every: Option<&str>, etag: Option<&str>| {
            let mut q = HashMap::from([("path".to_string(), clip.to_string_lossy().into_owned())]);
            if let Some(e) = every {
                q.insert("every".into(), e.into());
            }
            let mut h = HeaderMap::new();
            if let Some(e) = etag {
                h.insert(header::IF_NONE_MATCH, e.parse().unwrap());
            }
            let r = v.route(&Req { method: &Method::GET, path: "/api/telemetry", query: &q, headers: &h, body: &[] }).expect("a viewer route");
            let etag = r.headers()[header::ETAG].to_str().unwrap().to_string();
            (r.status(), etag, bytes(r))
        };
        let kept = || std::fs::read_dir(car.data.join("telemetry")).unwrap().flatten().map(|e| std::fs::read(e.path()).unwrap()).collect::<Vec<_>>();
        // the thin answer first: it must not become the whole one's cached body
        let (status, thin_tag, thin) = ask(Some("8"), None);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kept(), [thin.clone()]);
        assert_eq!(ask(Some("8"), None), (StatusCode::OK, thin_tag.clone(), thin.clone()), "from its cached body");
        let (_, tag, whole) = ask(None, None);
        assert_ne!(thin_tag, tag);
        let (thin, all): (Value, Value) = (serde_json::from_slice(&thin).unwrap(), serde_json::from_slice(&whole).unwrap());
        let f = all["frames"].as_array().unwrap();
        assert_eq!(f.len(), 20);
        assert_eq!(thin, json!({ "v": 1, "every": 8, "frames": [f[0], f[8], f[16], f[19]] }));
        assert_eq!(ask(Some("8"), Some(&thin_tag)).0, StatusCode::NOT_MODIFIED);
        assert_eq!(ask(Some("8"), Some(&tag)).0, StatusCode::OK, "the whole answer's ETag");
        assert_eq!(ask(None, Some(&thin_tag)).0, StatusCode::OK, "the thin answer's ETag");
        // any other value: the whole answer
        for other in ["", "1", "9"] {
            assert_eq!(ask(Some(other), None), (StatusCode::OK, tag.clone(), whole.clone()), "{other}");
        }
        // the whole one is all that is kept once it is read: the line is made from it
        assert_eq!(kept(), [whole]);
    }

    #[test]
    fn a_page_s_events_are_read_together_and_give_the_same_tags_in_order() {
        let car = Car::new("place-tags");
        let dir = |i: usize| car.root.join(format!("SentryClips/2026-05-01_10-{i:02}-00"));
        let event = |i: usize, lat: f64| std::fs::write(dir(i).join("event.json"), json!({ "est_lat": lat.to_string(), "est_lon": "-74.1" }).to_string()).unwrap();
        for i in 0..40 {
            std::fs::create_dir_all(dir(i)).unwrap();
            std::fs::write(dir(i).join(format!("2026-05-01_10-{i:02}-00-front.mp4")), b"x").unwrap();
            // (every third at home, one that cannot be used, one without the file)
            match i {
                7 => std::fs::write(dir(i).join("event.json"), b"not json").unwrap(),
                8 => {}
                _ => event(i, if i % 3 == 0 { 40.5 } else { 50.0 + i as f64 / 10.0 }),
            }
        }
        car.scan();
        places::add(&*car.ctx, &json!({ "name": "Home", "lat": 40.5, "lon": -74.1 })).unwrap();
        let recs = car.ctx.recs.lock().unwrap()["v1"].clone();
        let page: Vec<&crate::inventory::Recording> = recs.iter().collect();
        assert_eq!(page.len(), 40);
        let v = Viewer::new(car.ctx.clone());
        let tags = v.place_tags("v1", &page).unwrap().unwrap();
        for (rec, tag) in page.iter().zip(&tags) {
            let i: usize = rec.start_key.as_deref().unwrap()[14..16].parse().unwrap();
            let home = i % 3 == 0;
            assert_eq!(tag.get("place"), Some(&if home { json!("Home") } else { Value::Null }), "{i}");
            assert_eq!(tag.get("placeSource") == Some(&json!("event")), i != 7 && i != 8, "{i}");
        }
        // one at a time (as each was read before): the same
        let alone = Viewer::new(car.ctx.clone());
        let single: Vec<_> = page.iter().flat_map(|r| alone.place_tags("v1", &[*r]).unwrap().unwrap()).collect();
        assert_eq!(tags, single);
        // again: nothing is read (the files are gone, the scan's list still has them)
        for i in (0..40).filter(|i| *i != 8) {
            std::fs::remove_file(dir(i).join("event.json")).unwrap();
        }
        assert_eq!(v.place_tags("v1", &page).unwrap().unwrap(), tags);
        // an event.json of another size is read again
        event(1, 40.5000001);
        car.scan();
        let recs = car.ctx.recs.lock().unwrap()["v1"].clone();
        let one = recs.iter().find(|r| r.start_key.as_deref() == Some("2026-05-01_10-01-00")).unwrap();
        assert_eq!(v.place_tags("v1", &[one]).unwrap().unwrap()[0]["place"], json!("Home"));
    }

    #[test]
    fn routes_whose_saved_places_cannot_be_read_answer_500_and_log_the_request() {
        let car = Car::new("places-routes");
        let v = Viewer::new(car.ctx.clone());
        let none = Path::new("");
        assert_eq!(call(&v, Method::GET, "/api/places", none, &[]).status(), StatusCode::OK);
        car.ctx.reads_fail.store(true, std::sync::atomic::Ordering::SeqCst);
        for path in ["/api/places", "/api/places/suggestions", "/api/vehicles/v1/event-map", "/api/vehicles/v1/drives"] {
            let r = call(&v, Method::GET, path, none, &[]);
            assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR, "{path}");
            assert_eq!(serde_json::from_slice::<Value>(&bytes(r)).unwrap(), json!({ "error": "Internal error" }), "{path}: not the database's own words");
        }
        let logged = car.ctx.logged.lock().unwrap().clone();
        assert_eq!(logged.len(), 4, "one line per failed request: {logged:?}");
        assert_eq!(logged[0], "GET /api/places: manager.db: database disk image is malformed");
        assert!(v.place_tags("v1", &[]).is_err(), "nor a page of recordings without their places");
    }

    #[test]
    fn drives_whose_can_tags_cannot_be_worked_out_answer_500() {
        let car = Car::new("drives-can");
        let v = Viewer::new(car.ctx.clone());
        let none = Path::new("");
        assert_eq!(call(&v, Method::GET, "/api/vehicles/v1/drives", none, &[]).status(), StatusCode::OK);
        car.ctx.can_fails.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(call(&v, Method::GET, "/api/vehicles/v1/drives", none, &[]).status(), StatusCode::INTERNAL_SERVER_ERROR, "not drives without their CAN tags");
    }

    /// The route's answer (JSON) with a query.
    fn get(v: &Arc<Viewer>, path: &str, query: &[(&str, &str)]) -> Value {
        let q: HashMap<String, String> = query.iter().map(|(k, x)| (k.to_string(), x.to_string())).collect();
        let r = v.route(&Req { method: &Method::GET, path, query: &q, headers: &HeaderMap::new(), body: &[] }).expect("a viewer route");
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        serde_json::from_slice(&bytes(r)).unwrap()
    }

    /// Clips in the footage, with what the speed index read of each (speeds, summary); None: not read yet.
    fn filmed(car: &Car, clips: &[(&str, Option<(Value, Value)>)]) {
        for (rel, _) in clips {
            let file = car.root.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"x").unwrap();
        }
        car.scan();
        let files = car.ctx.files.lock().unwrap().get("v1").cloned().unwrap();
        let mut days: HashMap<String, Map<String, Value>> = HashMap::new();
        for (rel, read) in clips {
            let Some((speeds, sum)) = read else { continue };
            let f = files.get(rel).unwrap();
            days.entry(f.day.to_string()).or_default().insert(rel.to_string(), json!([f.size, num(js::js_round(f.mtime_ms)), speeds, sum]));
        }
        let dir = car.data.join("speeds/v1");
        std::fs::create_dir_all(&dir).unwrap();
        for (day, entries) in days {
            std::fs::write(dir.join(format!("{day}.json")), Value::Object(entries).to_string()).unwrap();
        }
    }

    fn summary(brake: f64, top: f64, lat: f64) -> Value {
        json!({ "b": [1, brake], "t": null, "v": [0, top], "g": [[0, lat, -97.7]], "k": 2 })
    }

    #[test]
    fn a_saved_minute_counts_once_in_moments_and_driving() {
        let car = Car::new("once");
        let day = js::day_in_zone(js::now_ms(), "UTC");
        let minute = || Some((json!(vec![10; 60]), summary(5.0, 10.0, 30.0)));
        let recent = format!("RecentClips/{day}_10-00-00-front.mp4");
        let saved = format!("SavedClips/{day}_10-00-30/{day}_10-00-00-front.mp4");
        // (the car may stamp a copy a second later; this one was read without speeds)
        let sentry = format!("SentryClips/{day}_10-00-40/{day}_10-00-01-front.mp4");
        filmed(&car, &[(&recent, minute()), (&saved, minute()), (&sentry, Some((Value::Null, Value::Null)))]);
        let v = Viewer::new(car.ctx.clone());
        let m = get(&v, "/api/vehicles/v1/moments", &[("date", &day)]);
        assert_eq!(m["summary"], json!({ "distance": 600, "driving": 60, "top": 10 }));
        assert_eq!(m["moments"].as_array().unwrap().iter().map(|x| x["kind"].clone()).collect::<Vec<_>>(), vec![json!("brake"), json!("speed")]);
        assert_eq!((m["clips"].clone(), m["indexed"].clone()), (json!(3), json!(3)));
        // (two weeks, should a new one begin while this runs)
        let d = get(&v, "/api/vehicles/v1/driving", &[("weeks", "2")]);
        let sum = |k: &str| d["weeks"].as_array().unwrap().iter().map(|w| w[k].as_f64().unwrap()).sum::<f64>();
        assert_eq!((sum("distance"), sum("driving"), sum("hardBrakes"), sum("days")), (600.0, 60.0, 1.0, 1.0));
        let s = get(&v, "/api/vehicles/v1/speeds", &[("date", &day)]);
        assert_eq!(s["speeds"].as_object().unwrap().len(), 3, "the Viewer's speeds are there for every copy");
    }

    #[test]
    fn driving_after_midnight_counts_in_the_week_it_was_driven() {
        let car = Car::new("driving-midnight");
        let monday = js::monday(&js::day_in_zone(js::now_ms(), "UTC"));
        let sunday = js::add_days(&monday, -1);
        let minute = || Some((json!([10, 10]), summary(1.0, 10.0, 30.0)));
        let clips: Vec<String> = [(&sunday, "23-58"), (&sunday, "23-59"), (&monday, "00-00"), (&monday, "00-01")].iter().map(|(d, t)| format!("RecentClips/{d}_{t}-00-front.mp4")).collect();
        filmed(&car, &clips.iter().map(|c| (c.as_str(), minute())).collect::<Vec<_>>());
        let v = Viewer::new(car.ctx.clone());
        let d = get(&v, "/api/vehicles/v1/driving", &[("weeks", "3")]);
        let week = d["weeks"].as_array().unwrap().iter().find(|w| w["week"] == json!(monday)).unwrap();
        assert_eq!((week["distance"].clone(), week["driving"].clone(), week["days"].clone()), (json!(40), json!(4), json!(1)));
    }

    #[test]
    fn a_drive_in_another_time_zone_keeps_the_cameras_start_and_end() {
        let mut car = Car::new("drives-zone");
        Arc::get_mut(&mut car.ctx).unwrap().vehicles[0].timezone = "America/Chicago".into();
        *car.ctx.can.lock().unwrap() = vec!["k1".into()];
        let at = |lat: f64| Some((json!([10, 10]), summary(1.0, 10.0, lat)));
        let unseen = Some((json!([10, 10]), json!({ "b": null, "t": null, "v": [0, 10], "g": [], "k": 2 })));
        filmed(&car, &[
            // (the car's clock shows Mountain time: 14:30 there is 20:30 UTC, read as Central 19:30)
            ("RecentClips/2026-07-01_14-30-00-front.mp4", at(40.0)),
            // at home, CAN Bridge a few metres from the cameras; and one the cameras had no GPS on
            ("RecentClips/2026-07-02_08-00-00-front.mp4", at(41.0)),
            ("RecentClips/2026-07-03_08-00-00-front.mp4", unseen),
        ]);
        let dir = car.data.join("can-index/k1");
        std::fs::create_dir_all(&dir).unwrap();
        for (minute, lat) in [("20260701T1930", 39.0), ("20260702T1300", 41.0005), ("20260703T1300", 42.0)] {
            let m = json!({ "minute": minute, "signals": { "GPSLatitude04F": [[0, lat]], "GPSLongitude04F": [[0, -97.7]], "GPSAccuracy04F": [[0, 2]] } });
            std::fs::write(dir.join(format!("{minute}.json.gz")), crate::can::format::gzip(&m.to_string())).unwrap();
        }
        let v = Viewer::new(car.ctx.clone());
        let d = get(&v, "/api/vehicles/v1/drives", &[]);
        for (i, lat, what) in [(2, 40.0, "another drive's CAN data"), (1, 41.0005, "CAN Bridge's own"), (0, 42.0, "the only one there is")] {
            let x = &d["drives"][i];
            assert_eq!((x["from"]["lat"].as_f64(), x["to"]["lat"].as_f64()), (Some(lat), Some(lat)), "{what}");
        }
    }

    #[test]
    fn a_moment_after_midnight_is_on_the_day_its_recording_began() {
        let car = Car::new("midnight");
        let quiet = || Some((json!([10, 10]), summary(1.0, 10.0, 30.0)));
        filmed(&car, &[
            ("RecentClips/2026-03-01_23-58-00-front.mp4", quiet()),
            ("RecentClips/2026-03-01_23-59-00-front.mp4", quiet()),
            ("RecentClips/2026-03-02_00-00-00-front.mp4", quiet()),
            ("RecentClips/2026-03-02_00-01-00-front.mp4", Some((json!([10, 10]), summary(6.0, 10.0, 41.0)))),
        ]);
        let v = Viewer::new(car.ctx.clone());
        let first = get(&v, "/api/vehicles/v1/moments", &[("date", "2026-03-01")]);
        assert_eq!((first["moments"][0]["kind"].clone(), first["moments"][0]["clip"].clone()), (json!("brake"), json!("2026-03-02_00-01-00")));
        assert_eq!((first["clips"].clone(), first["indexed"].clone(), first["summary"]["distance"].clone()), (json!(4), json!(4), json!(80)));
        let next = get(&v, "/api/vehicles/v1/moments", &[("date", "2026-03-02")]);
        assert_eq!((next["moments"].clone(), next["clips"].clone(), next["summary"]["distance"].clone()), (json!([]), json!(0), json!(0)));
        let near = get(&v, "/api/places/near", &[("lat", "41"), ("lon", "-97.7")]);
        assert_eq!(near["results"].as_array().unwrap().len(), 1);
        assert_eq!((near["results"][0]["day"].clone(), near["results"][0]["clip"].clone()), (json!("2026-03-01"), json!("2026-03-02_00-01-00")));
    }

    #[test]
    fn drives_tell_clips_without_driving_data_from_clips_not_read_yet() {
        let car = Car::new("no-data");
        filmed(&car, &[("RecentClips/2026-03-01_08-00-00-front.mp4", Some((Value::Null, Value::Null))), ("RecentClips/2026-03-01_10-00-00-front.mp4", None)]);
        let v = Viewer::new(car.ctx.clone());
        let d = get(&v, "/api/vehicles/v1/drives", &[]);
        assert_eq!((d["drives"][0]["id"].clone(), d["drives"][0]["distance"].clone()), (json!("2026-03-01_10-00-00"), Value::Null));
        assert!(d["drives"][0].get("noData").is_none(), "not read yet");
        assert_eq!((d["drives"][1]["distance"].clone(), d["drives"][1]["noData"].clone()), (Value::Null, json!(true)));
    }

    #[test]
    fn recording_while_parked_splits_two_trips() {
        let none = || Some((Value::Null, Value::Null));
        let moving = || Some((json!(vec![10; 60]), summary(1.0, 10.0, 30.0)));
        // driving 08:00 to 08:29 and 17:00 to 17:29, parked (with the cameras on) between
        let clips: Vec<String> = (8 * 60..17 * 60 + 30).map(|m| format!("RecentClips/2026-03-02_{:02}-{:02}-00-front.mp4", m / 60, m % 60)).collect();
        let drove = |i: usize| i < 30 || i >= 9 * 60;
        let trips = |name: &str, data: &dyn Fn(usize) -> Option<(Value, Value)>| {
            let car = Car::new(name);
            let list: Vec<(&str, Option<(Value, Value)>)> = clips.iter().enumerate().map(|(i, c)| (c.as_str(), data(i))).collect();
            filmed(&car, &list);
            let v = Viewer::new(car.ctx.clone());
            let d = get(&v, "/api/vehicles/v1/drives", &[]);
            let list = d["drives"].as_array().unwrap().clone();
            list.iter().map(|x| (x["id"].as_str().unwrap()[11..16].to_string(), x["seconds"].as_f64().unwrap() / 60.0, x["noData"] == json!(true))).collect::<Vec<_>>()
        };
        assert_eq!(trips("parked-read", &|i| if drove(i) { moving() } else { none() }), vec![("17-00".to_string(), 30.0, false), ("08-00".to_string(), 30.0, false)]);
        // a car whose software writes no driving data: no way to tell, one trip as ever
        assert_eq!(trips("parked-old", &|_| none()), vec![("08-00".to_string(), 570.0, true)]);
        // not read yet: driving until it is known
        assert_eq!(trips("parked-unread", &|i| if drove(i) { moving() } else { None }), vec![("08-00".to_string(), 570.0, false)]);
    }

    #[test]
    fn trips_newer_than_sentry_usb_s_drive_data_are_listed_from_the_clips() {
        use std::os::unix::fs::MetadataExt;
        let car = Car::new("usb-newer");
        let moving = || Some((json!([10, 10]), summary(1.0, 10.0, 30.0)));
        let parked = || Some((Value::Null, Value::Null));
        filmed(&car, &[
            // (from before Sentry USB had its drive data)
            ("RecentClips/2026-01-01_08-00-00-front.mp4", moving()),
            ("RecentClips/2026-03-01_09-00-00-front.mp4", moving()),
            // (parked after that drive, not read yet: no trip)
            ("RecentClips/2026-03-01_09-01-00-front.mp4", None),
            // (still parked, read: the car wrote no driving data)
            ("RecentClips/2026-03-01_09-30-00-front.mp4", parked()),
            ("RecentClips/2026-03-01_09-31-00-front.mp4", parked()),
            ("RecentClips/2026-03-03_10-00-00-front.mp4", moving()),
            ("RecentClips/2026-03-03_12-00-00-front.mp4", moving()),
        ]);
        // the drive data as it was read before: it ends on the first day
        let file = car.root.join(drive_data::FILE);
        std::fs::write(&file, b"{}").unwrap();
        let md = std::fs::metadata(&file).unwrap();
        let stamp = format!("{}/{}", md.len(), num(js::js_round(crate::scanner::ms_of(md.mtime(), md.mtime_nsec()))));
        let route = json!({ "file": "RecentClips/2026-03-01_09-00-00-front.mp4", "points": [[30.0, -97.7], [30.005, -97.7]], "speeds": [10, 10] });
        let clips = drive_data::finish_clips(vec![drive_data::reduce_route(&route).unwrap()]);
        std::fs::create_dir_all(car.data.join("drive-data")).unwrap();
        std::fs::write(car.data.join("drive-data/v1.json"), json!({ "v": 1, "stamp": stamp, "routes": 1, "used": 1, "clips": clips, "tags": {} }).to_string()).unwrap();

        let v = Viewer::new(car.ctx.clone());
        let ids = |d: &Value| d["drives"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let all = get(&v, "/api/vehicles/v1/drives", &[]);
        assert_eq!(all["source"], json!("sentry-usb"));
        assert_eq!(ids(&all), vec!["2026-03-03_12-00-00", "2026-03-03_10-00-00", "2026-03-01_09-00-00", "2026-01-01_08-00-00"]);
        assert_eq!((all["drives"][0]["source"].clone(), all["drives"][2].get("source"), all["drives"][3]["source"].clone()), (json!("clips"), None, json!("clips")));
        // a page at a time, across both
        let mut got = Vec::new();
        let mut before = String::new();
        for left in [true, true, true, false] {
            let page = get(&v, "/api/vehicles/v1/drives", &[("limit", "1"), ("before", &before)]);
            assert_eq!(page["more"], json!(left));
            got.extend(ids(&page));
            before = page["next"].as_str().unwrap_or("").to_string();
        }
        assert_eq!(got, ids(&all));
    }

    #[test]
    fn a_head_for_scrub_previews_makes_nothing() {
        let car = Car::new("scrub-head");
        let clip = front_clip(&car);
        let v = Viewer::new(car.ctx.clone());
        let head = call(&v, Method::HEAD, "/api/scrub", &clip, &[]);
        assert_eq!(head.status(), StatusCode::OK);
        assert!(head.headers().get(header::CONTENT_LENGTH).is_none());
        assert!(!car.data.join("scrub").exists(), "nothing made, queued or prepared");
        // a grid made already: its length
        let grid = v.scrub.cache_path_for(&clip).unwrap();
        std::fs::create_dir_all(grid.parent().unwrap()).unwrap();
        std::fs::write(&grid, b"jpeg").unwrap();
        let head = call(&v, Method::HEAD, "/api/scrub", &clip, &[]);
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(head.headers()[header::CONTENT_LENGTH], "4");
    }
}
