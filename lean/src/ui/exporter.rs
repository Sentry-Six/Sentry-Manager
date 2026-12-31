//! server/exporter.js: a stretch of footage (from a start in one clip to an
//! end in the same or a later one) rendered on the server into one MP4: the
//! cameras in a grid, or one camera, with the date, time and speed burned in.
//! One export at a time (others wait); the file is kept in <data>/exports for
//! a day. Each clip's part is rendered on its own with ffmpeg (inputs seeked
//! to the part, the overlay from an ASS file), then the parts are joined
//! without encoding again. A finished export's details are kept beside its
//! file (<id>.json), so it is still listed and downloaded after a restart.

use super::ctx::{Level, UiCtx, VehicleRef};
use super::js;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const CAMS: [&str; 6] = ["front", "back", "left_repeater", "right_repeater", "left_pillar", "right_pillar"];
pub fn cam_name(c: &str) -> &'static str {
    match c {
        "front" => "Front",
        "back" => "Rear",
        "left_repeater" => "Left repeater",
        "right_repeater" => "Right repeater",
        "left_pillar" => "Left pillar",
        "right_pillar" => "Right pillar",
        _ => "undefined",
    }
}
const GRID6: [&str; 6] = ["left_pillar", "front", "right_pillar", "left_repeater", "back", "right_repeater"];
const GRID4: [&str; 4] = ["front", "back", "left_repeater", "right_repeater"];
const TILE_W: i64 = 640;
const TILE_H: i64 = 480;
const FPS: i64 = 30;
pub const MAX_SECONDS: f64 = 3600.0;
/// An "each" export renders the stretch once per camera: up to this much video in all
pub const MAX_EACH_SECONDS: f64 = 3.0 * 3600.0;
pub const MAX_CLIPS: usize = 120;
const KEEP_MS: f64 = 24.0 * 3600.0 * 1000.0;
const KEEP_FILES: usize = 10;
/// Finished, failed, cancelled and expired exports listed at most (the newest)
const KEEP_LISTED: usize = 50;
/// Exports waiting or running at most: of one account, and of all of them together
const MAX_OPEN_EACH: usize = 10;
const MAX_OPEN_ALL: usize = 30;
/// Exports leave this much of the disk free for the server's own data (less on a small disk: kept_free)
const KEEP_FREE: f64 = 1e9;
/// This much of a video is rendered before its size is judged against the disk's room.
const ROOM_CHECK_SECONDS: f64 = 60.0;
/// What the time not rendered yet takes at the least, of the size so far: the
/// encoders keep the quality, so parked or dark minutes are far smaller than a
/// drive by day. Only an export that can't fit even so is stopped early.
const ROOM_LEAST: f64 = 0.1;
/// Less footage than this (a frame and a half) is none: ffmpeg may give no picture from it
const MIN_PART: f64 = 1.5 / FPS as f64;
/// How long reading one camera file's picture size and length may take
const PROBE_LIMIT: Duration = Duration::from_secs(20);
pub const GPU_ENCODERS: [&str; 3] = ["h264_nvenc", "h264_qsv", "h264_vaapi"];
/// How long an export waits for a footage share that went away
const SHARE_WAIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 300 });
/// What an export answers when the share did not come back
const SHARE_GONE: &str = "the footage share went away during the export. Start the export again once the share is back.";
/// How often one part is rendered again after the share failed while it was read
const PART_RETRIES: u32 = 3;

/// A refusal of the request (400, shown as written).
#[derive(Debug, Clone, PartialEq)]
pub struct ExportError(pub String);

#[derive(Debug, Clone, Copy)]
struct KeyParts {
    y: i32,
    mo: u32,
    d: u32,
    h: u32,
    mi: u32,
    s: u32,
}

fn key_parts(key: &str) -> Option<KeyParts> {
    let b = key.as_bytes();
    if b.len() != 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'_' || b[13] != b'-' || b[16] != b'-' {
        return None;
    }
    let d = |a: usize, z: usize| -> Option<u32> { key.get(a..z).filter(|s| s.bytes().all(|c| c.is_ascii_digit())).and_then(|s| s.parse().ok()) };
    Some(KeyParts { y: d(0, 4)? as i32, mo: d(5, 7)?, d: d(8, 10)?, h: d(11, 13)?, mi: d(14, 16)?, s: d(17, 19)? })
}

/// Date.UTC with JavaScript's overflow (month 13, day 0, hour 25 roll over).
fn utc_ms(p: KeyParts) -> i64 {
    let mut y = p.y as i64;
    let mut m = p.mo as i64 - 1;
    y += m.div_euclid(12);
    m = m.rem_euclid(12);
    let first = chrono::NaiveDate::from_ymd_opt(y as i32, m as u32 + 1, 1).unwrap_or_default();
    let days = first.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis();
    days + (p.d as i64 - 1) * 86_400_000 + p.h as i64 * 3_600_000 + p.mi as i64 * 60_000 + p.s as i64 * 1000
}

/// "2026-11-03 10:00:05 AM" (or 24-hour) for a clip key plus seconds.
pub fn wall_at(key: &str, seconds: f64, clock24: bool) -> String {
    let Some(p) = key_parts(key) else { return String::new() };
    let ms = utc_ms(p) + (seconds.floor() as i64) * 1000;
    let Some(t) = chrono::DateTime::from_timestamp_millis(ms) else { return String::new() };
    use chrono::{Datelike, Timelike};
    let date = format!("{}-{:02}-{:02}", t.year(), t.month(), t.day());
    let h = t.hour();
    let clock = if clock24 {
        format!("{:02}:{:02}:{:02}", h, t.minute(), t.second())
    } else {
        format!("{}:{:02}:{:02} {}", if h % 12 == 0 { 12 } else { h % 12 }, t.minute(), t.second(), if h < 12 { "AM" } else { "PM" })
    };
    format!("{date} {clock}")
}

#[derive(Debug, Clone)]
pub struct Clip {
    pub key: String,
    /// camera -> path, in the order the request gave them
    pub files: Vec<(String, String)>,
    pub from: f64,
    pub to: f64,
    /// How many seconds before its name it starts (the car names some clips late)
    pub late: u32,
}

impl Clip {
    pub fn file(&self, cam: &str) -> Option<&str> {
        self.files.iter().find(|(c, _)| c == cam).map(|(_, p)| p.as_str())
    }
    /// The date and time this many seconds into the clip.
    fn time_at(&self, seconds: f64, clock24: bool) -> String {
        wall_at(&self.key, seconds - self.late as f64, clock24)
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub clips: Vec<Clip>,
    pub camera: String,
    pub units: String,
    pub seconds: f64,
    pub privacy: bool,
}

/// Check a request and put it in order.
pub fn normalize(body: &Value) -> Result<Request, ExportError> {
    let e = |s: String| Err(ExportError(s));
    let clips: &[Value] = body.get("clips").and_then(Value::as_array).map_or(&[], |a| a.as_slice());
    if clips.is_empty() {
        return e("Choose a start and an end first.".into());
    }
    if clips.len() > MAX_CLIPS {
        return e(format!("An export can cover up to {MAX_CLIPS} clips (two hours of footage); choose a shorter stretch."));
    }
    let mut out = Vec::new();
    for (i, c) in clips.iter().enumerate() {
        let key = c.get("key").map(js::string).unwrap_or_else(|| "undefined".into());
        if c.get("key").is_none() || c.get("key").is_some_and(Value::is_null) || key_parts(&key).is_none() {
            return e(format!("Clip {} has no valid time.", i + 1));
        }
        let mut files = Vec::new();
        if let Some(Value::Object(f)) = c.get("files") {
            for (cam, p) in f {
                if let Some(p) = p.as_str().filter(|p| !p.is_empty()) {
                    if CAMS.contains(&cam.as_str()) {
                        files.push((cam.clone(), p.to_string()));
                    }
                }
            }
        }
        if files.is_empty() {
            return e(format!("The clip at {} has no video.", wall_at(&key, 0.0, false)));
        }
        let from = js::number(c.get("from"));
        let to = js::number(c.get("to"));
        if !from.is_finite() || !to.is_finite() || from < 0.0 || to > 600.0 || to - from < 0.5 {
            return e(format!("The clip at {} has no time to export.", wall_at(&key, 0.0, false)));
        }
        out.push(Clip { key, files, from, to, late: 0 });
    }
    let seconds: f64 = out.iter().map(|c| c.to - c.from).sum();
    if seconds > MAX_SECONDS {
        return e("An export can be up to 60 minutes long; choose a shorter stretch.".into());
    }
    let camera = match body.get("camera") {
        None => "grid".to_string(),
        Some(Value::String(s)) if s == "grid" => "grid".into(),
        Some(Value::String(s)) if s == "each" => "each".into(),
        Some(v) => js::string(v),
    };
    if camera != "grid" && camera != "each" && !CAMS.contains(&camera.as_str()) {
        return e("Choose all cameras, each camera on its own, or one camera.".into());
    }
    if camera != "grid" && camera != "each" && !out.iter().any(|c| c.file(&camera).is_some()) {
        return e(format!("None of these clips has the {} camera.", cam_name(&camera)));
    }
    if camera == "each" {
        let n = cams_of(&out).len().max(1);
        if seconds * n as f64 > MAX_EACH_SECONDS {
            let mins = (MAX_EACH_SECONDS / n as f64 / 60.0).floor();
            return e(format!("Each camera on its own makes {n} videos: up to {mins} minutes for {n} cameras. Choose a shorter stretch, or all cameras in one video."));
        }
    }
    let units = if body.get("units").and_then(Value::as_str) == Some("kmh") { "kmh" } else { "mph" };
    // privacy: no speed in the picture and no hidden details in the file
    let privacy = body.get("privacy") == Some(&Value::Bool(true));
    Ok(Request { clips: out, camera, units: units.into(), seconds, privacy })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub cams: Vec<String>,
    pub cols: i64,
    pub rows: i64,
    pub w: Option<i64>,
    pub h: Option<i64>,
}

/// The picture: one camera, or a grid of the cameras these clips have.
pub fn layout_for(clips: &[Clip], camera: &str) -> Layout {
    if camera != "grid" {
        return Layout { cams: vec![camera.into()], cols: 1, rows: 1, w: None, h: None };
    }
    let pillars = clips.iter().any(|c| c.file("left_pillar").is_some() || c.file("right_pillar").is_some());
    let cams: Vec<String> = if pillars { GRID6.iter().map(|s| s.to_string()).collect() } else { GRID4.iter().map(|s| s.to_string()).collect() };
    let cols = if pillars { 3 } else { 2 };
    Layout { cams, cols, rows: 2, w: Some(cols * TILE_W), h: Some(2 * TILE_H) }
}

fn ass_escape(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '{' | '}' | '\\')).collect()
}

fn ass_time(t: f64) -> String {
    let cs = js::round(t * 100.0).max(0.0) as i64;
    let h = cs / 360_000;
    let m = (cs % 360_000) / 6000;
    let s = (cs % 6000) / 100;
    format!("{h}:{m:02}:{s:02}.{:02}", cs % 100)
}

fn dim(v: Option<i64>) -> String {
    v.map_or("null".into(), |x| x.to_string())
}

/// The overlay for one clip's part (speeds: m/s for each second of the clip).
pub fn overlay_ass(clip: &Clip, speeds: Option<&[Option<f64>]>, units: &str, clock24: bool, width: Option<i64>, height: Option<i64>, layout: &Layout) -> String {
    let hf = height.map_or(f64::NAN, |h| h as f64);
    let size_f = js::round(hf * 0.035);
    let size = if size_f.is_nan() { f64::NAN } else { size_f.max(16.0) };
    let small = if size.is_nan() { f64::NAN } else { js::round(size * 0.7).max(13.0) };
    let n = |x: f64| js::number_string(x);
    let mut lines: Vec<String> = vec![
        "[Script Info]".into(),
        "ScriptType: v4.00+".into(),
        format!("PlayResX: {}", dim(width)),
        format!("PlayResY: {}", dim(height)),
        "WrapStyle: 2".into(),
        "ScaledBorderAndShadow: yes".into(),
        "".into(),
        "[V4+ Styles]".into(),
        "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding".into(),
        format!(
            "Style: Bar,DejaVu Sans,{},&H00FFFFFF,&H00FFFFFF,&H99000000,&H99000000,1,0,0,0,100,100,0,0,3,{},0,1,{},0,{},1",
            n(size),
            n(js::round(size * 0.35)),
            n(js::round(size * 0.6)),
            n(js::round(size * 0.6))
        ),
        format!("Style: Cam,DejaVu Sans,{},&H00FFFFFF,&H00FFFFFF,&H99000000,&H99000000,1,0,0,0,100,100,0,0,3,{},0,7,0,0,0,1", n(small), n(js::round(small * 0.3))),
        "".into(),
        "[Events]".into(),
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text".into(),
    ];
    let dur = clip.to - clip.from;
    let mut sec = clip.from.floor();
    while sec < clip.to {
        let a = (sec - clip.from).max(0.0);
        let b = dur.min(sec + 1.0 - clip.from);
        if b > a {
            let v = speeds.and_then(|s| s.get(sec as usize).copied().flatten()).filter(|v| v.is_finite());
            let speed = v.map_or(String::new(), |v| {
                let mps = if units == "kmh" { 3.6 } else { 2.23694 };
                format!("   {} {}", n(js::round(v.abs() * mps)), if units == "mph" { "mph" } else { "km/h" })
            });
            lines.push(format!("Dialogue: 0,{},{},Bar,,0,0,0,,{}{}", ass_time(a), ass_time(b), ass_escape(&clip.time_at(sec, clock24)), ass_escape(&speed)));
        }
        sec += 1.0;
    }
    if layout.cols > 1 || layout.rows > 1 {
        for (i, cam) in layout.cams.iter().enumerate() {
            let i = i as i64;
            let x = (i % layout.cols) * TILE_W + 8;
            let y = (i / layout.cols) * TILE_H + 8;
            lines.push(format!("Dialogue: 0,{},{},Cam,,0,0,0,,{{\\pos({x},{y})}}{}", ass_time(0.0), ass_time(dur), ass_escape(cam_name(cam))));
        }
    }
    format!("{}\n", lines.join("\n"))
}

struct Encoder {
    pre: &'static [&'static str],
    tail: &'static str,
    args: &'static [&'static str],
}

const VAAPI_DEVICE: &str = "/dev/dri/renderD128";

fn encoder(name: &str) -> Option<Encoder> {
    Some(match name {
        "libx264" => Encoder { pre: &[], tail: "format=yuv420p", args: &["-c:v", "libx264", "-preset", "veryfast", "-crf", "23"] },
        "h264_nvenc" => Encoder { pre: &[], tail: "format=yuv420p", args: &["-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "23", "-b:v", "0"] },
        "h264_qsv" => Encoder { pre: &[], tail: "format=nv12", args: &["-c:v", "h264_qsv", "-global_quality", "23"] },
        "h264_vaapi" => Encoder { pre: &["-vaapi_device", VAAPI_DEVICE], tail: "format=nv12,hwupload", args: &["-c:v", "h264_vaapi", "-rc_mode", "CQP", "-qp", "23"] },
        _ => return None,
    })
}

/// ffmpeg's arguments for one clip's part (run in the work folder).
pub fn part_args(clip: &Clip, layout: &Layout, ass_name: &str, out_name: &str, enc_name: &str) -> Vec<String> {
    let dur = clip.to - clip.from;
    let enc = encoder(enc_name).unwrap_or_else(|| encoder("libx264").unwrap());
    let s = |x: &str| x.to_string();
    let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-progress", "pipe:1", "-nostats"].iter().map(|x| s(x)).collect();
    args.extend(enc.pre.iter().map(|x| s(x)));
    let mut filters = Vec::new();
    let mut tiles = Vec::new();
    for (i, cam) in layout.cams.iter().enumerate() {
        match clip.file(cam) {
            Some(file) => args.extend([s("-ss"), js::to_fixed(clip.from, 3), s("-t"), js::to_fixed(dur, 3), s("-i"), s(file)]),
            // a camera this clip lacks: a black tile
            // (one camera alone: black at that video's own size, so its parts still join)
            None => {
                let (w, h) = if layout.cols == 1 && layout.rows == 1 { (layout.w.unwrap_or(TILE_W), layout.h.unwrap_or(TILE_H)) } else { (TILE_W, TILE_H) };
                args.extend([s("-f"), s("lavfi"), s("-t"), js::to_fixed(dur, 3), s("-i"), format!("color=c=black:s={w}x{h}:r={FPS}")])
            }
        }
        // (a file that ends before the part does is black from there, so every video is as long as the part)
        let pad = if clip.file(cam).is_some() { format!(",tpad=stop_duration={}", js::to_fixed(dur, 3)) } else { String::new() };
        if layout.cols == 1 && layout.rows == 1 {
            // (every part the same size, so they join into one video)
            let size = match (layout.w, layout.h) {
                (Some(w), Some(h)) => format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2"),
                _ => "scale=w='min(iw,1920)':h=-2".into(),
            };
            filters.push(format!("[{i}:v]{size},setsar=1,fps={FPS}{pad}[v{i}]"));
        } else {
            filters.push(format!("[{i}:v]scale={TILE_W}:{TILE_H}:force_original_aspect_ratio=decrease,pad={TILE_W}:{TILE_H}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={FPS}{pad}[v{i}]"));
        }
        tiles.push(format!("[v{i}]"));
    }
    let mut last = "v0".to_string();
    if tiles.len() > 1 {
        let pos: Vec<String> = (0..layout.cams.len() as i64).map(|i| format!("{}_{}", (i % layout.cols) * TILE_W, (i / layout.cols) * TILE_H)).collect();
        filters.push(format!("{}xstack=inputs={}:layout={}:fill=black[grid]", tiles.join(""), tiles.len(), pos.join("|")));
        last = "grid".into();
    }
    filters.push(format!("[{last}]subtitles={ass_name},{}[out]", enc.tail));
    args.extend([s("-filter_complex"), filters.join(";"), s("-map"), s("[out]"), s("-t"), js::to_fixed(dur, 3), s("-an")]);
    args.extend(enc.args.iter().map(|x| s(x)));
    args.extend([s("-r"), FPS.to_string(), s("-movflags"), s("+faststart"), s(out_name)]);
    args
}

pub fn clock_len(s: f64) -> String {
    let t = js::round(s) as i64;
    let h = t / 3600;
    let m = (t % 3600) / 60;
    let sec = t % 60;
    if h != 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") }
}

pub fn mb(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{} GB", js::to_fixed(b / 1e9, 1))
    } else {
        format!("{} MB", js::number_string(js::round(b / 1e6).max(1.0)))
    }
}

/// What an export stopped by a full disk answers inside the exporter; room_error words it for people.
const NO_ROOM: &str = "no room on the disk";

/// A write error here: NO_ROOM when the disk (or its quota) is full.
fn io_error(e: std::io::Error) -> String {
    if matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) {
        NO_ROOM.into()
    } else {
        e.to_string()
    }
}

/// Whether ffmpeg stopped because dir's disk is full: it says so in any of its
/// lines, or (some of its messages name only what came of it) nothing is left.
fn stopped_by_full_disk(stderr: &str, dir: &Path) -> bool {
    stderr.contains("No space left on device") || stderr.contains("Disk quota exceeded") || crate::can::util::free_bytes(dir).is_some_and(|f| f < 256.0 * 1024.0)
}

/// Whether ffmpeg, which takes a read error for the end of the file, says the share failed it.
fn read_failed(stderr: &str) -> bool {
    ["Input/output error", "Host is down", "No route to host", "Stale file handle", "Transport endpoint is not connected", "Connection timed out", "Connection reset", "Resource temporarily unavailable"].iter().any(|m| stderr.contains(m))
}

/// The cameras ffmpeg found damaged in a part (their labels), from what it said though it went on
/// to the end: by its input's number or its file's name, else the only one drawn. None: nothing
/// was damaged; empty: it cannot be told which.
fn damaged_cams(stderr: &str, clip: &Clip, layout: &Layout) -> Option<Vec<&'static str>> {
    let bad: Vec<&str> = stderr.lines().filter(|l| read_failed(l) || ["partial file", "Error during demuxing", "Invalid NAL unit size"].iter().any(|m| l.contains(m))).collect();
    if bad.is_empty() {
        return None;
    }
    if let [(cam, _)] = clip.files.as_slice() {
        return Some(vec![cam_name(cam)]);
    }
    let named = |i: usize, cam: &String| clip.file(cam).is_some_and(|f| bad.iter().any(|l| l.contains(f) || l.contains(&format!("in#{i}/"))));
    Some(layout.cams.iter().enumerate().filter(|(i, cam)| named(*i, cam)).map(|(_, cam)| cam_name(cam)).collect())
}

/// The room an export takes on the disk at its fullest, from the part made so
/// far: `bytes` for `seconds` of this video's `total`, `later` videos of the
/// same length still to come after it, and the time not made yet taking `share`
/// of the rate so far. Each video is there twice while it is joined.
fn room_taken(bytes: f64, seconds: f64, total: f64, later: f64, share: f64) -> f64 {
    let rate = bytes / seconds * share;
    let video = bytes + rate * (total - seconds).max(0.0);
    if later > 0.0 {
        // this one and all but the last are finished files by then
        (video + (later + 1.0) * rate * total).max(2.0 * video)
    } else {
        2.0 * video
    }
}

/// What exports leave free on a disk of this size.
fn kept_free(total: f64) -> f64 {
    KEEP_FREE.min(total * 0.02)
}

/// Bytes free for this process on dir's disk, and how many of them exports leave free. None when it cannot be told.
fn disk_room(dir: &Path) -> Option<(f64, f64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 || s.f_blocks == 0 {
        return None;
    }
    let block = s.f_frsize as f64;
    Some((s.f_bavail as f64 * block, kept_free(s.f_blocks as f64 * block)))
}

/// NO_ROOM (or "NO_ROOM:<bytes it takes>") in plain words; room: what the disk has once the
/// unfinished videos are gone, and what exports leave free of it.
fn room_error(e: &str, room: Option<(f64, f64)>) -> String {
    let need = e.strip_prefix(NO_ROOM).and_then(|r| r.strip_prefix(':')).and_then(|n| n.parse::<f64>().ok());
    if let (Some(n), Some((free, kept))) = (need, room) {
        // (it would fit, but not beside what the server needs)
        if n <= free {
            return format!("not enough room on the disk with the server's data folder. {} is free there, and {} must stay free for the server itself. Free some space there, or choose a shorter stretch.", mb(free as u64), mb(kept as u64));
        }
    }
    let free = room.map(|(f, _)| mb(f as u64));
    let what = match (need, free) {
        (Some(n), Some(f)) => format!("not enough room on the disk with the server's data folder. This export needs about {} there while it is made, and {f} is free", mb(n as u64)),
        (Some(n), None) => format!("not enough room on the disk with the server's data folder. This export needs about {} there while it is made", mb(n as u64)),
        (None, Some(f)) => format!("the disk with the server's data folder is full ({f} free now that the unfinished video is gone). A video needs about twice its own size there while it is made"),
        (None, None) => "the disk with the server's data folder is full. A video needs about twice its own size there while it is made".into(),
    };
    format!("{what}. Free some space there, or choose a shorter stretch.")
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

struct Export {
    id: String,
    /// The account that asked for it (not known for one from before a restart)
    by: Option<String>,
    vehicle_id: String,
    req: Request,
    state: String,
    done_seconds: f64,
    name: String,
    title: String,
    file: PathBuf,
    created_at: f64,
    finished_at: Option<f64>,
    job_id: Value,
    error: Option<String>,
    notes: Vec<String>,
    bytes: u64,
    cancel: bool,
    pid: Option<u32>,
    encoder: Option<String>,
    /// How many videos are rendered (the cameras, for "each"; else 1): progress counts them all
    passes: f64,
    /// "each": one file per camera, in CAMS order
    files: Vec<CamFile>,
    /// How many seconds the video has (clips that end early make it shorter than asked)
    made: f64,
    /// What ffprobe said of each camera file, asked once per export
    probes: HashMap<String, Option<Probe>>,
}

/// One camera file's picture size, and how long it runs when it says so.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Probe {
    w: i64,
    h: i64,
    seconds: Option<f64>,
}

#[derive(Debug, Clone)]
struct CamFile {
    camera: String,
    name: String,
    path: PathBuf,
    bytes: u64,
}

/// The cameras an "each" export renders: those any of its clips has, in CAMS order.
pub fn cams_of(clips: &[Clip]) -> Vec<String> {
    CAMS.iter().filter(|c| clips.iter().any(|k| k.file(c).is_some())).map(|c| c.to_string()).collect()
}

/// "Sentry Car 2026-12-10 15-16-48.mp4" -> "Sentry Car 2026-12-10 15-16-48 Front.mp4"
fn cam_file_name(name: &str, cam: &str) -> String {
    format!("{} {}.mp4", name.strip_suffix(".mp4").unwrap_or(name), cam_name(cam))
}

fn public(x: &Export) -> Value {
    let passes = x.passes.max(1.0);
    let done = x.req.seconds.min(x.done_seconds / passes);
    let mut v = json!({
        "id": x.id, "vehicleId": x.vehicle_id, "state": x.state, "seconds": js::num(x.req.seconds), "done": js::num(done),
        "progress": if x.req.seconds != 0.0 { js::num((x.done_seconds / (x.req.seconds * passes)).min(1.0)) } else { json!(0) },
        "bytes": x.bytes, "error": x.error, "name": x.name, "title": x.title, "notes": x.notes,
        "createdAt": js::num(x.created_at), "finishedAt": x.finished_at.map(js::num), "jobId": x.job_id
    });
    if x.req.camera == "each" {
        v["camera"] = json!("each");
        v["files"] = Value::Array(x.files.iter().map(|f| json!({ "camera": f.camera, "label": cam_name(&f.camera), "name": f.name, "bytes": f.bytes })).collect());
    }
    v
}

/// Every file an export left on disk.
fn remove_files(x: &Export) {
    let _ = std::fs::remove_file(&x.file);
    let _ = std::fs::remove_file(record_file(&x.file));
    for f in &x.files {
        let _ = std::fs::remove_file(&f.path);
    }
}

/// <id>.mp4 -> <id>.json: a finished export's details, beside its file
fn record_file(file: &Path) -> PathBuf {
    file.with_extension("json")
}

/// What is kept of a finished export.
fn record_of(x: &Export) -> Value {
    json!({
        "id": x.id, "vehicleId": x.vehicle_id, "camera": x.req.camera, "seconds": js::num(x.req.seconds), "name": x.name, "title": x.title, "notes": x.notes,
        "bytes": x.bytes, "createdAt": js::num(x.created_at), "finishedAt": x.finished_at.map(js::num), "jobId": x.job_id,
        "files": x.files.iter().map(|f| json!({ "camera": f.camera, "name": f.name, "bytes": f.bytes })).collect::<Vec<_>>()
    })
}

/// Written whole or not at all: a temporary file, synced, then renamed.
fn save_record(file: &Path, record: &Value) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = file.with_extension("json.tmp");
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(record.to_string().as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, file)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// The finished exports whose files are in dir, oldest first.
fn load_finished(dir: &Path) -> Vec<Export> {
    let mut ids: HashMap<String, Vec<String>> = HashMap::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let id = name.split(|c: char| c == '.' || c == '-').next().unwrap_or("").to_string();
        if id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit()) {
            ids.entry(id).or_default().push(name);
        }
    }
    let mut out: Vec<Export> = ids.iter().filter_map(|(id, names)| finished_export(dir, id, names)).collect();
    out.sort_by(|a, b| a.finished_at.partial_cmp(&b.finished_at).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// One finished export from its files: as its record tells it, or (made before records were kept,
/// or its record is damaged) from the videos alone. None when a video is missing or cut off.
fn finished_export(dir: &Path, id: &str, names: &[String]) -> Option<Export> {
    let file = dir.join(format!("{id}.mp4"));
    let video = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file());
    let cam_path = |cam: &str| dir.join(format!("{id}-{cam}.mp4"));
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let record = crate::can::util::read_json(&record_file(&file)).filter(|r| js::finite(r.get("finishedAt")).is_some() && r.get("name").is_some_and(Value::is_string));
    let mut files: Vec<CamFile> = Vec::new();
    let camera: String;
    let bytes: u64;
    let finished_at: f64;
    if let Some(r) = &record {
        camera = text(r, "camera");
        if camera == "each" {
            for f in r.get("files").and_then(Value::as_array).into_iter().flatten() {
                let cam = text(f, "camera");
                if !CAMS.contains(&cam.as_str()) {
                    continue;
                }
                let path = cam_path(&cam);
                if let Some(m) = video(&path).filter(|m| f.get("bytes").and_then(Value::as_u64) == Some(m.len())) {
                    files.push(CamFile { camera: cam, name: text(f, "name"), path, bytes: m.len() });
                }
            }
            bytes = files.iter().map(|f| f.bytes).sum();
        } else {
            bytes = video(&file).map(|m| m.len()).filter(|n| r.get("bytes").and_then(Value::as_u64) == Some(*n))?;
        }
        finished_at = js::finite(r.get("finishedAt"))?;
    } else if let Some(m) = video(&file) {
        camera = "grid".into();
        bytes = m.len();
        finished_at = crate::can::util::mtime_ms(&m);
    } else {
        camera = "each".into();
        let unfinished = names.iter().any(|n| n.ends_with(".work"));
        let mut last = 0.0_f64;
        for cam in CAMS {
            let path = cam_path(cam);
            let Some(m) = video(&path) else { continue };
            if unfinished {
                // (the server stopped while it was being made: not every camera is there)
                let _ = std::fs::remove_file(&path);
                continue;
            }
            last = last.max(crate::can::util::mtime_ms(&m));
            files.push(CamFile { camera: cam.into(), name: cam_file_name("Sentry export.mp4", cam), path, bytes: m.len() });
        }
        bytes = files.iter().map(|f| f.bytes).sum();
        finished_at = last;
    }
    if camera == "each" && files.is_empty() {
        return None;
    }
    let r = record.unwrap_or_else(|| json!({ "name": "Sentry export.mp4", "title": "Export" }));
    let seconds = js::finite(r.get("seconds")).unwrap_or(0.0);
    let passes = files.len().max(1) as f64;
    Some(Export {
        id: id.to_string(), by: None, vehicle_id: text(&r, "vehicleId"), req: Request { clips: Vec::new(), camera, units: "mph".into(), seconds, privacy: false },
        state: "done".into(), done_seconds: seconds * passes, name: text(&r, "name"), title: text(&r, "title"), file,
        created_at: js::finite(r.get("createdAt")).unwrap_or(finished_at), finished_at: Some(finished_at), job_id: r.get("jobId").cloned().unwrap_or(Value::Null), error: None,
        notes: r.get("notes").and_then(Value::as_array).map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect()).unwrap_or_default(),
        bytes, cancel: false, pid: None, encoder: None, passes, files, made: seconds, probes: HashMap::new(),
    })
}

type Shared = Arc<Mutex<Export>>;

/// What ffprobe printed: "<w>x<h>x<the video's seconds>", then the file's seconds (either can be N/A).
fn parse_probe(text: &str) -> Option<Probe> {
    fn dim(s: &str) -> Option<i64> {
        s.parse().ok().filter(|_| s.bytes().all(|c| c.is_ascii_digit()))
    }
    fn secs(s: &str) -> Option<f64> {
        s.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0)
    }
    let mut lines = text.trim().lines();
    let mut first = lines.next()?.trim().split('x');
    let (w, h) = (dim(first.next()?)?, dim(first.next()?)?);
    let seconds = first.next().and_then(secs).or_else(|| lines.next().and_then(secs));
    Some(Probe { w, h, seconds })
}

/// The size of one camera's picture and its length (ffprobe), None when it cannot be read: in time, or at all.
/// While it runs its pid is the export's, so a cancel or the server stopping kills it; one
/// still running at the limit is killed.
fn probe_video(ffprobe: &str, x: &Shared, file: &str, limit: Duration) -> Option<Probe> {
    let mut child = Command::new(ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height,duration:format=duration", "-of", "csv=p=0:s=x", file])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    x.lock().unwrap().pid = Some(child.id());
    let until = std::time::Instant::now() + limit;
    let ok = loop {
        {
            // (reaped and its pid let go under the export's lock: a cancel never kills another process)
            let mut g = x.lock().unwrap();
            match child.try_wait() {
                Ok(Some(st)) => {
                    g.pid = None;
                    // (what it printed counts, whatever its exit code, as before)
                    let _ = st;
                    break true;
                }
                Ok(None) if !g.cancel && std::time::Instant::now() < until => {}
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    g.pid = None;
                    break false;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = reader.join().unwrap_or_default();
    if !ok {
        return None;
    }
    parse_probe(&String::from_utf8_lossy(&out))
}

/// The list kept: exports waiting, running or done (their file is there), and of the rest
/// (failed, cancelled, expired) those that ended in the last day, the newest KEEP_LISTED.
fn trim_list(all: &mut Vec<Shared>, now: f64) {
    all.retain(|x| {
        let g = x.lock().unwrap();
        matches!(g.state.as_str(), "waiting" | "running" | "done") || now - g.finished_at.unwrap_or(g.created_at) < KEEP_MS
    });
    let mut ended: Vec<(f64, usize)> = all
        .iter()
        .enumerate()
        .filter_map(|(i, x)| {
            let g = x.lock().unwrap();
            (!matches!(g.state.as_str(), "waiting" | "running" | "done")).then(|| (g.finished_at.unwrap_or(g.created_at), i))
        })
        .collect();
    if ended.len() <= KEEP_LISTED {
        return;
    }
    ended.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let gone: std::collections::HashSet<usize> = ended.into_iter().skip(KEEP_LISTED).map(|(_, i)| i).collect();
    let mut i = 0;
    all.retain(|_| {
        i += 1;
        !gone.contains(&(i - 1))
    });
}

pub struct ExporterCfg {
    pub dir: PathBuf,
    pub ffmpeg: String,
    pub ffprobe: Option<String>,
    /// EXPORT_ENCODER != cpu
    pub gpu: bool,
    pub gpu_encoders: Vec<String>,
}

pub struct Exporter {
    cfg: ExporterCfg,
    ffprobe: String,
    ctx: Arc<dyn UiCtx>,
    chosen: Mutex<Option<String>>,
    all: Mutex<Vec<Shared>>,
    queue: Mutex<VecDeque<Shared>>,
    running: Mutex<Option<Shared>>,
    /// Held from counting the exports there are until a new one is among them
    starting: Mutex<()>,
    /// The disk's room (free, kept free) a test pretends
    #[cfg(test)]
    room: Mutex<Option<(f64, f64)>>,
}

impl Exporter {
    pub fn new(cfg: ExporterCfg, ctx: Arc<dyn UiCtx>) -> Arc<Exporter> {
        let ffprobe = cfg.ffprobe.clone().unwrap_or_else(|| if cfg.ffmpeg.ends_with("ffmpeg") { format!("{}ffprobe", &cfg.ffmpeg[..cfg.ffmpeg.len() - 6]) } else { "ffprobe".into() });
        // (what was finished before a restart is still there to download)
        let all: Vec<Shared> = load_finished(&cfg.dir).into_iter().map(|x| Arc::new(Mutex::new(x))).collect();
        Arc::new(Exporter {
            cfg,
            ffprobe,
            ctx,
            chosen: Mutex::new(None),
            all: Mutex::new(all),
            queue: Mutex::new(VecDeque::new()),
            running: Mutex::new(None),
            starting: Mutex::new(()),
            #[cfg(test)]
            room: Mutex::new(None),
        })
    }

    /// disk_room of the exports folder.
    fn room(&self) -> Option<(f64, f64)> {
        #[cfg(test)]
        let pretended = *self.room.lock().unwrap();
        #[cfg(not(test))]
        let pretended: Option<(f64, f64)> = None;
        pretended.or_else(|| disk_room(&self.cfg.dir))
    }

    /// Whether the disk has less than `need` bytes beside what exports leave free (false when it cannot be told).
    fn too_full(&self, need: f64) -> bool {
        self.room().is_some_and(|(free, kept)| free - kept < need)
    }

    /// The clock written on an export: one that cannot be read is logged, and 12-hour then.
    fn clock24(&self) -> bool {
        match self.ctx.setting("appearance") {
            Ok(a) => a.and_then(|a| a.get("clock24").map(js::truthy)).unwrap_or(false),
            Err(e) => {
                self.ctx.log(Level::Warn, "export", &format!("Export times in 12-hour time: the appearance could not be read: {e}"));
                false
            }
        }
    }

    fn find(&self, id: &str) -> Option<Shared> {
        self.all.lock().unwrap().iter().find(|x| x.lock().unwrap().id == id).cloned()
    }

    /// probe_video, asked once per file of an export (each camera's pass needs every camera's length).
    fn probe(&self, x: &Shared, file: &str) -> Option<Probe> {
        let had = x.lock().unwrap().probes.get(file).copied();
        if let Some(p) = had {
            return p;
        }
        let p = probe_video(&self.ffprobe, x, file, PROBE_LIMIT);
        let mut g = x.lock().unwrap();
        if !g.cancel {
            g.probes.insert(file.to_string(), p);
        }
        p
    }

    /// Whether a source file cannot be read because the share it is on is away (not because it is
    /// damaged, or gone from a folder that is there).
    fn share_away(&self, file: &str) -> bool {
        use std::io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
        let path = Path::new(file);
        match std::fs::File::open(path).and_then(|mut f| f.read(&mut [0u8; 1])) {
            Ok(_) => return false,
            // (these say the server behind the file does not answer)
            Err(e) if matches!(e.raw_os_error(), Some(libc::EHOSTDOWN | libc::EHOSTUNREACH | libc::ENETUNREACH | libc::ENOTCONN | libc::ESTALE | libc::ETIMEDOUT | libc::ECONNRESET | libc::ECONNREFUSED)) => return true,
            Err(_) => {}
        }
        let ours = |d: &Path| self.ctx.resolve_footage(&d.to_string_lossy()).is_some();
        for dir in path.ancestors().skip(1) {
            let mut rd = match std::fs::read_dir(dir) {
                Ok(rd) => rd,
                Err(e) if matches!(e.kind(), NotFound | NotADirectory) => continue,
                Err(e) => return e.kind() != PermissionDenied,
            };
            // the nearest folder still there: above the car's footage, or the car's whole folder empty: not mounted
            return match rd.next() {
                Some(Err(_)) => true,
                Some(Ok(_)) => !ours(dir),
                None => !ours(dir) || !dir.parent().is_some_and(ours),
            };
        }
        true
    }

    /// Wait until the share a file is on answers again: an error when it does not in SHARE_WAIT.
    fn wait_for_share(&self, x: &Shared, file: &str) -> Result<(), String> {
        let job_id = x.lock().unwrap().job_id.clone();
        self.ctx.log(Level::Warn, "export", "The footage share went away during an export; waiting for it");
        self.ctx.job_update(&job_id, json!({ "detail": "Waiting for the footage share…" }));
        let until = std::time::Instant::now() + SHARE_WAIT;
        loop {
            for _ in 0..5 {
                if x.lock().unwrap().cancel {
                    return Err("cancelled".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if !self.share_away(file) {
                return Ok(());
            }
            if std::time::Instant::now() >= until {
                return Err(SHARE_GONE.into());
            }
        }
    }

    /// probe, for a render: a file that cannot be read while its share is away is waited for.
    fn probe_there(&self, x: &Shared, file: &str) -> Result<Option<Probe>, String> {
        loop {
            let seen = self.probe(x, file);
            if x.lock().unwrap().cancel {
                return Err("cancelled".into());
            }
            if seen.is_some() || !self.share_away(file) {
                return Ok(seen);
            }
            x.lock().unwrap().probes.remove(file);
            self.wait_for_share(x, file)?;
        }
    }

    /// Whether a file the page names is simply gone: a plain path, and the nearest folder still
    /// there is in this vehicle's footage.
    fn gone(&self, p: &str, vehicle: &VehicleRef) -> bool {
        fn missing(p: &Path) -> bool {
            std::fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }
        let path = Path::new(p);
        if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) || !missing(path) {
            return false;
        }
        let Some(dir) = path.ancestors().skip(1).find(|d| !missing(d)) else { return false };
        self.ctx.resolve_footage(&dir.to_string_lossy()).is_some_and(|(_, v)| v.id == vehicle.id)
    }

    /// Check a request, queue the export and return it (its job shows the progress).
    /// `by` is the account that asks. Err((400, refusal)), Err((429, refusal)) when too many are
    /// waiting already, or Err((500, what failed)) when its job could not be kept.
    pub fn start(self: &Arc<Self>, vehicle: &VehicleRef, by: Option<&str>, body: &Value) -> Result<Value, (u16, String)> {
        let mut req = normalize(body).map_err(|e| (400, e.0))?;
        let c24 = self.clock24();
        let camera = req.camera.clone();
        let asked = |cam: &str| camera == "grid" || camera == "each" || camera == cam;
        // every file must be a real file of this vehicle's footage; one deleted since the page
        // listed it is left out of the export, with a note
        let mut clips: Vec<Clip> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let late_by = self.ctx.late_starts(&vehicle.id);
        for clip in &req.clips {
            let mut files: Vec<(String, String)> = Vec::new();
            let mut lost: Vec<&str> = Vec::new();
            for (cam, p) in &clip.files {
                match self.ctx.resolve_footage(p) {
                    Some((real, v)) if v.id == vehicle.id => files.push((cam.clone(), real.to_string_lossy().into_owned())),
                    None if self.gone(p, vehicle) => lost.push(cam.as_str()),
                    _ => return Err((400, format!("The {} file of the clip at {} is not in {}'s footage.", cam_name(cam), wall_at(&clip.key, 0.0, false), vehicle.name))),
                }
            }
            let late = files.first().map_or(0, |(_, f)| late_by(Path::new(f)));
            let clip = Clip { key: clip.key.clone(), files, from: clip.from, to: clip.to, late };
            let at: String = clip.time_at(0.0, c24).chars().skip(11).collect();
            lost.retain(|c| asked(c));
            if lost.is_empty() || clip.files.iter().any(|(c, _)| asked(c)) {
                notes.extend(lost.iter().map(|c| format!("{} at {at} is no longer there (black)", cam_name(c))));
            } else if camera == "each" {
                // (black in every camera's video, so they stay in step)
                notes.push(format!("the clip at {at} is no longer there (black)"));
            } else {
                notes.push(format!("the clip at {at} is no longer there (left out)"));
                continue;
            }
            clips.push(clip);
        }
        if !clips.iter().any(|c| c.files.iter().any(|(cam, _)| asked(cam))) {
            return Err((400, "This footage is no longer there. Reload the Viewer and choose the stretch again.".into()));
        }
        req.seconds = clips.iter().map(|c| c.to - c.from).sum();
        req.clips = clips;
        let id = super::packs::random_hex(8);
        let first = &req.clips[0];
        let last = &req.clips[req.clips.len() - 1];
        let from = first.time_at(first.from, c24);
        let to: String = last.time_at(last.to, c24).chars().skip(11).collect();
        let name: String = format!("Sentry {} {}.mp4", if req.privacy { "export" } else { &vehicle.name }, from.replace(':', "-")).chars().filter(|c| !matches!(c, '\\' | '/' | '"' | '<' | '>' | '|' | '?' | '*')).collect();
        let title = format!(
            "Export {}: {from} to {to}{}",
            vehicle.name,
            match req.camera.as_str() {
                "grid" => String::new(),
                "each" => " (each camera on its own)".into(),
                c => format!(" ({})", cam_name(c)),
            }
        );
        let passes = if req.camera == "each" { cams_of(&req.clips).len().max(1) as f64 } else { 1.0 };
        let _starting = self.starting.lock().unwrap();
        let (mut open, mut own) = (0, 0);
        for x in self.all.lock().unwrap().iter() {
            let g = x.lock().unwrap();
            if !g.cancel && matches!(g.state.as_str(), "waiting" | "running") {
                open += 1;
                if g.by.as_deref() == by {
                    own += 1;
                }
            }
        }
        if own >= MAX_OPEN_EACH {
            return Err((429, format!("You already have {own} exports waiting or being made. Wait until one is done, or cancel one.")));
        }
        if open >= MAX_OPEN_ALL {
            return Err((429, format!("{open} exports are already waiting or being made. Try again when some of them are done.")));
        }
        let busy = self.running.lock().unwrap().is_some();
        // (no export without its Activity row: no made-up job id)
        let job_id = self.ctx.job_start(json!({ "type": "export", "vehicleId": vehicle.id, "title": title, "detail": if busy { "Waiting for the export before it…" } else { "Starting…" } })).map_err(|e| (500, e))?;
        let x = Arc::new(Mutex::new(Export {
            id: id.clone(), by: by.map(str::to_string), vehicle_id: vehicle.id.clone(), req, state: "waiting".into(), done_seconds: 0.0, name, title,
            file: self.cfg.dir.join(format!("{id}.mp4")), created_at: now_ms(), finished_at: None, job_id, error: None, notes, bytes: 0, cancel: false, pid: None, encoder: None,
            passes, files: Vec::new(), made: 0.0, probes: HashMap::new(),
        }));
        self.all.lock().unwrap().push(x.clone());
        let _ = std::fs::create_dir_all(&self.cfg.dir);
        let mut running = self.running.lock().unwrap();
        if running.is_some() {
            self.queue.lock().unwrap().push_back(x.clone());
        } else {
            *running = Some(x.clone());
            x.lock().unwrap().state = "running".into();
            let me = self.clone();
            let job = x.clone();
            std::thread::spawn(move || me.run(job));
        }
        drop(running);
        let out = public(&x.lock().unwrap());
        Ok(out)
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        self.find(id).map(|x| public(&x.lock().unwrap()))
    }

    /// Newest first; only one vehicle's when asked (and those from before whose it was was kept).
    pub fn list(&self, vehicle: Option<&str>) -> Vec<Value> {
        self.all.lock().unwrap().iter().rev().map(|x| x.lock().unwrap()).filter(|x| vehicle.map_or(true, |v| x.vehicle_id == v || x.vehicle_id.is_empty())).map(|x| public(&x)).collect()
    }

    /// The finished file and its download name; for an "each" export, the
    /// camera's (the first when none is asked for).
    pub fn file(&self, id: &str, camera: Option<&str>) -> Option<(PathBuf, String)> {
        let x = self.find(id)?;
        let x = x.lock().unwrap();
        if x.state != "done" {
            return None;
        }
        if x.req.camera == "each" {
            let f = match camera {
                Some(c) => x.files.iter().find(|f| f.camera == c)?,
                None => x.files.first()?,
            };
            return f.path.exists().then(|| (f.path.clone(), f.name.clone()));
        }
        x.file.exists().then(|| (x.file.clone(), x.name.clone()))
    }

    pub fn cancel(&self, id: &str) -> bool {
        let Some(x) = self.find(id) else { return false };
        let mut g = x.lock().unwrap();
        if g.state != "waiting" && g.state != "running" {
            return false;
        }
        g.cancel = true;
        let mut q = self.queue.lock().unwrap();
        if let Some(at) = q.iter().position(|y| Arc::ptr_eq(y, &x)) {
            q.remove(at);
            g.state = "cancelled".into();
            self.ctx.job_finish(&g.job_id, json!({ "status": "cancelled", "detail": "Cancelled." }));
        } else if let Some(pid) = g.pid {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        true
    }

    /// Kill what is running (the server stops).
    pub fn stop(&self) {
        for x in self.all.lock().unwrap().iter() {
            let mut g = x.lock().unwrap();
            if let Some(pid) = g.pid {
                g.cancel = true;
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        }
    }

    /// Old files and work folders go; only the newest few finished files stay.
    pub fn tidy(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.cfg.dir)?;
        let now = now_ms();
        if let Ok(rd) = std::fs::read_dir(&self.cfg.dir) {
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                let st = std::fs::metadata(&p).ok();
                // "<id>.mp4", "<id>-<camera>.mp4", "<id>.json" or "<id>.work"
                let known_id = name.split(|c: char| c == '.' || c == '-').next().unwrap_or(&name).to_string();
                let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                // (a finished one's files go below, a day after it was finished)
                let state = self.find(&known_id).map(|k| k.lock().unwrap().state.clone()).unwrap_or_default();
                if matches!(state.as_str(), "waiting" | "running") || (state == "done" && !is_dir) {
                    continue;
                }
                let old = st.as_ref().map_or(true, |m| {
                    use std::os::unix::fs::MetadataExt;
                    now - crate::scanner::ms_of(m.mtime(), m.mtime_nsec()) > KEEP_MS
                });
                if old || is_dir {
                    let _ = if is_dir { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
                }
            }
        }
        self.keep_newest();
        let all = self.all.lock().unwrap().clone();
        for x in &all {
            let mut g = x.lock().unwrap();
            if g.state == "done" && now - g.finished_at.unwrap_or(0.0) > KEEP_MS {
                remove_files(&g);
                g.state = "expired".into();
            }
        }
        drop(all);
        trim_list(&mut self.all.lock().unwrap(), now);
        Ok(())
    }

    /// Only the newest KEEP_FILES finished exports keep their files.
    fn keep_newest(&self) {
        let all = self.all.lock().unwrap().clone();
        // (one lock at a time: this runs after each export and hourly, maybe at the same moment)
        let mut done: Vec<(f64, &Shared)> = all
            .iter()
            .filter_map(|x| {
                let g = x.lock().unwrap();
                (g.state == "done").then(|| (g.finished_at.unwrap_or(0.0), x))
            })
            .collect();
        done.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        for (_, x) in done.iter().skip(KEEP_FILES) {
            let mut g = x.lock().unwrap();
            remove_files(&g);
            g.state = "expired".into();
        }
    }

    fn try_encoder(&self, name: &str) -> bool {
        let Some(enc) = encoder(name) else { return false };
        let mut args: Vec<String> = vec!["-hide_banner".into(), "-nostdin".into(), "-loglevel".into(), "error".into()];
        args.extend(enc.pre.iter().map(|s| s.to_string()));
        args.extend(["-f", "lavfi", "-i"].iter().map(|s| s.to_string()));
        args.push(format!("color=c=black:s=320x240:r={FPS}"));
        args.extend(["-frames:v", "5", "-vf", enc.tail].iter().map(|s| s.to_string()));
        args.extend(enc.args.iter().map(|s| s.to_string()));
        args.extend(["-f", "null", "-"].iter().map(|s| s.to_string()));
        let Ok(mut child) = Command::new(&self.cfg.ffmpeg).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
        let until = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            match child.try_wait() {
                Ok(Some(s)) => return s.code() == Some(0),
                Ok(None) if std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
            }
        }
    }

    /// The GPU's H.264 encoder, kept once found (EXPORT_ENCODER=cpu, or none: libx264). None found
    /// is not kept: a GPU that was busy is tried again for the next export.
    fn encoder_for(&self) -> String {
        let mut c = self.chosen.lock().unwrap();
        if let Some(e) = c.as_ref() {
            return e.clone();
        }
        if self.cfg.gpu {
            for name in &self.cfg.gpu_encoders {
                if self.try_encoder(name) {
                    self.ctx.log(Level::Info, "export", &format!("Exports render on the GPU ({name})"));
                    *c = Some(name.clone());
                    return name.clone();
                }
            }
        }
        "libx264".into()
    }

    /// Run ffmpeg to its end: what it said (errors it went on after), or why it failed.
    fn ffmpeg(&self, x: &Shared, args: &[String], cwd: &Path, part_seconds: f64) -> Result<String, String> {
        let mut child = match Command::new(&self.cfg.ffmpeg).args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(format!("spawn {} ENOENT", self.cfg.ffmpeg)),
            Err(e) => return Err(e.to_string()),
        };
        let pid = child.id();
        // (lower priority: playback and conversions first)
        unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, 10) };
        let (base, job_id, total) = {
            let mut g = x.lock().unwrap();
            g.pid = Some(pid);
            // (every camera's video, for an "each" export)
            (g.done_seconds, g.job_id.clone(), g.req.seconds * g.passes.max(1.0))
        };
        let mut stderr = child.stderr.take().unwrap();
        let err_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            let s = String::from_utf8_lossy(&buf).into_owned();
            let n = s.chars().count();
            s.chars().skip(n.saturating_sub(2000)).collect::<String>()
        });
        let mut last_update = 0.0;
        for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
            let Some(us) = line.strip_prefix("out_time_us=") else { continue };
            if !us.bytes().next().is_some_and(|c| c.is_ascii_digit()) || part_seconds == 0.0 {
                continue;
            }
            let digits: String = us.chars().take_while(|c| c.is_ascii_digit()).collect();
            let v = digits.parse::<f64>().unwrap_or(0.0) / 1e6;
            let done = base + part_seconds.min(v);
            x.lock().unwrap().done_seconds = done;
            if now_ms() - last_update > 1000.0 {
                last_update = now_ms();
                self.ctx.job_update(&job_id, json!({ "detail": format!("Rendering {} of {} ({}%)", clock_len(done), clock_len(total), js::number_string(js::round(done / total * 100.0))) }));
            }
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        let err = err_reader.join().unwrap_or_default();
        let mut g = x.lock().unwrap();
        g.pid = None;
        if status.code() == Some(0) {
            g.done_seconds = base + part_seconds;
            return Ok(err);
        }
        if g.cancel {
            return Err("cancelled".into());
        }
        if stopped_by_full_disk(&err, cwd) {
            return Err(NO_ROOM.into());
        }
        let last = err.trim().split('\n').last().unwrap_or("").to_string();
        Err(if last.is_empty() { format!("ffmpeg exited with {}", status.code().map_or("null".into(), |c| c.to_string())) } else { last })
    }

    fn render_parts(&self, x: &Shared, layout: &Layout, work: &Path, enc: &str, notes: &mut Vec<String>) -> Result<Vec<String>, String> {
        let mut parts = Vec::new();
        let (n, mut total, later, finished) = {
            let g = x.lock().unwrap();
            // (an "each" export: the cameras after this one, and the videos already there)
            (g.req.clips.len(), g.req.seconds, (g.passes - 1.0 - g.files.len() as f64).max(0.0), g.files.iter().map(|f| f.bytes as f64).sum::<f64>())
        };
        let (mut made_bytes, mut made_seconds) = (0.0, 0.0);
        for i in 0..n {
            if x.lock().unwrap().cancel {
                return Err("cancelled".into());
            }
            let (mut clip, privacy, units, each) = {
                let g = x.lock().unwrap();
                (g.req.clips[i].clone(), g.req.privacy, g.req.units.clone(), g.req.camera == "each")
            };
            // the speeds come from the front camera, whichever camera is drawn
            let speed_file = clip.file("front").or_else(|| clip.files.first().map(|f| f.1.as_str())).map(str::to_string);
            let asked = clip.clone();
            let at = || asked.time_at(0.0, self.clock24()).chars().skip(11).collect::<String>();
            // a damaged camera file shows as a black tile; a clip with none that opens is left out
            // (in an "each" export it is black instead, so every camera's video keeps in step: each
            // camera's pass looks at all the clip's cameras, to end the clip at the same moment)
            let cams: Vec<(String, String)> = clip.files.iter().filter(|f| each || layout.cams.contains(&f.0)).cloned().collect();
            // the cameras that open, and how long each one runs
            let mut runs: Vec<(String, f64)> = Vec::new();
            for (cam, f) in &cams {
                if x.lock().unwrap().cancel {
                    return Err("cancelled".into());
                }
                match self.probe_there(x, f)? {
                    Some(p) => runs.push((cam.clone(), p.seconds.unwrap_or(f64::INFINITY))),
                    None if layout.cams.contains(cam) => notes.push(format!("{} at {} could not be read (black)", cam_name(cam), at())),
                    None => {}
                }
            }
            // the part ends where the longest camera does; when none gets to its start it is left out
            let from = clip.from;
            let end = if runs.is_empty() { clip.to } else { runs.iter().map(|r| r.1).fold(0.0_f64, f64::max).min(clip.to) };
            if end - from < MIN_PART {
                notes.push(format!("the clip at {} ends before the part chosen (left out)", at()));
                x.lock().unwrap().done_seconds += clip.to - from;
                total -= clip.to - from;
                continue;
            }
            for (cam, seconds) in runs.iter().filter(|r| layout.cams.contains(&r.0)) {
                if *seconds - from < MIN_PART {
                    notes.push(format!("{} at {} ends before the part chosen (black)", cam_name(cam), at()));
                } else if *seconds < end - 1.0 {
                    notes.push(format!("{} at {} ends early (black after that)", cam_name(cam), at()));
                }
            }
            clip.files.retain(|f| layout.cams.contains(&f.0) && runs.iter().any(|r| r.0 == f.0 && r.1 - from >= MIN_PART));
            let cut = clip.to - end;
            clip.to = end;
            total -= cut;
            {
                let mut g = x.lock().unwrap();
                g.req.clips[i] = clip.clone();
                g.done_seconds += cut;
            }
            if !each && clip.files.is_empty() {
                notes.push(format!("the clip at {} could not be read (left out)", at()));
                x.lock().unwrap().done_seconds += clip.to - clip.from;
                total -= clip.to - clip.from;
                continue;
            }
            let speeds = match (privacy, &speed_file) {
                (false, Some(f)) => self.ctx.speeds_for(Path::new(f)),
                _ => None,
            };
            let ass_name = format!("part-{i}.ass");
            let out_name = format!("part-{i}.mp4");
            std::fs::write(work.join(&ass_name), overlay_ass(&clip, speeds.as_deref(), &units, self.clock24(), layout.w, layout.h, layout)).map_err(io_error)?;
            let args = part_args(&clip, layout, &ass_name, &out_name, enc);
            let before = x.lock().unwrap().done_seconds;
            let mut again = 0;
            let said = loop {
                let res = self.ffmpeg(x, &args, work, clip.to - clip.from);
                // (the share failed while the part was read: the rest of it would be black)
                let away = match &res {
                    Ok(said) if !read_failed(said) => None,
                    Err(e) if e == "cancelled" || e.starts_with(NO_ROOM) => None,
                    _ => clip.files.iter().find(|f| self.share_away(&f.1)),
                };
                if let Some((_, f)) = away {
                    self.wait_for_share(x, f)?;
                }
                let retry = again < PART_RETRIES && (away.is_some() || res.as_ref().is_ok_and(|said| read_failed(said)));
                if !retry {
                    break res?;
                }
                again += 1;
                x.lock().unwrap().done_seconds = before;
            };
            if let Some(cams) = damaged_cams(&said, &clip, layout) {
                let which = if cams.is_empty() { "a camera".to_string() } else { cams.join(" and ") };
                notes.push(format!("{which} at {} is damaged (black where it could not be read)", at()));
            }
            // the rest won't fit: say so now, not after the whole render
            made_bytes += std::fs::metadata(work.join(&out_name)).map_or(0.0, |m| m.len() as f64);
            made_seconds += clip.to - clip.from;
            let early = made_seconds < ROOM_CHECK_SECONDS;
            // (too early to guess the rest: at least what is made so far is there twice while it is joined)
            let more = if early { made_bytes } else { room_taken(made_bytes, made_seconds, total, later, ROOM_LEAST) - made_bytes };
            if self.too_full(more) {
                let need = if early { 2.0 * made_bytes } else { room_taken(made_bytes, made_seconds, total, later, 1.0) };
                return Err(format!("{NO_ROOM}:{}", (finished + need).round()));
            }
            parts.push(out_name);
        }
        x.lock().unwrap().made = made_seconds;
        Ok(parts)
    }

    /// Render x, then each export queued behind it, one after another.
    fn run(self: Arc<Self>, mut x: Shared) {
        loop {
            self.run_one(&x);
            self.keep_newest();
            let next = {
                let mut running = self.running.lock().unwrap();
                let next = self.queue.lock().unwrap().pop_front();
                *running = next.clone();
                next
            };
            match next {
                Some(n) => x = n,
                None => break,
            }
        }
    }

    /// One video (the grid, or one camera) of these clips, rendered in dir:
    /// its path there, or None when no clip could be read. A failing GPU
    /// encoder falls back to the CPU (enc is then "libx264" for what follows).
    fn render_one(&self, x: &Shared, clips: &[Clip], camera: &str, dir: &Path, enc: &mut String, notes: &mut Vec<String>) -> Result<Option<PathBuf>, String> {
        let id = x.lock().unwrap().id.clone();
        let mut layout = layout_for(clips, camera);
        if camera != "grid" {
            // (the first of its files that opens: a damaged one is black at this size)
            let mut s = None;
            for f in clips.iter().filter_map(|c| c.file(camera)) {
                s = self.probe_there(x, f)?;
                if s.is_some() {
                    break;
                }
            }
            let w = s.map_or(1280, |s| if s.w == 0 { 1280 } else { s.w }).min(1920);
            let lw = w - (w % 2);
            layout.w = Some(lw);
            let h = s.map_or(960, |s| js::round((s.h * lw) as f64 / s.w as f64) as i64);
            layout.h = Some(h - (h % 2));
        }
        let base = x.lock().unwrap().done_seconds;
        let noted = notes.len();
        let parts = match self.render_parts(x, &layout, dir, enc, notes) {
            Ok(p) => p,
            Err(e) => {
                // (a full disk or a share that is away is not the GPU's fault: no second render)
                if x.lock().unwrap().cancel || enc == "libx264" || e.starts_with(NO_ROOM) || e == SHARE_GONE {
                    return Err(e);
                }
                self.ctx.log(Level::Warn, "export", &format!("Export {id}: the GPU encoder ({enc}) failed ({e}); rendering on the CPU"));
                // (this export only: the GPU may just have been busy)
                *enc = "libx264".into();
                {
                    let mut g = x.lock().unwrap();
                    g.done_seconds = base;
                    // (the CPU try notes again what the GPU try noted)
                    notes.truncate(noted);
                    g.req.clips = clips.to_vec();
                }
                self.render_parts(x, &layout, dir, enc, notes)?
            }
        };
        x.lock().unwrap().encoder = Some(enc.clone());
        if x.lock().unwrap().cancel {
            return Err("cancelled".into());
        }
        if parts.is_empty() {
            return Ok(None);
        }
        std::fs::write(dir.join("parts.txt"), parts.iter().map(|p| format!("file '{p}'")).collect::<Vec<_>>().join("\n")).map_err(io_error)?;
        let job_id = x.lock().unwrap().job_id.clone();
        self.ctx.job_update(&job_id, json!({ "detail": "Joining the clips…" }));
        let privacy = x.lock().unwrap().req.privacy;
        let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i", "parts.txt", "-c", "copy"].iter().map(|s| s.to_string()).collect();
        if privacy {
            // no tags, and no SEI units in the video (the encoder writes its name and settings in one)
            args.extend(
                ["-map_metadata", "-1", "-map_chapters", "-1", "-fflags", "+bitexact", "-metadata:s:v", "handler_name=", "-metadata:s:v", "encoder=", "-bsf:v", "filter_units=remove_types=6"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
        args.extend(["-movflags", "+faststart", "export.mp4"].iter().map(|s| s.to_string()));
        self.ffmpeg(x, &args, dir, 0.0)?;
        Ok(Some(dir.join("export.mp4")))
    }

    fn run_one(&self, x: &Shared) {
        let (id, job_id) = {
            let mut g = x.lock().unwrap();
            g.state = "running".into();
            (g.id.clone(), g.job_id.clone())
        };
        let work = self.cfg.dir.join(format!("{id}.work"));
        let res = (|| -> Result<(), String> {
            self.ctx.job_update(&job_id, json!({ "status": "running", "detail": "Starting…" }));
            std::fs::create_dir_all(&work).map_err(io_error)?;
            if self.too_full(0.0) {
                return Err(format!("{NO_ROOM}:0"));
            }
            // (the notes it starts with: files that were gone already)
            let (clips, camera, name, mut notes) = {
                let g = x.lock().unwrap();
                (g.req.clips.clone(), g.req.camera.clone(), g.name.clone(), g.notes.clone())
            };
            let mut enc = self.encoder_for();
            let bytes = if camera == "each" {
                // each camera through the one-camera render, into a file of its own
                let cams = cams_of(&clips);
                // each file is recorded on the export as soon as it is made, so a
                // cancel or a failure part-way removes the ones already made
                x.lock().unwrap().files.clear();
                for (k, cam) in cams.iter().enumerate() {
                    if clips.iter().any(|c| c.file(cam).is_none()) {
                        notes.push(format!("{} isn't in every clip (black there, so the videos stay in step)", cam_name(cam)));
                    }
                    // (a pass drops the other cameras from its copy of the clips)
                    x.lock().unwrap().req.clips = clips.clone();
                    self.ctx.job_update(&job_id, json!({ "detail": format!("{} ({} of {})…", cam_name(cam), k + 1, cams.len()) }));
                    let dir = work.join(cam);
                    std::fs::create_dir_all(&dir).map_err(io_error)?;
                    let mut cam_notes = Vec::new();
                    let made = self.render_one(x, &clips, cam, &dir, &mut enc, &mut cam_notes)?;
                    let fresh: Vec<String> = cam_notes.into_iter().filter(|n| !notes.contains(n)).collect();
                    notes.extend(fresh);
                    let Some(made) = made else {
                        notes.push(format!("no {} video could be read (left out)", cam_name(cam)));
                        continue;
                    };
                    let path = self.cfg.dir.join(format!("{id}-{cam}.mp4"));
                    std::fs::rename(&made, &path).map_err(io_error)?;
                    // (its clips are joined: their room goes to the next camera)
                    let _ = std::fs::remove_dir_all(&dir);
                    let bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
                    x.lock().unwrap().files.push(CamFile { camera: cam.clone(), name: cam_file_name(&name, cam), path, bytes });
                }
                let mut g = x.lock().unwrap();
                g.req.clips = clips.clone();
                if g.files.is_empty() {
                    return Err("none of these clips could be read".into());
                }
                g.files.iter().map(|f| f.bytes).sum()
            } else {
                let Some(made) = self.render_one(x, &clips, &camera, &work, &mut enc, &mut notes)? else {
                    return Err("none of these clips could be read".into());
                };
                let file = x.lock().unwrap().file.clone();
                std::fs::rename(&made, &file).map_err(io_error)?;
                std::fs::metadata(&file).map_err(|e| e.to_string())?.len()
            };
            // a cancel after the last of ffmpeg's work still counts
            let (file, record) = {
                let mut g = x.lock().unwrap();
                if g.cancel {
                    return Err("cancelled".into());
                }
                g.bytes = bytes;
                g.finished_at = Some(now_ms());
                // (clips left out or ending early made it shorter)
                if g.made > 0.0 {
                    g.req.seconds = g.made;
                }
                g.notes = notes.clone();
                (record_file(&g.file), record_of(&g))
            };
            if let Err(e) = save_record(&file, &record) {
                self.ctx.log(Level::Warn, "export", &format!("Export {id}: its details were not kept for after a restart: {e}"));
            }
            let mut g = x.lock().unwrap();
            if g.cancel {
                return Err("cancelled".into());
            }
            g.state = "done".into();
            g.done_seconds = g.req.seconds * g.passes.max(1.0);
            let gpu = if enc != "libx264" { ", made on the GPU" } else { "" };
            let note = if notes.is_empty() {
                String::new()
            } else {
                format!(" Note: {}{}.", notes.iter().take(5).cloned().collect::<Vec<_>>().join("; "), if notes.len() > 5 { format!(", and {} more", notes.len() - 5) } else { String::new() })
            };
            let what = if g.files.is_empty() { String::new() } else { format!(" ({} videos, one per camera)", g.files.len()) };
            self.ctx.job_finish(&job_id, json!({ "detail": format!("Ready to download: {}{what}, {}{gpu}. Kept for a day.{note}", clock_len(g.req.seconds), mb(bytes)), "result": { "export": id } }));
            Ok(())
        })();
        if let Err(e) = res {
            {
                // (the cameras an "each" export had made before it stopped)
                let mut g = x.lock().unwrap();
                remove_files(&g);
                g.files.clear();
            }
            let _ = std::fs::remove_dir_all(&work);
            let e = if e.starts_with(NO_ROOM) { room_error(&e, self.room()) } else { e };
            let mut g = x.lock().unwrap();
            g.finished_at = Some(now_ms());
            if g.cancel {
                g.state = "cancelled".into();
                self.ctx.job_finish(&job_id, json!({ "status": "cancelled", "detail": "Cancelled." }));
            } else {
                g.state = "failed".into();
                g.error = Some(e.clone());
                self.ctx.log(Level::Warn, "export", &format!("Export {id} failed: {e}"));
                self.ctx.job_finish(&job_id, json!({ "status": "failed", "detail": format!("The export failed: {e}") }));
            }
        }
        x.lock().unwrap().probes = HashMap::new();
        let _ = std::fs::remove_dir_all(&work);
    }
}

/// The file's download headers: an ASCII name and the UTF-8 one (index.js).
pub fn disposition(name: &str) -> String {
    let ascii: String = name.encode_utf16().map(|u| if (0x20..=0x7e).contains(&u) { u as u8 as char } else { '_' }).collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{}", encode_uri_component(name))
}

/// encodeURIComponent
pub fn encode_uri_component(s: &str) -> String {
    let mut o = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "-_.!~*'()".contains(c) {
            o.push(c);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// The first path the built-in Viewer's export names that is still there (a file deleted meanwhile
/// cannot say whose it was), else Object.values(body.clips[0].files).find(string).
pub fn first_file(body: &Value) -> Option<String> {
    let clips: &[Value] = body.get("clips").and_then(Value::as_array).map_or(&[], |a| a.as_slice());
    for files in clips.iter().take(MAX_CLIPS).filter_map(|c| c.get("files").and_then(Value::as_object)) {
        if let Some(p) = files.values().filter_map(Value::as_str).find(|p| p.starts_with('/') && Path::new(p).exists()) {
            return Some(p.to_string());
        }
    }
    let files = body.get("clips")?.get(0)?.get("files")?;
    match files {
        Value::Object(m) => m.values().find_map(|v| v.as_str().map(str::to_string)),
        Value::Array(a) => a.iter().find_map(|v| v.as_str().map(str::to_string)),
        Value::String(s) => s.chars().next().map(|c| c.to_string()),
        _ => None,
    }
}

#[allow(dead_code)]
fn unused(_: Map<String, Value>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::ctx::ReqInfo;

    fn clip(key: &str, from: f64, to: f64, cams: &[&str]) -> Value {
        let files: Map<String, Value> = cams.iter().map(|c| (c.to_string(), json!(format!("/footage/{key}-{c}.mp4")))).collect();
        json!({ "key": key, "from": from, "to": to, "files": files })
    }
    fn clip_of(v: &Value) -> Clip {
        normalize(&json!({ "clips": [v] })).unwrap().clips.remove(0)
    }
    fn refused(body: Value) -> String {
        normalize(&body).unwrap_err().0
    }

    // test/exporter.test.js
    fn export(state: &str, finished_at: Option<f64>) -> Shared {
        let req = normalize(&json!({ "clips": [clip("2026-10-01_10-00-00", 0.0, 10.0, &["front"])] })).unwrap();
        Arc::new(Mutex::new(Export {
            id: random_id(), by: None, vehicle_id: "v".into(), req, state: state.into(), done_seconds: 0.0, name: String::new(), title: String::new(), file: PathBuf::from("/nonexistent/x.mp4"),
            created_at: finished_at.unwrap_or(0.0), finished_at, job_id: Value::Null, error: None, notes: Vec::new(), bytes: 0, cancel: false, pid: None, encoder: None, passes: 1.0, files: Vec::new(), made: 0.0, probes: HashMap::new(),
        }))
    }

    fn random_id() -> String {
        crate::ui::packs::random_hex(8)
    }

    #[test]
    fn the_list_keeps_what_is_waiting_running_done_and_the_newest_ended() {
        let now = 1e13;
        let mut all = vec![export("running", None), export("waiting", None), export("done", Some(now - 2.0 * KEEP_MS)), export("failed", Some(now - 2.0 * KEEP_MS)), export("expired", Some(now - 2.0 * KEEP_MS))];
        for i in 0..(KEEP_LISTED + 10) {
            all.push(export(if i % 2 == 0 { "cancelled" } else { "failed" }, Some(now - 1000.0 * (i as f64 + 1.0))));
        }
        trim_list(&mut all, now);
        let states: Vec<String> = all.iter().map(|x| x.lock().unwrap().state.clone()).collect();
        assert_eq!(&states[..3], ["running", "waiting", "done"]);
        assert_eq!(all.len(), 3 + KEEP_LISTED, "the old ended ones and the oldest beyond the limit go");
        let oldest = all[3..].iter().map(|x| x.lock().unwrap().finished_at.unwrap()).fold(f64::INFINITY, f64::min);
        assert_eq!(oldest, now - 1000.0 * KEEP_LISTED as f64);
    }

    #[test]
    fn a_hung_size_probe_is_killed_at_its_limit_or_on_cancel() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lean-export-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p.to_string_lossy().into_owned()
        };
        let (hung, good) = (script("hung", "exec sleep 30\n"), script("good", "echo 1280x960\n"));
        let x = export("running", None);
        let began = std::time::Instant::now();
        assert_eq!(probe_video(&hung, &x, "a.mp4", Duration::from_millis(300)), None);
        assert!(began.elapsed() < Duration::from_secs(5));
        assert_eq!(x.lock().unwrap().pid, None);
        let (y, h) = (x.clone(), hung.clone());
        let t = std::thread::spawn(move || probe_video(&h, &y, "a.mp4", Duration::from_secs(30)));
        let began = std::time::Instant::now();
        while x.lock().unwrap().pid.is_none() {
            std::thread::sleep(Duration::from_millis(10));
        }
        x.lock().unwrap().cancel = true;
        assert_eq!(t.join().unwrap(), None);
        assert!(began.elapsed() < Duration::from_secs(5), "a cancel ends it");
        x.lock().unwrap().cancel = false;
        assert_eq!(probe_video(&good, &x, "a.mp4", Duration::from_secs(5)), Some(Probe { w: 1280, h: 960, seconds: None }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_probe_gives_the_size_and_the_length() {
        let p = |t: &str| parse_probe(t).map(|p| (p.w, p.h, p.seconds));
        assert_eq!(p("1280x960x59.9\n60.1\n"), Some((1280, 960, Some(59.9))));
        assert_eq!(p("1280x960xN/A\n60.1\n"), Some((1280, 960, Some(60.1))), "the file's length when the video has none");
        assert_eq!(p("1280x960xN/A\nN/A\n"), Some((1280, 960, None)));
        assert_eq!(p("60.1\n"), None, "no video in it");
        assert_eq!(p(""), None);
    }

    type Hook = Box<dyn FnOnce() + Send>;
    /// One car whose footage is this folder; its hook runs as the clips are joined.
    struct Car(PathBuf, Mutex<Option<Hook>>);
    impl UiCtx for Car {
        fn setting(&self, _: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn set_setting(&self, _: &str, _: &Value) -> Result<(), String> {
            Ok(())
        }
        fn has_setting_prefix(&self, _: &str) -> Result<bool, String> {
            Ok(false)
        }
        fn announce(&self, _: &str) {}
        fn audit(&self, _: Level, _: &str) {}
        fn log(&self, _: Level, _: &str, _: &str) {}
        fn user(&self, _: &ReqInfo) -> Option<String> {
            None
        }
        fn session_hash(&self, _: &ReqInfo) -> Option<String> {
            None
        }
        fn recently_confirmed(&self, _: &ReqInfo) -> bool {
            false
        }
        fn is_secure(&self, _: &ReqInfo) -> bool {
            false
        }
        fn client_key(&self, _: &ReqInfo) -> String {
            String::new()
        }
        fn pending_code(&self, _: &ReqInfo) -> bool {
            false
        }
        fn setup_only(&self, _: &ReqInfo) -> bool {
            false
        }
        fn job_start(&self, _: Value) -> Result<Value, String> {
            Ok(json!(7))
        }
        fn job_update(&self, _: &Value, fields: Value) {
            if fields["detail"] == "Joining the clips…" {
                let hook = self.1.lock().unwrap().take();
                if let Some(f) = hook {
                    f();
                }
            }
        }
        fn job_finish(&self, _: &Value, _: Value) {}
        fn vehicle(&self, _: &str) -> Option<VehicleRef> {
            Some(car())
        }
        fn resolve_footage(&self, p: &str) -> Option<(PathBuf, VehicleRef)> {
            crate::media::resolve_inside(p, std::slice::from_ref(&self.0)).map(|real| (real, car()))
        }
        fn speeds_for(&self, _: &Path) -> Option<Vec<Option<f64>>> {
            None
        }
        fn late_starts(&self, _: &str) -> Box<dyn Fn(&Path) -> u32> {
            Box::new(|p: &Path| if p.to_string_lossy().contains(LATE) { 25 } else { 0 })
        }
        fn viewer_car_data(&self) -> Result<Value, String> {
            Ok(Value::Null)
        }
    }
    fn car() -> VehicleRef {
        VehicleRef { id: "car".into(), name: "Car".into() }
    }

    /// A folder with footage, and an ffmpeg and ffprobe that only pretend: ffmpeg logs what it was
    /// asked and writes its file; ffprobe says the length written in the camera file.
    struct Bench {
        dir: PathBuf,
        ctx: Arc<Car>,
    }
    impl Bench {
        fn new() -> Bench {
            let dir = std::env::temp_dir().join(format!("lean-export-{}", random_id()));
            std::fs::create_dir_all(dir.join("footage")).unwrap();
            let ffmpeg = format!("echo \"$*\" >> '{}'\nfor a; do out=\"$a\"; done\necho video > \"$out\"\n", dir.join("ffmpeg.log").display());
            let ffprobe = "for a; do f=\"$a\"; done\n[ -e \"$f\" ] || exit 1\necho \"1280x960x$(cat \"$f\")\"\n".to_string();
            let ctx = Arc::new(Car(dir.join("footage"), Mutex::new(None)));
            let b = Bench { dir, ctx };
            b.tool("ffmpeg", &ffmpeg);
            b.tool("ffprobe", &ffprobe);
            b
        }
        /// A program of this bench, or another in its place.
        fn tool(&self, name: &str, body: &str) {
            use std::os::unix::fs::PermissionsExt;
            let p = self.dir.join(name);
            let _ = std::fs::remove_file(&p);
            std::fs::write(&p, format!("#!/bin/sh\n{body}")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            // (another test starting a program at this moment can hold the file just written: "text file busy")
            for _ in 0..500 {
                if Command::new(&p).arg("/dev/null").output().is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        /// ffmpeg as it is, with `more` run after it wrote a file: $all is what it was asked, $out
        /// its file, $dir this bench's folder.
        fn ffmpeg_and(&self, more: &str) {
            let dir = self.dir.display();
            self.tool("ffmpeg", &format!("dir='{dir}'\nall=\"$*\"\nfor a; do out=\"$a\"; done\ncase \"$out\" in /dev/null) exit 0;; esac\necho \"$all\" >> \"$dir/ffmpeg.log\"\ncase \"$out\" in -) ;; *) echo video > \"$out\";; esac\n{more}\nexit 0\n"));
        }
        /// A clip of these cameras, each file this many seconds long.
        fn clip(&self, key: &str, from: f64, to: f64, cams: &[(&str, &str)]) -> Value {
            let mut files = Map::new();
            for (cam, seconds) in cams {
                let p = self.dir.join("footage").join(format!("{key}-{cam}.mp4"));
                std::fs::write(&p, seconds).unwrap();
                files.insert(cam.to_string(), json!(p.to_string_lossy()));
            }
            json!({ "key": key, "from": from, "to": to, "files": files })
        }
        fn exporter(&self) -> Arc<Exporter> {
            self.exporter_on(&[])
        }
        fn exporter_on(&self, gpu: &[&str]) -> Arc<Exporter> {
            let tool = |n: &str| self.dir.join(n).to_string_lossy().into_owned();
            let cfg = ExporterCfg { dir: self.dir.join("exports"), ffmpeg: tool("ffmpeg"), ffprobe: Some(tool("ffprobe")), gpu: !gpu.is_empty(), gpu_encoders: gpu.iter().map(|g| g.to_string()).collect() };
            Exporter::new(cfg, self.ctx.clone())
        }
        /// Start it and wait until it has ended.
        fn run(&self, e: &Arc<Exporter>, body: Value) -> Value {
            let id = e.start(&car(), None, &body).unwrap()["id"].as_str().unwrap().to_string();
            let until = std::time::Instant::now() + Duration::from_secs(60);
            loop {
                let x = e.get(&id).unwrap();
                if !matches!(x["state"].as_str(), Some("waiting" | "running")) {
                    return x;
                }
                assert!(std::time::Instant::now() < until, "{x}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        /// What ffmpeg was asked for each part (not the joins).
        fn parts(&self) -> Vec<String> {
            let log = std::fs::read_to_string(self.dir.join("ffmpeg.log")).unwrap_or_default();
            log.lines().filter(|l| l.contains("-filter_complex")).map(str::to_string).collect()
        }
    }
    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    fn notes_of(x: &Value) -> Vec<&str> {
        x["notes"].as_array().unwrap().iter().map(|n| n.as_str().unwrap()).collect()
    }
    fn id_of(x: &Value) -> String {
        x["id"].as_str().unwrap().to_string()
    }

    const KEY: &str = "2026-11-03_10-00-00";
    const NEXT: &str = "2026-11-03_10-01-00";
    /// A clip the car named 25 seconds late
    const LATE: &str = "2026-11-03_13-00-51";

    #[test]
    fn finished_exports_are_still_there_after_a_restart() {
        let b = Bench::new();
        let e = b.exporter();
        let one = b.run(&e, json!({ "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60")])] }));
        let each = b.run(&e, json!({ "camera": "each", "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60"), ("back", "60")])] }));
        assert_eq!((one["state"].as_str(), each["state"].as_str()), (Some("done"), Some("done")), "{one} {each}");
        let (file, back) = (e.file(&id_of(&one), None).unwrap(), e.file(&id_of(&each), Some("back")).unwrap());
        drop(e);
        // an export of a version that kept no details, one whose details are damaged, and one whose video is gone
        let exports = b.dir.join("exports");
        let (old, damaged, gone, half) = ("0123456789abcdef", "00000000000000aa", "00000000000000bb", "00000000000000cc");
        std::fs::write(exports.join(format!("{old}.mp4")), "video").unwrap();
        std::fs::write(exports.join(format!("{damaged}.mp4")), "video").unwrap();
        std::fs::write(exports.join(format!("{damaged}.json")), "{\"id\":").unwrap();
        std::fs::write(exports.join(format!("{gone}.json")), "{\"name\":\"x.mp4\",\"finishedAt\":1,\"bytes\":5}").unwrap();
        // and one of separate files that was still being made
        std::fs::create_dir_all(exports.join(format!("{half}.work"))).unwrap();
        std::fs::write(exports.join(format!("{half}-front.mp4")), "video").unwrap();

        let e = b.exporter();
        e.tidy().unwrap();
        assert_eq!(e.get(&id_of(&one)), Some(one.clone()), "told as before");
        assert_eq!(e.get(&id_of(&each)), Some(each.clone()));
        assert_eq!(e.file(&id_of(&one), None), Some(file.clone()));
        assert_eq!(e.file(&id_of(&each), Some("back")), Some(back));
        assert!(e.file(old, None).is_some() && e.file(damaged, None).is_some());
        assert!(e.list(Some("car")).iter().any(|x| x["id"] == old), "listed with the car's: whose it was is not known");
        assert_eq!((e.get(gone), e.get(half)), (None, None));
        assert!(!exports.join(format!("{half}-front.mp4")).exists());

        // a day later the video and its details go together
        let x = e.find(&id_of(&one)).unwrap();
        x.lock().unwrap().finished_at = Some(now_ms() - KEEP_MS - 1000.0);
        e.tidy().unwrap();
        assert!(!file.0.exists() && !record_file(&file.0).exists());
        assert!(exports.join(format!("{}.json", id_of(&each))).exists());
    }

    #[test]
    fn a_clip_named_late_shows_the_time_it_was_recorded() {
        let b = Bench::new();
        b.ffmpeg_and("case \"$out\" in part-*.mp4) cat part-*.ass > \"$dir/drawn.ass\";; esac");
        let e = b.exporter();
        let x = b.run(&e, json!({ "clips": [b.clip(LATE, 4.0, 60.0, &[("front", "60"), ("back", "30")])] }));
        assert_eq!(x["state"], "done", "{x}");
        assert_eq!(x["name"], "Sentry Car 2026-11-03 1-00-30 PM.mp4");
        assert_eq!(x["title"], "Export Car: 2026-11-03 1:00:30 PM to 1:01:26 PM");
        assert_eq!(notes_of(&x), ["Rear at 1:00:26 PM ends early (black after that)"]);
        assert!(b.parts()[0].contains(&format!("{LATE}-front.mp4")), "the file keeps its name");
        let drawn = std::fs::read_to_string(b.dir.join("drawn.ass")).unwrap();
        assert!(drawn.contains(",,2026-11-03 1:00:30 PM") && drawn.contains(",,2026-11-03 1:01:25 PM") && !drawn.contains("1:01:26 PM"), "{drawn}");
    }

    #[test]
    fn a_camera_that_ends_before_the_start_is_black_and_the_others_stay() {
        let b = Bench::new();
        let e = b.exporter();
        let x = b.run(&e, json!({ "clips": [b.clip(KEY, 40.0, 55.0, &[("front", "60"), ("back", "30")]), b.clip(NEXT, 40.0, 55.0, &[("front", "20")])] }));
        assert_eq!(x["state"], "done", "{x}");
        assert_eq!(x["seconds"], 15, "the second clip has nothing there");
        let parts = b.parts();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].contains("-ss 40.000 -t 15.000 -i") && parts[0].contains("-front.mp4") && !parts[0].contains("-back.mp4"), "{}", parts[0]);
        assert_eq!(notes_of(&x), ["Rear at 10:00:00 AM ends before the part chosen (black)", "the clip at 10:01:00 AM ends before the part chosen (left out)"]);
    }

    #[test]
    fn separate_files_stay_in_step() {
        let b = Bench::new();
        let e = b.exporter();
        // the first clip is 59 s long (asked as 60) with a short rear camera; the second has no rear one
        let x = b.run(&e, json!({ "camera": "each", "clips": [b.clip(KEY, 0.0, 60.0, &[("front", "59"), ("back", "30")]), b.clip(NEXT, 0.0, 60.0, &[("front", "58")])] }));
        assert_eq!(x["state"], "done", "{x}");
        assert_eq!(x["seconds"], 117);
        let parts = b.parts();
        // the output's own length (the last -t) of every part: the same for both cameras
        let ends: Vec<&str> = parts.iter().map(|p| p.rsplit(" -t ").next().unwrap().split(' ').next().unwrap()).collect();
        assert_eq!(ends, ["59.000", "58.000", "59.000", "58.000"]);
        assert!(parts[2].contains("-back.mp4") && parts[2].contains("tpad=stop_duration=59.000"), "{}", parts[2]);
        assert!(notes_of(&x).contains(&"Rear at 10:00:00 AM ends early (black after that)"), "{x}");
    }

    #[test]
    fn an_export_waits_for_a_share_that_went_away() {
        let b = Bench::new();
        // the share goes once the first part is made
        b.ffmpeg_and("case \"$out\" in part-0.mp4) mv \"$dir/footage\" \"$dir/aside\";; esac");
        let e = b.exporter();
        let body = json!({ "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60")]), b.clip(NEXT, 0.0, 10.0, &[("front", "60")])] });
        let (aside, footage) = (b.dir.join("aside"), b.dir.join("footage"));
        let back = std::thread::spawn(move || {
            let until = std::time::Instant::now() + Duration::from_secs(30);
            while !aside.exists() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(700));
            std::fs::rename(&aside, &footage).unwrap();
        });
        let x = b.run(&e, body.clone());
        back.join().unwrap();
        assert_eq!((x["state"].as_str(), x["seconds"].as_f64()), (Some("done"), Some(20.0)), "{x}");
        assert!(notes_of(&x).is_empty() && b.parts().len() == 2, "{x}");
        // and one whose share stays away has failed, and says why; an empty folder is left in its place
        b.ffmpeg_and("case \"$out\" in part-0.mp4) mv \"$dir/footage\" \"$dir/aside\"; mkdir \"$dir/footage\";; esac");
        let x = b.run(&e, body);
        assert_eq!(x["state"], "failed", "{x}");
        assert!(x["error"].as_str().unwrap().contains("share went away"), "{x}");
    }

    #[test]
    fn a_part_the_share_failed_in_is_rendered_again_and_a_damaged_camera_is_named() {
        let b = Bench::new();
        b.ffmpeg_and("case \"$all\" in *filter_complex*) [ -e \"$dir/once\" ] || { touch \"$dir/once\"; echo '[in#0/mov @ 0x1] Error during demuxing: Input/output error' >&2; };; esac");
        let e = b.exporter();
        let body = json!({ "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60"), ("back", "60")])] });
        let x = b.run(&e, body.clone());
        assert_eq!(x["state"], "done", "{x}");
        assert!(notes_of(&x).is_empty() && b.parts().len() == 2, "read again whole: {x}");
        // cut off while it was copied: ffmpeg goes on to the end, black from there
        b.ffmpeg_and("case \"$all\" in *filter_complex*) echo '[in#1/mov @ 0x1] Error during demuxing: Invalid data found when processing input' >&2;; esac");
        let x = b.run(&e, body.clone());
        assert_eq!(notes_of(&x), ["Rear at 10:00:00 AM is damaged (black where it could not be read)"]);
        b.ffmpeg_and("case \"$all\" in *filter_complex*) echo '[mov @ 0x1] stream 0, offset 0x1234: partial file' >&2;; esac");
        let x = b.run(&e, body.clone());
        assert_eq!(notes_of(&x), ["a camera at 10:00:00 AM is damaged (black where it could not be read)"]);
        let mut one = body;
        one["camera"] = json!("back");
        let x = b.run(&e, one);
        assert_eq!((x["state"].as_str(), notes_of(&x)), (Some("done"), vec!["Rear at 10:00:00 AM is damaged (black where it could not be read)"]));
    }

    #[test]
    fn a_gpu_that_failed_once_is_used_for_the_next_export() {
        let encoders = |b: &Bench| b.parts().iter().map(|p| if p.contains("h264_nvenc") { "gpu" } else { "cpu" }).collect::<Vec<_>>();
        let fail_once = |what: &str| format!("case \"$all\" in {what}) [ -e \"$dir/once\" ] || {{ touch \"$dir/once\"; echo 'no session' >&2; exit 1; }};; esac");
        // it fails on an export
        let b = Bench::new();
        b.ffmpeg_and(&fail_once("*filter_complex*h264_nvenc*"));
        let e = b.exporter_on(&["h264_nvenc"]);
        for _ in 0..2 {
            let x = b.run(&e, json!({ "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60")])] }));
            assert_eq!(x["state"], "done", "{x}");
        }
        assert_eq!(encoders(&b), ["gpu", "cpu", "gpu"]);
        // it is busy when it is tried out
        let b = Bench::new();
        b.ffmpeg_and(&fail_once("*320x240*h264_nvenc*"));
        let e = b.exporter_on(&["h264_nvenc"]);
        for _ in 0..2 {
            let x = b.run(&e, json!({ "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60")])] }));
            assert_eq!(x["state"], "done", "{x}");
        }
        assert_eq!(encoders(&b), ["cpu", "gpu"]);
    }

    #[test]
    fn separate_files_take_their_size_from_the_first_clip_that_opens() {
        let b = Bench::new();
        // (a damaged file says nothing)
        b.tool("ffprobe", "for a; do f=\"$a\"; done\n[ \"$(cat \"$f\")\" = bad ] || echo \"1448x938x$(cat \"$f\")\"\n");
        let e = b.exporter();
        let x = b.run(&e, json!({ "camera": "each", "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60"), ("back", "bad")]), b.clip(NEXT, 0.0, 10.0, &[("front", "60"), ("back", "60")])] }));
        assert_eq!(x["state"], "done", "{x}");
        let parts = b.parts();
        assert_eq!(parts.len(), 4);
        assert!(parts[2].contains("color=c=black:s=1448x938"), "{}", parts[2]);
        assert!(parts[3].contains("scale=1448:938:force_original_aspect_ratio=decrease,pad=1448:938"), "{}", parts[3]);
    }

    #[test]
    fn a_file_that_is_gone_is_left_out_and_others_are_refused() {
        let b = Bench::new();
        let e = b.exporter();
        let body = json!({ "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60"), ("back", "60")]), b.clip(NEXT, 0.0, 10.0, &[("front", "60")])] });
        let path = |c: usize, cam: &str| body["clips"][c]["files"][cam].as_str().unwrap().to_string();
        std::fs::remove_file(path(0, "front")).unwrap();
        std::fs::remove_file(path(1, "front")).unwrap();
        assert_eq!(first_file(&body), Some(path(0, "back")), "the first one still there tells whose it is");
        let x = b.run(&e, body.clone());
        assert_eq!(x["state"], "done", "{x}");
        assert_eq!(x["seconds"], 10);
        assert_eq!(notes_of(&x), ["Front at 10:00:00 AM is no longer there (black)", "the clip at 10:01:00 AM is no longer there (left out)"]);
        std::fs::remove_file(path(0, "back")).unwrap();
        let (status, why) = e.start(&car(), None, &body).unwrap_err();
        assert!(status == 400 && why.contains("no longer there"), "{why}");
        for bad in ["/nowhere/at/all.mp4".to_string(), format!("{}/x/../y.mp4", b.dir.join("footage").display()), b.dir.join("ffmpeg").to_string_lossy().into_owned()] {
            let (status, why) = e.start(&car(), None, &json!({ "clips": [{ "key": KEY, "from": 0, "to": 5, "files": { "front": bad } }] })).unwrap_err();
            assert!(status == 400 && why.contains("is not in Car's footage"), "{why}");
        }
    }

    #[test]
    fn a_cancel_as_the_export_finishes_counts() {
        let b = Bench::new();
        let e = b.exporter();
        let same = e.clone();
        let hook: Hook = Box::new(move || {
            let id = id_of(&same.list(None)[0]);
            assert!(same.cancel(&id));
        });
        *b.ctx.1.lock().unwrap() = Some(hook);
        let x = b.run(&e, json!({ "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60")])] }));
        assert_eq!(x["state"], "cancelled", "{x}");
        assert_eq!(e.file(&id_of(&x), None), None);
        let left: Vec<String> = std::fs::read_dir(b.dir.join("exports")).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).filter(|n| !n.ends_with(".work")).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn an_account_can_only_have_so_many_waiting_and_the_newest_files_stay() {
        let b = Bench::new();
        // every export stays where it is until the file goes
        let hold = b.dir.join("hold");
        std::fs::write(&hold, "").unwrap();
        b.ffmpeg_and("while [ -e \"$dir/hold\" ]; do sleep 0.05; done");
        let e = b.exporter();
        let body = json!({ "clips": [b.clip(KEY, 0.0, 10.0, &[("front", "60")])] });
        let ids: Vec<String> = (0..MAX_OPEN_EACH).map(|_| id_of(&e.start(&car(), Some("kid"), &body).unwrap())).collect();
        let (status, why) = e.start(&car(), Some("kid"), &body).unwrap_err();
        assert!(status == 429 && why.contains("cancel one"), "{why}");
        assert!(e.start(&car(), Some("owner"), &body).is_ok(), "another account's is taken");
        assert!(e.cancel(&ids[MAX_OPEN_EACH - 1]));
        assert!(e.start(&car(), Some("kid"), &body).is_ok(), "a cancel frees a place");
        for i in 0..(MAX_OPEN_ALL - MAX_OPEN_EACH - 1) {
            e.start(&car(), Some(&format!("other {}", i / 5)), &body).unwrap();
        }
        let (status, why) = e.start(&car(), Some("new"), &body).unwrap_err();
        assert!(status == 429 && why.contains("Try again"), "{why}");
        // all are made, and only the newest files are left without a tidy
        std::fs::remove_file(&hold).unwrap();
        let count = |state: &str| e.list(None).iter().filter(|x| x["state"] == state).count();
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while count("done") != KEEP_FILES || count("expired") != MAX_OPEN_ALL - KEEP_FILES {
            assert!(std::time::Instant::now() < until, "{:?}", e.list(None));
            std::thread::sleep(Duration::from_millis(20));
        }
        let videos = std::fs::read_dir(b.dir.join("exports")).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().ends_with(".mp4")).count();
        assert_eq!(videos, KEEP_FILES);
    }

    #[test]
    fn an_export_leaves_room_for_the_server() {
        let b = Bench::new();
        let e = b.exporter();
        let body = json!({ "clips": [b.clip(KEY, 0.0, 20.0, &[("front", "60")])] });
        // too little before it starts, and too little once its first part is there
        for (free, parts) in [(500e6, 0), (1e9 + 3.0, 1)] {
            *e.room.lock().unwrap() = Some((free, 1e9));
            let x = b.run(&e, body.clone());
            assert_eq!(x["state"], "failed", "{x}");
            assert!(x["error"].as_str().unwrap().contains("must stay free for the server itself"), "{x}");
            assert_eq!(b.parts().len(), parts);
            let left = std::fs::read_dir(b.dir.join("exports")).unwrap().flatten().filter(|f| !f.file_name().to_string_lossy().ends_with(".work")).count();
            assert_eq!(left, 0);
        }
        *e.room.lock().unwrap() = Some((2e9, 1e9));
        let x = b.run(&e, body);
        assert_eq!(x["state"], "done", "{x}");
        assert_eq!((kept_free(500e9), kept_free(10e9)), (1e9, 200e6), "a small disk keeps less");
    }

    #[test]
    fn wall_clock() {
        assert_eq!(wall_at("2026-11-03_23-59-50", 15.0, false), "2026-11-04 12:00:05 AM");
        assert_eq!(wall_at("2026-11-03_13-00-00", 5.9, true), "2026-11-03 13:00:05");
        assert_eq!(wall_at("nonsense", 0.0, false), "");
    }

    #[test]
    fn requests_are_checked() {
        assert!(refused(json!({ "clips": [] })).contains("start and an end"));
        assert!(refused(json!({ "clips": [{ "key": "x", "files": { "front": "/a" }, "from": 0, "to": 5 }] })).contains("no valid time"));
        assert!(refused(json!({ "clips": [{ "key": "2026-11-03_10-00-00", "files": {}, "from": 0, "to": 5 }] })).contains("no video"));
        assert!(refused(json!({ "clips": [clip("2026-11-03_10-00-00", 5.0, 5.2, &["front"])] })).contains("no time to export"));
        let long: Vec<Value> = (0..61).map(|i| clip(&format!("2026-11-03_10-{:02}-00", i % 60), 0.0, 60.0, &["front"])).collect();
        assert!(refused(json!({ "clips": long })).contains("60 minutes"));
        assert!(refused(json!({ "clips": [clip("2026-11-03_10-00-00", 0.0, 5.0, &["front"])], "camera": "trunk" })).contains("each camera on its own, or one camera"));
        assert!(refused(json!({ "clips": [clip("2026-11-03_10-00-00", 0.0, 5.0, &["front"])], "camera": "back" })).contains("None of these clips has the Rear camera"));
        let ok = normalize(&json!({ "clips": [clip("2026-11-03_10-00-00", 40.0, 60.0, &["front"]), clip("2026-11-03_10-01-00", 0.0, 15.0, &["front"])], "units": "kmh" })).unwrap();
        assert_eq!((ok.camera.as_str(), ok.units.as_str(), ok.seconds), ("grid", "kmh", 35.0));
        let only = normalize(&json!({ "clips": [{ "key": "2026-11-03_10-00-00", "from": 0, "to": 5, "files": { "front": "/a", "evil": "/b" } }] })).unwrap();
        assert_eq!(only.clips[0].files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["front"]);
    }

    #[test]
    fn each_camera_is_a_file_of_its_own() {
        let req = normalize(&json!({ "clips": [clip("2026-11-03_10-00-00", 0.0, 5.0, &["back", "front"]), clip("2026-11-03_10-01-00", 0.0, 5.0, &["front", "right_repeater"])], "camera": "each" })).unwrap();
        assert_eq!(req.camera, "each");
        assert_eq!(cams_of(&req.clips), ["front", "back", "right_repeater"], "the cameras any clip has, in the usual order");
        assert_eq!(cam_file_name("Sentry Car 2026-11-03 10-00-00.mp4", "back"), "Sentry Car 2026-11-03 10-00-00 Rear.mp4");
        // up to three hours of video in all: 45 minutes of four cameras, not 46
        let four = |mins: usize| -> Vec<Value> { (0..mins).map(|i| clip(&format!("2026-11-03_{:02}-{:02}-00", 10 + i / 60, i % 60), 0.0, 60.0, &["front", "back", "left_repeater", "right_repeater"])).collect() };
        assert!(normalize(&json!({ "clips": four(45), "camera": "each" })).is_ok());
        assert!(refused(json!({ "clips": four(46), "camera": "each" })).contains("up to 45 minutes for 4 cameras"));
        assert!(normalize(&json!({ "clips": four(46), "camera": "grid" })).is_ok(), "the grid keeps its 60 minutes");
    }

    #[test]
    fn a_full_disk_is_said_in_plain_words() {
        for errno in [libc::ENOSPC, libc::EDQUOT] {
            assert_eq!(io_error(std::io::Error::from_raw_os_error(errno)), NO_ROOM);
        }
        assert!(io_error(std::io::Error::from_raw_os_error(libc::EACCES)).contains("ermission denied"));
        let dir = std::env::temp_dir();
        assert!(stopped_by_full_disk("[out#0/mp4 @ 0x1] Error closing file: No space left on device\nConversion failed!", &dir), "whatever line it is in");
        assert!(!stopped_by_full_disk("Invalid data found when processing input", &dir));
        // a minute made 20 MB of a ten-minute video: 200 MB of clips, and the joined one beside them
        assert_eq!(room_taken(20e6, 60.0, 600.0, 0.0, 1.0).round(), 400e6);
        assert_eq!(room_taken(200e6, 600.0, 600.0, 0.0, ROOM_LEAST).round(), 400e6, "all made: known, not guessed");
        // six cameras: five finished ones, and the last one twice
        assert_eq!(room_taken(20e6, 60.0, 600.0, 5.0, 1.0).round(), 1400e6);
        // a bright first minute of a half hour that is dark after it is not stopped with 600 MB free
        assert!(room_taken(20e6, 60.0, 1800.0, 0.0, ROOM_LEAST) < 600e6);
        let full = room_error(NO_ROOM, Some((12e6, 1e9)));
        assert!(full.contains("data folder is full (12 MB free") && !full.contains("os error") && full.ends_with("stretch."), "{full}");
        let short = room_error(&format!("{NO_ROOM}:1200000000"), Some((300e6, 1e9)));
        assert!(short.contains("needs about 1.2 GB there while it is made, and 300 MB is free."), "{short}");
    }

    #[test]
    fn grid_layout() {
        let hw3 = layout_for(&[clip_of(&clip("2026-11-03_10-00-00", 0.0, 5.0, &["front", "back"]))], "grid");
        assert_eq!(hw3.cams, ["front", "back", "left_repeater", "right_repeater"]);
        assert_eq!((hw3.cols, hw3.w, hw3.h), (2, Some(1280), Some(960)));
        let hw4 = layout_for(&[clip_of(&clip("2026-11-03_10-00-00", 0.0, 5.0, &["front", "left_pillar"]))], "grid");
        assert_eq!(hw4.cams, ["left_pillar", "front", "right_pillar", "left_repeater", "back", "right_repeater"]);
        assert_eq!((hw4.cols, hw4.w, hw4.h), (3, Some(1920), Some(960)));
        assert_eq!(layout_for(&[clip_of(&clip("2026-11-03_10-00-00", 0.0, 5.0, &["front"]))], "back").cams, ["back"]);
    }

    #[test]
    fn overlay() {
        let c = clip_of(&clip("2026-11-03_10-00-00", 1.5, 4.0, &["front"]));
        let layout = layout_for(std::slice::from_ref(&c), "grid");
        let ass = overlay_ass(&c, Some(&[Some(0.0), Some(10.0), Some(20.0), None, Some(30.0)]), "mph", false, layout.w, layout.h, &layout);
        let lines: Vec<&str> = ass.split('\n').filter(|l| l.starts_with("Dialogue: 0,") && l.contains(",Bar,")).collect();
        let texts: Vec<&str> = lines.iter().map(|l| l.split(",Bar,,0,0,0,,").nth(1).unwrap()).collect();
        assert_eq!(texts, ["2026-11-03 10:00:01 AM   22 mph", "2026-11-03 10:00:02 AM   45 mph", "2026-11-03 10:00:03 AM"]);
        assert!(lines[0].starts_with("Dialogue: 0,0:00:00.00,0:00:00.50,"));
        assert!(lines[2].contains(",0:00:01.50,0:00:02.50,"));
        assert!(ass.contains("{\\pos(648,8)}Rear"));
        let one = layout_for(std::slice::from_ref(&c), "front");
        assert!(overlay_ass(&c, Some(&[Some(0.0), Some(10.0)]), "kmh", true, Some(640), Some(480), &one).contains("10:00:01   36 km/h"));
    }

    #[test]
    fn ffmpeg_args() {
        let c = clip_of(&clip("2026-11-03_10-00-00", 12.5, 30.0, &["front", "back"]));
        let s = part_args(&c, &layout_for(std::slice::from_ref(&c), "grid"), "part-0.ass", "part-0.mp4", "libx264").join(" ");
        assert!(s.contains("-ss 12.500 -t 17.500 -i /footage/2026-11-03_10-00-00-front.mp4"));
        assert!(s.contains("-f lavfi -t 17.500 -i color=c=black:s=640x480"));
        assert!(s.contains("xstack=inputs=4:layout=0_0|640_0|0_480|640_480"));
        assert!(s.contains("subtitles=part-0.ass"));
        assert!(s.contains("-c:v libx264 -preset veryfast -crf 23 -r 30"));
    }

    #[test]
    fn download_name() {
        assert_eq!(disposition("Sentry Car 2026-11-03 10-00-02 AM.mp4"), "attachment; filename=\"Sentry Car 2026-11-03 10-00-02 AM.mp4\"; filename*=UTF-8''Sentry%20Car%202026-11-03%2010-00-02%20AM.mp4");
        assert_eq!(disposition("Ö.mp4"), "attachment; filename=\"_.mp4\"; filename*=UTF-8''%C3%96.mp4");
        assert_eq!(mb(3_400_000), "3 MB");
        assert_eq!(mb(1_250_000_000), "1.3 GB");
        assert_eq!(clock_len(3.5), "0:04");
        assert_eq!(clock_len(3725.0), "1:02:05");
    }
}
