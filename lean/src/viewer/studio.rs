//! The Studio viewer's file routes (server/studioApi.js and the
//! /api/studio/* routes of index.js), the real-path guard they all go
//! through (safePath.js createRealGuard: a share is not trusted, so every
//! symlink is followed and the result must stay inside an allowed root; the
//! data and system folders only through a root that lies inside them), and
//! the clip filmstrips (src/main/clipThumbnails.js). Nothing here writes to
//! the footage.

use super::clip_starts::{self, Lates};
use super::ctx::Ctx;
use super::js;
use super::telemetry_api::{Limiter, Places};
use crate::mp4;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// path.resolve of an absolute path: . and .. taken out
pub fn resolve_abs(p: &str) -> PathBuf {
    let mut out = PathBuf::from("/");
    for c in Path::new(p).components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(x) => out.push(x),
            _ => {}
        }
    }
    out
}

fn inside(abs: &Path, root: &Path) -> bool {
    abs == root || abs.starts_with(root)
}

/// A guard over roots (createRealGuard): the real path of p when it is inside one, else None.
pub struct Guard {
    pub roots: Vec<PathBuf>,
    pub deny: Vec<PathBuf>,
}

impl Guard {
    fn real_roots(&self, abs: Option<&Path>) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for r in &self.roots {
            let r = resolve_abs(&r.to_string_lossy());
            let Ok(real) = std::fs::canonicalize(&r) else { continue };
            if abs.map_or(true, |a| inside(a, &r) || inside(a, &real)) {
                out.push(real);
            }
        }
        out
    }

    fn allowed_in(&self, real: &Path, roots: &[PathBuf]) -> bool {
        let denied: Vec<PathBuf> = self.deny.iter().map(|d| std::fs::canonicalize(d).unwrap_or_else(|_| resolve_abs(&d.to_string_lossy()))).collect();
        roots.iter().any(|root| inside(real, root) && denied.iter().all(|d| !inside(real, d) || inside(root, d)))
    }

    pub fn resolve(&self, p: &str) -> Option<PathBuf> {
        if p.is_empty() || p.contains('\0') || !p.starts_with('/') {
            return None;
        }
        let abs = resolve_abs(p);
        let roots = self.real_roots(Some(&abs));
        if roots.is_empty() {
            return None;
        }
        let real = std::fs::canonicalize(&abs).ok()?;
        self.allowed_in(&real, &roots).then_some(real)
    }

    /// resolve(p, { mustExist }): with `must_exist` false a path whose last parts do not
    /// exist yet is allowed (safePath.js realOrNearest: the nearest real folder, then the rest).
    pub fn resolve_with(&self, p: &str, must_exist: bool) -> Option<PathBuf> {
        if must_exist {
            return self.resolve(p);
        }
        if p.is_empty() || p.contains('\0') || !p.starts_with('/') {
            return None;
        }
        let abs = resolve_abs(p);
        let roots = self.real_roots(Some(&abs));
        if roots.is_empty() {
            return None;
        }
        let mut rest: Vec<std::ffi::OsString> = Vec::new();
        let mut cur = abs.clone();
        let real = loop {
            match std::fs::canonicalize(&cur) {
                Ok(r) => break rest.iter().rev().fold(r, |acc, x| acc.join(x)),
                Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT) | Some(libc::ENOTDIR)) => {
                    let parent = cur.parent()?.to_path_buf();
                    rest.push(cur.file_name()?.to_os_string());
                    cur = parent;
                }
                Err(_) => return None,
            }
        };
        self.allowed_in(&real, &roots).then_some(real)
    }

    /// Is an open file still inside a root (a swap after resolve)?
    pub fn fd_inside(&self, f: &std::fs::File) -> bool {
        use std::os::fd::AsRawFd;
        match std::fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd())) {
            Ok(real) => self.allowed_in(&real, &self.real_roots(None)),
            Err(_) => true,
        }
    }
}

/// The Recycle Bin and binned files are never read through the viewer.
pub fn hidden_path(p: &Path) -> bool {
    crate::media::hidden_path(&p.to_string_lossy())
}

pub fn deny_list(ctx: &dyn Ctx) -> Vec<PathBuf> {
    let run = std::env::var("RUN_DIR").unwrap_or_else(|_| "/run/sentry-six-manager".into());
    let mut d = vec![ctx.data_dir(), ctx.app_root(), PathBuf::from(run)];
    d.extend(["/proc", "/sys", "/dev", "/etc", "/root", "/run", "/boot"].map(PathBuf::from));
    d
}

pub fn output_roots(ctx: &dyn Ctx) -> Vec<PathBuf> {
    let mut r = vec![ctx.data_dir().join("converted")];
    r.extend(ctx.extra_roots());
    r
}

/// allowedRoots(): the vehicles' folders and the output folders
pub fn allowed(ctx: &dyn Ctx) -> Guard {
    let mut roots: Vec<PathBuf> = ctx.vehicles().into_iter().map(|v| v.root).collect();
    roots.extend(output_roots(ctx));
    Guard { roots, deny: deny_list(ctx) }
}

/// studioReadable: allowedRoots plus the data folder's thumbnails and exports
pub fn readable(ctx: &dyn Ctx) -> Guard {
    let mut g = allowed(ctx);
    let data = ctx.data_dir();
    g.roots.extend([data.join("thumbnails"), data.join("clip-thumbnails"), data.join("exports")]);
    g
}

/// What a watch-only caller may read of the vehicles' folders (a vehicle may point at a share that
/// holds other files too): the folders, but for those whose name starts with a dot, and in them
/// the videos, the event files Tesla writes, and whatever else the scan lists with a recording.
/// The app's own folders (converted copies, thumbnails, filmstrips, exports) are read whole.
pub struct FootageOnly {
    /// real paths
    own: Vec<PathBuf>,
    roots: Vec<PathBuf>,
}

impl FootageOnly {
    fn own(ctx: &dyn Ctx) -> Vec<PathBuf> {
        let data = ctx.data_dir();
        ["converted", "thumbnails", "clip-thumbnails", "exports"].map(|d| data.join(d)).to_vec()
    }

    /// None for a caller who may read all of the vehicles' folders.
    pub fn of(ctx: &dyn Ctx) -> Option<FootageOnly> {
        if !ctx.watch_only() {
            return None;
        }
        let real = |list: Vec<PathBuf>| -> Vec<PathBuf> { list.iter().filter_map(|p| std::fs::canonicalize(p).ok()).collect() };
        Some(FootageOnly { own: real(Self::own(ctx)), roots: real(allowed(ctx).roots) })
    }

    /// Whether `real` (a real path) may be read; `dir`: it is a folder.
    pub fn serves(&self, real: &Path, dir: bool) -> bool {
        self.own.iter().any(|r| real.starts_with(r)) || self.roots.iter().any(|r| real.strip_prefix(r).is_ok_and(|rel| footage_rel(&rel.to_string_lossy(), dir)))
    }
}

/// Whether a path below a vehicle's folder is a folder or a file of footage.
fn footage_rel(rel: &str, dir: bool) -> bool {
    if rel.split('/').any(|part| part.starts_with('.')) {
        return false;
    }
    let name = rel.rsplit('/').next().unwrap_or("").to_lowercase();
    dir || [".mp4", ".mov", ".avi", ".mkv"].iter().any(|end| name.ends_with(end)) || ["event.json", "event.png", "thumb.png"].contains(&name.as_str()) || crate::footage::classify(rel).is_some()
}

/// What this caller may read through the viewer.
pub struct Reach {
    pub guard: Guard,
    only: Option<FootageOnly>,
}

pub fn reach(ctx: &dyn Ctx) -> Reach {
    Reach { guard: readable(ctx), only: FootageOnly::of(ctx) }
}

impl Reach {
    /// The real path of p when this caller may read it (never the Recycle Bin).
    pub fn find(&self, p: &str) -> Option<PathBuf> {
        self.guard.resolve(p).filter(|r| !hidden_path(r) && self.only.as_ref().is_none_or(|o| o.serves(r, r.is_dir())))
    }

    fn confined(&self, body: &Value) -> Result<PathBuf, (u16, String)> {
        self.find(&path_of(body)).ok_or_else(|| (403, DENIED.to_string()))
    }
}

fn converter_part(name: &str) -> bool {
    name.starts_with("TEMP-H265-") || name.starts_with("TEMP-AV1-") || name.starts_with("BACKUP-") || name.find(".sentry-six-").is_some_and(|i| name[i + 12..].ends_with(".partial"))
}

/// What readDir lists of a folder: a flat RecentClips can hold tens of thousands of clips, and the
/// Viewer needs only the days there are, then the clips of one.
pub enum Only {
    All,
    /// the files whose name starts with this day
    Day(String),
    /// the sub-folders, and the first clip of each day
    Days,
}

/// The day of a clip named as the car names it ("2026-01-01_08-00-00-front.mp4").
fn clip_day(name: &str) -> Option<&str> {
    let day = name.get(..10).filter(|d| crate::footage::is_day_shape(d))?;
    (name.as_bytes().get(10) == Some(&b'_') && name.ends_with(".mp4")).then_some(day)
}

/// readDir: symlinks, the bin and the converter's work files left out
pub fn read_dir(dir: &Path) -> std::io::Result<Vec<Value>> {
    read_dir_only(dir, &Only::All).map(|(list, _)| list)
}

/// readDir of what was asked for, and whether the folder holds anything at all (a day without
/// clips is not an empty folder).
fn read_dir_only(dir: &Path, only: &Only) -> std::io::Result<(Vec<Value>, bool)> {
    let mut any = false;
    let mut kept: Vec<(std::ffi::OsString, String, std::fs::FileType)> = Vec::new();
    let mut first: HashMap<String, usize> = HashMap::new(); // a day's place in kept
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let t = e.file_type()?;
        let raw = e.file_name();
        let name = raw.to_string_lossy().into_owned();
        if t.is_symlink() || hidden_path(&dir.join(&name)) || converter_part(&name) {
            continue;
        }
        any = true;
        match only {
            Only::All => {}
            Only::Day(day) => {
                if !t.is_file() || !name.starts_with(day.as_str()) {
                    continue;
                }
            }
            Only::Days if t.is_dir() => {}
            Only::Days => {
                let Some(day) = clip_day(&name).filter(|_| t.is_file()) else { continue };
                if let Some(i) = first.get(day).copied() {
                    if raw.as_encoded_bytes() < kept[i].0.as_encoded_bytes() {
                        kept[i] = (raw, name, t);
                    }
                    continue;
                }
                first.insert(day.to_string(), kept.len());
            }
        }
        kept.push((raw, name, t));
    }
    // (libuv's scandir lists names sorted, byte by byte)
    kept.sort_by(|a, b| a.0.as_encoded_bytes().cmp(b.0.as_encoded_bytes()));
    let list = kept
        .into_iter()
        .map(|(_, name, t)| {
            let p = dir.join(&name);
            json!({ "name": name, "isDirectory": t.is_dir(), "isFile": t.is_file(), "path": p.to_string_lossy() })
        })
        .collect();
    Ok((list, any))
}

pub fn stat(p: &Path) -> Value {
    match std::fs::metadata(p) {
        Ok(m) => json!({ "size": m.size(), "isDirectory": m.is_dir(), "isFile": m.is_file(), "mtime": js::iso(crate::scanner::ms_of(m.mtime(), m.mtime_nsec())) }),
        Err(_) => Value::Null,
    }
}

/// readTextConfined: a regular file, not through a final symlink, checked again through its descriptor
pub fn read_text_confined(p: &Path, guard: &Guard, max: u64) -> Option<String> {
    let mut f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(p).ok()?;
    let md = f.metadata().ok()?;
    if !md.is_file() || !guard.fd_inside(&f) || md.len() > max {
        return None;
    }
    let mut b = Vec::new();
    f.read_to_end(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b).into_owned())
}

fn app_version(ctx: &dyn Ctx) -> Option<String> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(ctx.app_root().join("version.json")).ok()?).ok()?;
    match v.get("version") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

pub fn context(ctx: &dyn Ctx) -> Value {
    let version = app_version(ctx).map_or("web".to_string(), |v| format!("{v} (web)"));
    json!({ "version": version,
        "vehicles": ctx.vehicles().iter().map(|v| json!({ "id": v.id, "name": v.name, "root": v.root.to_string_lossy(), "timezone": v.timezone })).collect::<Vec<_>>(),
        "outputRoots": output_roots(ctx).iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>() })
}

fn appearance(ctx: &dyn Ctx) -> Result<serde_json::Map<String, Value>, (u16, String)> {
    Ok(match ctx.setting("appearance").map_err(super::ctx::failed)? {
        Some(Value::Object(o)) => o,
        _ => serde_json::Map::new(),
    })
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        _ => true,
    }
}

pub fn settings(ctx: &dyn Ctx) -> Result<Value, (u16, String)> {
    let mut out = match ctx.setting("studio-settings").map_err(super::ctx::failed)? {
        Some(Value::Object(o)) => o,
        _ => serde_json::Map::new(),
    };
    out.insert("timeFormat".into(), json!(if truthy(appearance(ctx)?.get("clock24")) { "24h" } else { "12h" }));
    Ok(Value::Object(out))
}

pub fn set_setting(ctx: &dyn Ctx, body: &Value) -> Result<Value, (u16, String)> {
    let Some(key) = body.get("key").and_then(Value::as_str).filter(|k| k.encode_utf16().count() <= 100) else { return Err((400, "Invalid setting".into())) };
    let value = body.get("value").cloned();
    let _edit = crate::setting_edit();
    if key == "timeFormat" {
        let mut a = serde_json::Map::new();
        a.insert("reduceEffects".into(), json!(false));
        for (k, v) in appearance(ctx)? {
            a.insert(k, v);
        }
        a.insert("clock24".into(), json!(value == Some(json!("24h"))));
        ctx.set_setting("appearance", Value::Object(a)).map_err(super::ctx::failed)?;
        return Ok(json!({ "ok": true }));
    }
    let mut all = match ctx.setting("studio-settings").map_err(super::ctx::failed)? {
        Some(Value::Object(o)) => o,
        _ => serde_json::Map::new(),
    };
    match value {
        // (JSON.stringify leaves out a key whose value is undefined)
        None => {
            all.remove(key);
        }
        Some(v) => {
            all.insert(key.to_string(), v);
        }
    }
    ctx.set_setting("studio-settings", Value::Object(all)).map_err(super::ctx::failed)?;
    Ok(json!({ "ok": true }))
}

const DENIED: &str = "That path is outside the vehicle shares.";

fn path_of(body: &Value) -> String {
    body.get("path").and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn confined(guard: &Guard, body: &Value) -> Result<PathBuf, (u16, String)> {
    match guard.resolve(&path_of(body)) {
        Some(r) if !hidden_path(&r) => Ok(r),
        _ => Err((403, DENIED.into())),
    }
}

/// Whether a folder was not read because its share or drive does not answer (not because it is
/// gone, or not allowed).
fn no_answer(e: &std::io::Error) -> bool {
    !matches!(e.raw_os_error(), None | Some(libc::ENOENT) | Some(libc::ENOTDIR) | Some(libc::EACCES) | Some(libc::EPERM) | Some(libc::ELOOP) | Some(libc::ENAMETOOLONG))
}

/// The clips of a folder recorded after the clocks went back on their day say so (clockBack), so
/// the Viewer plays the second pass of the repeated hour after the first. No other day has any.
fn mark_clock_back(ctx: &dyn Ctx, dir: &Path, list: &mut [Value]) {
    for v in ctx.vehicles() {
        let Some(later) = ctx.files(&v.id).map(|f| super::clock_back::later(&f, &v.timezone)).filter(|l| !l.is_empty()) else { continue };
        let root = std::fs::canonicalize(&v.root).unwrap_or(v.root);
        let Ok(below) = dir.strip_prefix(&root) else { continue };
        for e in list.iter_mut() {
            if e["isFile"] == json!(true) && later.contains(&*below.join(e["name"].as_str().unwrap_or("")).to_string_lossy()) {
                e["clockBack"] = json!(true);
            }
        }
    }
}

/// The clips the car named late say by how many seconds (lateS), for the times the Viewer shows.
fn mark_late(ctx: &dyn Ctx, dir: &Path, list: &mut [Value], lates: &dyn Fn(&str) -> Option<Lates>) {
    for v in ctx.vehicles() {
        let root = std::fs::canonicalize(&v.root).unwrap_or(v.root);
        let Ok(below) = dir.strip_prefix(&root) else { continue };
        let Some(late) = lates(&v.id) else { continue };
        for e in list.iter_mut() {
            if e["isFile"] != json!(true) {
                continue;
            }
            if let Some(s) = late.of(&below.join(e["name"].as_str().unwrap_or("")).to_string_lossy()) {
                e["lateS"] = json!(s);
            }
        }
    }
}

pub fn read_dir_route(ctx: &dyn Ctx, body: &Value) -> Result<Value, (u16, String)> {
    let away = || (503, "The folder could not be read: its share does not answer right now.".to_string());
    // (a vehicle's folder while its share is down: never told as empty, or as outside the shares)
    let down = || {
        let abs = resolve_abs(&path_of(body));
        ctx.vehicles().iter().any(|v| inside(&abs, &resolve_abs(&v.root.to_string_lossy())) && (!ctx.share_healthy(&v.id) || std::fs::canonicalize(&abs).is_err_and(|e| no_answer(&e))))
    };
    let reach = reach(ctx);
    let real = match reach.confined(body) {
        Ok(r) => r,
        Err(_) if down() => return Err(away()),
        Err(e) => return Err(e),
    };
    let only = match body.get("day") {
        None | Some(Value::Null) if body.get("daysOnly") == Some(&json!(true)) => Only::Days,
        None | Some(Value::Null) => Only::All,
        Some(Value::String(d)) if crate::footage::is_day_shape(d) => Only::Day(d.clone()),
        Some(_) => return Err((400, "Give the day as YYYY-MM-DD.".into())),
    };
    match read_dir_only(&real, &only) {
        Ok((mut list, true)) => {
            if let Some(only) = &reach.only {
                list.retain(|e| only.serves(&real.join(e["name"].as_str().unwrap_or("")), e["isDirectory"] == json!(true)));
            }
            mark_clock_back(ctx, &real, &mut list);
            // (a list of the days only shows no times)
            if !matches!(only, Only::Days) {
                mark_late(ctx, &real, &mut list, &clip_starts::lates);
            }
            Ok(Value::Array(list))
        }
        Err(e) if no_answer(&e) => Err(away()),
        _ if down() => Err(away()),
        _ => Ok(json!([])),
    }
}

pub fn read_file_route(ctx: &dyn Ctx, body: &Value) -> Result<Value, (u16, String)> {
    let reach = reach(ctx);
    let real = reach.confined(body)?;
    match read_text_confined(&real, &reach.guard, 8 * 1024 * 1024) {
        Some(text) => Ok(json!({ "text": text })),
        None => Err((404, "Not readable".into())),
    }
}

pub fn exists_route(ctx: &dyn Ctx, body: &Value) -> Value {
    json!(reach(ctx).find(&path_of(body)).is_some())
}

pub fn stat_route(ctx: &dyn Ctx, body: &Value) -> Value {
    reach(ctx).find(&path_of(body)).map_or(Value::Null, |r| stat(&r))
}

/// The most clips one request may ask the length of (web/electronApiShim.js asks for as many).
const DURATIONS_MOST: usize = 400;
/// Clip headers read at once, for all requests together: a few small reads each, from a share.
const DURATIONS_AT_ONCE: usize = 4;
/// The page waits 30 seconds for its answer: clips not reached before that are null, so it still
/// gets the lengths there are.
const DURATIONS_WAIT: Duration = Duration::from_secs(20);

static HEADER_READS: LazyLock<Arc<Limiter>> = LazyLock::new(|| Limiter::new(|| DURATIONS_AT_ONCE));

/// Requests for lengths answered at once, in all and for one caller: each holds server threads.
static DURATIONS_ASKED: LazyLock<Places> = LazyLock::new(|| Places::new(30, 15));

/// (units a second, length in those units) of an mvhd or mdhd box; None when it does not say.
fn box_time(p: &[u8]) -> Option<(f64, f64)> {
    let int = |at: usize, n: usize| p.get(at..at + n).map(|b| b.iter().fold(0u64, |v, x| v << 8 | *x as u64));
    let (scale, length, unknown) = match *p.first()? {
        0 => (int(12, 4)?, int(16, 4)?, u32::MAX as u64),
        1 => (int(20, 4)?, int(24, 8)?, u64::MAX),
        _ => return None,
    };
    (scale > 0 && length > 0 && length != unknown).then_some((scale as f64, length as f64))
}

/// A clip's length as every browser reports it (video.duration): the movie's own. Browsers differ
/// in whether they take the movie's, the longest track's or the edit list's, so it is only told
/// when those are the same but for the movie clock's rounding, and None otherwise: the page then
/// measures the clip itself.
fn movie_seconds(tree: &mp4::Tree) -> Option<f64> {
    let movie_box = match tree.root.find_all(b"mvhd").as_slice() {
        [one] => *one,
        _ => return None,
    };
    let (scale, length) = box_time(tree.payload(movie_box).ok()?)?;
    let movie = length / scale;
    let same = |seconds: f64| (seconds - movie).abs() <= 1.0 / scale + 1e-6;
    let mut longest = 0f64;
    for track in tree.root.find_all(b"mdhd") {
        let (units, length) = box_time(tree.payload(track).ok()?)?;
        longest = longest.max(length / units);
    }
    // (open_tree took only edit lists of one entry from the start, at normal speed)
    for list in tree.root.find_all(b"elst") {
        let p = tree.payload(list).ok()?;
        let width = if *p.first()? == 1 { 8 } else { 4 };
        let edit = p.get(8..8 + width)?.iter().fold(0u64, |v, x| v << 8 | *x as u64);
        if edit != 0 && !same(edit as f64 / scale) {
            return None;
        }
    }
    // (in microseconds, as Chromium counts)
    same(longest).then(|| (movie.max(longest) * 1e6).round() / 1e6)
}

/// The length of the clip at a path, from its header alone; None when the path is not allowed or
/// the length is not certain.
fn clip_seconds(reach: &Reach, p: &str) -> Option<f64> {
    let real = reach.find(p)?;
    // (O_NONBLOCK: something that is not a file never keeps the open waiting)
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(real).ok()?;
    if !f.metadata().ok()?.is_file() || !reach.guard.fd_inside(&f) {
        return None;
    }
    movie_seconds(&mp4::open_tree(&f).ok()?)
}

/// POST /api/studio/durations: { paths } to { durations }, seconds or null, one for each path in
/// the order asked.
pub fn durations_route(ctx: &dyn Ctx, body: &Value) -> Result<Value, (u16, String)> {
    let none = Vec::new();
    let paths = body.get("paths").and_then(Value::as_array).unwrap_or(&none);
    if paths.len() > DURATIONS_MOST {
        return Err((400, format!("Ask for at most {DURATIONS_MOST} clips at once.")));
    }
    // (too many at once: none known, and the page measures its clips itself)
    let Some(_place) = DURATIONS_ASKED.take(&ctx.who()) else { return Ok(json!({ "durations": vec![Value::Null; paths.len()] })) };
    let until = Instant::now() + DURATIONS_WAIT;
    // The caller's role is request-local. Only collect configured paths here: even resolving
    // a root can block on a dead share, so that belongs in the limited reader below.
    let all = readable(ctx);
    let own = ctx.watch_only().then(|| FootageOnly::own(ctx));
    let read = move |p: &str| {
        let abs = resolve_abs(p);
        let roots = all.roots.iter().filter(|r| inside(&abs, &resolve_abs(&r.to_string_lossy()))).cloned().collect();
        let guard = Guard { roots, deny: all.deny.clone() };
        let only = own.as_ref().map(|dirs| {
            let mut only = FootageOnly { own: Vec::new(), roots: Vec::new() };
            for r in &guard.roots {
                let Ok(real) = std::fs::canonicalize(r) else { continue };
                if dirs.contains(r) { only.own.push(real) } else { only.roots.push(real) }
            }
            only
        });
        clip_seconds(&Reach { guard, only }, p)
    };
    Ok(json!({ "durations": durations(&HEADER_READS, paths, until, read) }))
}

fn durations(limit: &'static Limiter, paths: &[Value], until: Instant, read: impl Fn(&str) -> Option<f64> + Sync + Send + 'static) -> Vec<Value> {
    let mut out = vec![Value::Null; paths.len()];
    let paths = Arc::new(paths.iter().map(|p| p.as_str().map(String::from)).collect::<Vec<_>>());
    let (next, read) = (Arc::new(AtomicUsize::new(0)), Arc::new(read));
    let (send, recv) = std::sync::mpsc::channel();
    for worker in 0..DURATIONS_AT_ONCE.min(paths.len()) {
        // Only wait for the first slot. Reserve it before spawning and hold it until the
        // thread exits, even if a stalled filesystem outlives the response.
        let wait = if worker == 0 { until } else { Instant::now() };
        let Some(slot) = limit.take_until(wait) else { break };
        if Instant::now() >= until {
            break;
        }
        let (paths, next, read, send) = (paths.clone(), next.clone(), read.clone(), send.clone());
        let _ = std::thread::Builder::new().name("clip-duration".into()).spawn(move || {
            let _slot = slot;
            while Instant::now() < until {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(p) = paths.get(i) else { break };
                if let Some(seconds) = p.as_deref().and_then(&*read) {
                    if Instant::now() >= until || send.send((i, seconds)).is_err() {
                        break;
                    }
                }
            }
        });
    }
    drop(send);
    while let Ok((i, seconds)) = recv.recv_timeout(until.saturating_duration_since(Instant::now())) {
        out[i] = json!(seconds);
    }
    out
}

pub fn browse(ctx: &dyn Ctx, body: &Value) -> Result<Value, (u16, String)> {
    let g = allowed(ctx);
    let has_path = match body.get("path") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        _ => true,
    };
    if !has_path {
        let converted = ctx.data_dir().join("converted");
        let vehicles = ctx.vehicles();
        let entries: Vec<Value> = g
            .roots
            .iter()
            .map(|p| {
                let name = vehicles.iter().find(|v| inside(&resolve_abs(&p.to_string_lossy()), &resolve_abs(&v.root.to_string_lossy()))).map(|v| v.name.clone()).unwrap_or_else(|| if *p == converted { "Converted copies".into() } else { p.to_string_lossy().into_owned() });
                json!({ "name": name, "path": p.to_string_lossy(), "isDirectory": true })
            })
            .collect();
        return Ok(json!({ "path": null, "parent": null, "entries": entries }));
    }
    let real = confined(&g, body)?;
    let entries: Vec<Value> = read_dir(&real).unwrap_or_default().into_iter().filter(|e| e["isDirectory"] == json!(true) && !e["name"].as_str().unwrap_or("").starts_with('.')).collect();
    let at_root = g.roots.iter().any(|p| resolve_abs(&p.to_string_lossy()) == real || std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()) == real);
    let parent = if at_root { Value::Null } else { json!(real.parent().unwrap_or(Path::new("/")).to_string_lossy()) };
    Ok(json!({ "path": real.to_string_lossy(), "parent": parent, "entries": entries }))
}

// ---- clip filmstrips: six small frames spread across a clip, in one JPEG

const STRIP_FRAMES: usize = 6;
const STRIP_WIDTH: u32 = 160;
const STRIPS_KEPT: usize = 20_000;
/// Strips waiting at most: each waiting request holds a server thread
const STRIPS_QUEUED: usize = 100;
/// How long a request waits for its strip; after that it has none this time (the strip is
/// still made, and found on the next ask)
const STRIP_WAIT: Duration = Duration::from_secs(30);
/// The newest request goes first (the clips in view), but one that has waited this long goes next.
const OLDEST_FIRST_AFTER: Duration = Duration::from_secs(10);

type Waiter = Arc<(Mutex<Option<Option<PathBuf>>>, Condvar)>;

#[derive(Default)]
struct StripQueue {
    /// (clip, strip, asked at), newest first
    jobs: VecDeque<(PathBuf, PathBuf, Instant)>,
    running: usize,
    in_flight: HashMap<PathBuf, Waiter>,
    prepared: bool,
}

pub struct ClipStrips {
    pub dir: PathBuf,
    ffmpeg: String,
    ffprobe: String,
    q: Mutex<StripQueue>,
    /// runs take their place here (shared with the recording thumbnails in the server)
    slots: Arc<crate::thumbnails::Slots>,
    oldest_first_after: Duration,
    strip_wait: Duration,
    written: std::sync::atomic::AtomicUsize,
}

fn run(cmd: &str, args: &[String], limit: Duration) -> (i32, String) {
    let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return (-1, String::new()) };
    let mut out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = out.read_to_end(&mut s);
        s.truncate(4096);
        String::from_utf8_lossy(&s).into_owned()
    });
    let started = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code().unwrap_or(-1),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break -1;
            }
        }
    };
    (code, reader.join().unwrap_or_default())
}

/// A strip's whole ffmpeg arguments: `args` (inputs, filters, the one frame) between the common
/// head and the JPEG to `to`.
fn strip_args(args: Vec<String>, to: &str) -> Vec<String> {
    // (one filter thread and one encoding thread for this one small picture, not one of each
    // per CPU with their own buffers: the same bytes, a few MB less a run on a machine with
    // many CPUs; the inputs keep their own -threads 1)
    let mut all: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-filter_threads", "1", "-filter_complex_threads", "1"].map(String::from).to_vec();
    all.extend(args);
    all.extend(["-threads", "1", "-q:v", "5", "-y", to].map(String::from));
    all
}

impl ClipStrips {
    pub fn new(dir: PathBuf, ffmpeg: String, ffprobe: String, slots: Arc<crate::thumbnails::Slots>) -> Arc<ClipStrips> {
        Arc::new(ClipStrips { dir, ffmpeg, ffprobe, q: Mutex::new(StripQueue::default()), slots, oldest_first_after: OLDEST_FIRST_AFTER, strip_wait: STRIP_WAIT, written: Default::default() })
    }

    fn prepare(&self) {
        let mut q = self.q.lock().unwrap();
        if q.prepared {
            return;
        }
        q.prepared = true;
        drop(q);
        let _ = std::fs::create_dir_all(&self.dir);
        crate::thumbnails::prune(&self.dir, STRIPS_KEPT);
    }

    pub fn cache_path_for(&self, video: &Path) -> Option<PathBuf> {
        let md = std::fs::metadata(video).ok()?;
        if !md.is_file() || md.size() == 0 {
            return None;
        }
        Some(self.cache_path_of(video, md.size(), crate::scanner::ms_of(md.mtime(), md.mtime_nsec())))
    }

    /// The strip of a clip of this size and time
    fn cache_path_of(&self, video: &Path, size: u64, mtime_ms: f64) -> PathBuf {
        let m = js::js_round(mtime_ms);
        self.dir.join(format!("{}.jpg", js::sha1_hex(format!("{}\0{size}\0{}", video.to_string_lossy(), js::num(m)).as_bytes())))
    }

    /// The clip was converted in place and shows the same pictures: the strip made from the
    /// original (of this size and time) becomes the converted clip's, unless it has one of its own.
    pub fn carry_over(&self, video: &Path, old_size: u64, old_mtime_ms: f64) {
        let Some(new) = self.cache_path_for(video) else { return };
        let old = self.cache_path_of(video, old_size, old_mtime_ms);
        let made = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.len() > 0);
        // (one that cannot be moved is made again when it is asked for)
        if old != new && made(&old) && !made(&new) {
            let _ = std::fs::rename(&old, &new);
        }
    }

    fn generate(&self, video: &Path, target: &Path) -> Option<PathBuf> {
        let v = video.to_string_lossy().into_owned();
        let (status, out) = run(&self.ffprobe, &["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", &v].map(String::from), Duration::from_secs(30));
        let duration = js::number_str(out.trim());
        if status != 0 || !duration.is_finite() || duration <= 0.0 {
            return None;
        }
        let mut rnd = [0u8; 4];
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let _ = f.read_exact(&mut rnd);
        }
        let tmp = PathBuf::from(format!("{}.{}.{}.tmp.jpg", target.display(), std::process::id(), rnd.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        let t = tmp.to_string_lossy().into_owned();
        // (each time: the folder may be deleted while the server runs)
        let _ = std::fs::create_dir_all(&self.dir);
        let made = |args: Vec<String>| -> bool {
            let all = strip_args(args, &t);
            run(&self.ffmpeg, &all, Duration::from_secs(30)).0 == 0 && std::fs::metadata(&tmp).is_ok_and(|m| m.len() > 0)
        };
        let mut seek = Vec::new();
        let mut filters = Vec::new();
        for i in 0..STRIP_FRAMES {
            seek.extend(["-threads".into(), "1".into(), "-ss".into(), format!("{:.3}", duration * i as f64 / STRIP_FRAMES as f64), "-noaccurate_seek".into(), "-protocol_whitelist".into(), "file".into(), "-i".into(), v.clone()]);
            filters.push(format!("[{i}:v:0]trim=end_frame=1,scale={STRIP_WIDTH}:-2,setsar=1[f{i}]"));
        }
        let stack = format!("{};{}hstack=inputs={STRIP_FRAMES}[strip]", filters.join(";"), (0..STRIP_FRAMES).map(|i| format!("[f{i}]")).collect::<String>());
        let mut args = seek;
        args.extend(["-filter_complex".into(), stack, "-map".into(), "[strip]".into(), "-frames:v".into(), "1".into()]);
        let mut ok = made(args);
        if !ok {
            let step = format!("{:.3}", (duration / STRIP_FRAMES as f64).max(0.05));
            ok = made(vec!["-skip_frame".into(), "nokey".into(), "-protocol_whitelist".into(), "file".into(), "-i".into(), v.clone(), "-an".into(), "-sn".into(), "-dn".into(), "-vf".into(),
                format!("select='gte(t\\,selected_n*{step})',scale={STRIP_WIDTH}:-2,tile={STRIP_FRAMES}x1"), "-fps_mode".into(), "passthrough".into(), "-frames:v".into(), "1".into()]);
        }
        let out = if ok && std::fs::rename(&tmp, target).is_ok() { Some(target.to_path_buf()) } else { None };
        let _ = std::fs::remove_file(&tmp);
        // (kept to STRIPS_KEPT while the server runs, not only at its start)
        if out.is_some() && self.written.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % crate::thumbnails::PRUNE_EVERY == crate::thumbnails::PRUNE_EVERY - 1 {
            crate::thumbnails::prune(&self.dir, STRIPS_KEPT);
        }
        out
    }

    fn pump(self: &Arc<Self>) {
        let most = self.slots.limit();
        let mut q = self.q.lock().unwrap();
        while q.running < most {
            let waited = q.jobs.back().is_some_and(|j| j.2.elapsed() >= self.oldest_first_after);
            let Some((video, target, _)) = (if waited { q.jobs.pop_back() } else { q.jobs.pop_front() }) else { break };
            q.running += 1;
            let me = self.clone();
            std::thread::spawn(move || {
                let out = {
                    let _place = me.slots.take();
                    me.generate(&video, &target)
                };
                let w = {
                    let mut q = me.q.lock().unwrap();
                    q.running -= 1;
                    q.in_flight.remove(&target)
                };
                if let Some(w) = w {
                    *w.0.lock().unwrap() = Some(out);
                    w.1.notify_all();
                }
                me.pump();
            });
        }
    }

    /// The strip of a clip, made first when needed (None when it cannot be made).
    pub fn get(self: &Arc<Self>, video: &Path) -> Option<PathBuf> {
        if !video.is_absolute() || !video.to_string_lossy().to_lowercase().ends_with(".mp4") {
            return None;
        }
        self.prepare();
        let target = self.cache_path_for(video)?;
        if std::fs::metadata(&target).is_ok_and(|m| m.len() > 0) {
            return Some(target);
        }
        let w = {
            let mut q = self.q.lock().unwrap();
            match q.in_flight.get(&target).cloned() {
                Some(w) => w,
                None => {
                    if q.jobs.len() >= STRIPS_QUEUED {
                        return None;
                    }
                    q.jobs.push_front((video.to_path_buf(), target.clone(), Instant::now()));
                    let w: Waiter = Arc::new((Mutex::new(None), Condvar::new()));
                    q.in_flight.insert(target.clone(), w.clone());
                    w
                }
            }
        };
        self.pump();
        let until = Instant::now() + self.strip_wait;
        let mut r = w.0.lock().unwrap();
        while r.is_none() {
            let now = Instant::now();
            if now >= until {
                return None;
            }
            r = w.1.wait_timeout(r, until - now).unwrap().0;
        }
        r.clone().unwrap()
    }
}

pub fn thumbnail_route(ctx: &dyn Ctx, strips: &Arc<ClipStrips>, body: &Value) -> Value {
    let Some(real) = reach(ctx).find(&path_of(body)) else { return Value::Null };
    let lower = real.to_string_lossy().to_lowercase();
    if !(lower.ends_with(".mp4") || lower.ends_with(".mov")) {
        return Value::Null;
    }
    strips.get(&real).map_or(Value::Null, |p| json!(p.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewer::testkit::Car;

    #[test]
    fn a_strip_scales_and_encodes_on_one_thread_with_its_inputs_and_frame_as_given() {
        let given = ["-threads", "1", "-i", "/c/a.mp4", "-filter_complex", "x", "-map", "[strip]", "-frames:v", "1"].map(String::from).to_vec();
        assert_eq!(
            strip_args(given, "/t/s.jpg").join(" "),
            "-nostdin -hide_banner -loglevel error -filter_threads 1 -filter_complex_threads 1 -threads 1 -i /c/a.mp4 -filter_complex x -map [strip] -frames:v 1 -threads 1 -q:v 5 -y /t/s.jpg"
        );
    }

    #[test]
    fn recording_thumbnails_and_strips_share_one_count() {
        use crate::thumbnails::{fake, Slots, Thumbnails};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = std::env::temp_dir().join(format!("lean-shared-slots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("runs.log");
        let ffmpeg = fake::ffmpeg(&dir, &log);
        let limit = Arc::new(AtomicUsize::new(1));
        let l = limit.clone();
        let slots = Slots::new(move || l.load(Ordering::SeqCst));
        let thumbs = Arc::new(Thumbnails::with_slots(dir.join("thumbs"), ffmpeg.clone(), slots.clone()));
        let strips = ClipStrips::new(dir.join("strips"), ffmpeg, fake::ffprobe(&dir), slots);
        let make = |names: &[&str]| {
            let runs: Vec<_> = names
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    let clip = dir.join(n);
                    std::fs::write(&clip, n.as_bytes()).unwrap();
                    let (t, s) = (thumbs.clone(), strips.clone());
                    std::thread::spawn(move || if i % 2 == 0 { t.for_clip(&clip).unwrap().is_some() } else { s.get(&clip).is_some() })
                })
                .collect();
            runs.into_iter().all(|r| r.join().unwrap())
        };
        assert!(make(&["a.mp4", "b.mp4", "c.mp4", "d.mp4"]));
        assert_eq!(fake::most_at_once(&log), 1, "one place for both");
        std::fs::remove_file(&log).unwrap();
        limit.store(4, Ordering::SeqCst);
        assert!(make(&["e.mp4", "f.mp4", "g.mp4", "h.mp4"]));
        assert!(fake::most_at_once(&log) >= 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_strip_that_takes_too_long_answers_none_and_is_there_the_next_time() {
        use crate::thumbnails::{fake, Slots};
        let dir = std::env::temp_dir().join(format!("lean-strips-wait-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut strips = ClipStrips::new(dir.join("strips"), fake::ffmpeg(&dir, &dir.join("runs.log")), fake::ffprobe(&dir), Slots::new(|| 1));
        Arc::get_mut(&mut strips).unwrap().strip_wait = Duration::from_millis(50);
        let clip = dir.join("a.mp4");
        std::fs::write(&clip, b"a").unwrap();
        let began = Instant::now();
        assert_eq!(strips.get(&clip), None);
        assert!(began.elapsed() < Duration::from_millis(250));
        std::thread::sleep(Duration::from_millis(800));
        assert!(strips.get(&clip).is_some(), "made meanwhile");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_strips_folder_deleted_while_the_server_runs_is_made_again() {
        use crate::thumbnails::{fake, Slots};
        let dir = std::env::temp_dir().join(format!("lean-strips-deleted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let strips = ClipStrips::new(dir.join("strips"), fake::ffmpeg(&dir, &dir.join("runs.log")), fake::ffprobe(&dir), Slots::new(|| 1));
        for name in ["a.mp4", "b.mp4"] {
            let clip = dir.join(name);
            std::fs::write(&clip, name).unwrap();
            assert!(strips.get(&clip).is_some(), "{name}");
            std::fs::remove_dir_all(dir.join("strips")).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_strip_asked_long_ago_goes_next_while_newer_ones_keep_coming() {
        use crate::thumbnails::{fake, Slots};
        let dir = std::env::temp_dir().join(format!("lean-strips-oldest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("runs.log");
        let mut strips = ClipStrips::new(dir.join("strips"), fake::ffmpeg(&dir, &log), fake::ffprobe(&dir), Slots::new(|| 1));
        Arc::get_mut(&mut strips).unwrap().oldest_first_after = Duration::from_millis(500);
        let began = Instant::now();
        let ask = |name: String| {
            let clip = dir.join(&name);
            std::fs::write(&clip, name.as_bytes()).unwrap();
            let s = strips.clone();
            std::thread::spawn(move || {
                assert!(s.get(&clip).is_some());
                began.elapsed()
            })
        };
        let first = ask("x.mp4".into());
        std::thread::sleep(Duration::from_millis(50));
        let old = ask("old.mp4".into());
        let mut newer = Vec::new();
        for i in 0..10 {
            std::thread::sleep(Duration::from_millis(150));
            newer.push(ask(format!("new{i}.mp4")));
        }
        let old_done = old.join().unwrap();
        first.join().unwrap();
        let last_new = newer.into_iter().map(|t| t.join().unwrap()).max().unwrap();
        assert!(old_done < Duration::from_millis(1600), "the oldest went next once it had waited: {old_done:?} (the newer ones until {last_new:?})");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_follow_the_limit_asked_each_time_one_would_start() {
        use crate::thumbnails::fake;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = std::env::temp_dir().join(format!("lean-strips-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("runs.log");
        let limit = Arc::new(AtomicUsize::new(1));
        let l = limit.clone();
        let strips = ClipStrips::new(dir.join("strips"), fake::ffmpeg(&dir, &log), fake::ffprobe(&dir), crate::thumbnails::Slots::new(move || l.load(Ordering::SeqCst)));
        let make = |names: &[&str]| {
            let runs: Vec<_> = names
                .iter()
                .map(|n| {
                    let clip = dir.join(n);
                    std::fs::write(&clip, n.as_bytes()).unwrap();
                    let s = strips.clone();
                    std::thread::spawn(move || s.get(&clip).is_some())
                })
                .collect();
            runs.into_iter().all(|r| r.join().unwrap())
        };
        assert!(make(&["a.mp4", "b.mp4", "c.mp4"]));
        assert_eq!(fake::most_at_once(&log), 1);
        std::fs::remove_file(&log).unwrap();
        limit.store(3, Ordering::SeqCst);
        assert!(make(&["d.mp4", "e.mp4", "f.mp4"]));
        assert!(fake::most_at_once(&log) >= 2, "a raised limit runs more at once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_guard_follows_links_and_keeps_to_the_roots() {
        let car = Car::new("guard");
        std::fs::create_dir_all(car.root.join("TeslaCam/RecentClips")).unwrap();
        std::fs::write(car.root.join("TeslaCam/RecentClips/a-front.mp4"), b"x").unwrap();
        std::os::unix::fs::symlink("/etc", car.root.join("etc-link")).unwrap();
        std::fs::create_dir_all(car.root.join(".sentry-recycle-bin")).unwrap();
        std::fs::write(car.root.join(".sentry-recycle-bin/b.mp4"), b"x").unwrap();
        let g = readable(&*car.ctx);
        let a = format!("{}/TeslaCam/RecentClips/a-front.mp4", car.root.display());
        assert!(g.resolve(&a).is_some());
        assert!(g.resolve(&format!("{}/TeslaCam/../TeslaCam/RecentClips/a-front.mp4", car.root.display())).is_some());
        assert!(g.resolve(&format!("{}/etc-link/passwd", car.root.display())).is_none(), "a link out of the share");
        assert!(g.resolve("/etc/passwd").is_none());
        assert!(g.resolve("relative").is_none());
        assert!(g.resolve(&format!("{}/missing.mp4", car.root.display())).is_none());
        assert!(g.resolve(&format!("{}/x", car.data.display())).is_none(), "the data folder only through its own roots");
        assert_eq!(exists_route(&*car.ctx, &json!({ "path": a })), json!(true));
        assert_eq!(exists_route(&*car.ctx, &json!({ "path": format!("{}/.sentry-recycle-bin/b.mp4", car.root.display()) })), json!(false));
        let list = read_dir_route(&*car.ctx, &json!({ "path": car.root.to_string_lossy() })).unwrap();
        let names: Vec<&str> = list.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"TeslaCam") && !names.contains(&"etc-link") && !names.contains(&".sentry-recycle-bin"));
        assert_eq!(read_dir_route(&*car.ctx, &json!({ "path": "/etc" })).unwrap_err().0, 403);
        assert_eq!(read_file_route(&*car.ctx, &json!({ "path": a })).unwrap(), json!({ "text": "x" }));
        assert_eq!(stat_route(&*car.ctx, &json!({ "path": a }))["size"], json!(1));
        assert_eq!(stat_route(&*car.ctx, &json!({ "path": "/etc/passwd" })), Value::Null);
    }

    #[test]
    fn the_bin_is_hidden_in_any_letter_case() {
        for p in ["/c/.sentry-recycle-bin", "/c/.Sentry-Recycle-BIN/a.mp4", "/c/.SENTRY-RECYCLE-BIN/x/a.mp4", "/c/a.mp4.binned", "/c/a.mp4.BINNED", "/c/a.mp4.Binned"] {
            assert!(hidden_path(Path::new(p)) && crate::media::hidden_path(p), "{p}");
        }
        for p in ["/c/my.sentry-recycle-bin-notes", "/c/x.sentry-recycle-bin/a.mp4", "/c/binned.mp4", "/c/a.binned/b.mp4", "/c/TeslaCam/a.mp4"] {
            assert!(!hidden_path(Path::new(p)) && !crate::media::hidden_path(p), "{p}");
        }
        // a share that ignores letter case opens the bin under any spelling
        let car = Car::new("bin-case");
        std::fs::create_dir_all(car.root.join(".SENTRY-RECYCLE-BIN")).unwrap();
        let clip = car.root.join(".SENTRY-RECYCLE-BIN/a.mp4");
        std::fs::write(&clip, b"x").unwrap();
        assert_eq!(exists_route(&*car.ctx, &json!({ "path": clip.to_string_lossy() })), json!(false));
    }

    #[test]
    fn a_watch_only_caller_reads_the_footage_and_nothing_else_of_a_vehicles_folder() {
        let car = Car::new("watch-only");
        let event = "TeslaCam/SentryClips/2026-12-12_10-00-00";
        let footage = [format!("{event}/2026-12-12_09-59-00-front.mp4"), format!("{event}/event.json"), format!("{event}/thumb.png"), format!("{event}/event.mp4"), "TeslaCam/RecentClips/other.MP4".into(), "trip.mov".into()];
        let others = ["notes.txt", "config.json", ".sentryusb/device-status.json", ".private/a.mp4", "Documents/a.pdf", "TeslaCam/RecentClips/notes.txt"];
        for rel in footage.iter().map(String::as_str).chain(others) {
            let p = car.root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"{}").unwrap();
        }
        for d in ["clip-thumbnails", "converted"] {
            std::fs::create_dir_all(car.data.join(d)).unwrap();
        }
        let strip = car.data.join("clip-thumbnails/s.jpg");
        std::fs::write(&strip, b"x").unwrap();
        let ctx = &*car.ctx;
        let body = |p: &Path| json!({ "path": p.to_string_lossy() });
        // (whether each of the four routes gives the file)
        let gives = |p: &Path| {
            let b = body(p);
            let all = [read_file_route(ctx, &b).is_ok(), exists_route(ctx, &b) == json!(true), !stat_route(ctx, &b).is_null(), reach(ctx).find(&p.to_string_lossy()).is_some()];
            assert!(all.iter().all(|x| *x == all[0]), "{p:?}: {all:?}");
            all[0]
        };
        let names = |rel: &str| read_dir_route(ctx, &body(&car.root.join(rel))).map(|l| l.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()).map_err(|e| e.0);
        for rel in footage.iter().map(String::as_str).chain(others) {
            assert!(gives(&car.root.join(rel)), "an admin: {rel}");
        }
        assert_eq!(names("").unwrap(), [".private", ".sentryusb", "Documents", "TeslaCam", "config.json", "notes.txt", "trip.mov"]);
        car.ctx.watch_only.store(true, std::sync::atomic::Ordering::SeqCst);
        for rel in &footage {
            assert!(gives(&car.root.join(rel)), "{rel}");
        }
        for rel in others {
            assert!(!gives(&car.root.join(rel)), "{rel}");
        }
        assert!(gives(&strip), "the app's own pictures");
        assert_eq!(names("").unwrap(), ["Documents", "TeslaCam", "trip.mov"]);
        assert_eq!(names("Documents").unwrap(), Vec::<String>::new());
        assert_eq!(names(".sentryusb"), Err(403));
        assert_eq!(names(&event).unwrap(), ["2026-12-12_09-59-00-front.mp4", "event.json", "event.mp4", "thumb.png"]);
        assert_eq!(names("TeslaCam/RecentClips").unwrap(), ["other.MP4"]);
    }

    #[test]
    fn a_folder_can_be_listed_by_its_days_or_for_one_day() {
        let car = Car::new("readdir-day");
        let dir = car.root.join("TeslaCam/RecentClips");
        std::fs::create_dir_all(dir.join("2026-12-10")).unwrap();
        std::fs::create_dir_all(dir.join("2026-12-12_folder")).unwrap();
        for name in ["2026-12-12_10-01-00-front.mp4", "2026-12-12_10-00-00-front.mp4", "2026-12-12_10-00-00-back.mp4", "2026-12-12_10-00-00.txt", "2026-12-13_00-00-00-front.mp4", "2026-12-14_00-00-00.txt", "2026-12-15-front.mp4", "other.mp4", "TEMP-H265-2026-12-16_00-00-00-front.mp4"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::os::unix::fs::symlink("/etc/hostname", dir.join("2026-12-11_10-00-00-front.mp4")).unwrap();
        let read = |more: Value| {
            let mut body = json!({ "path": dir.to_string_lossy() });
            body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            read_dir_route(&*car.ctx, &body)
        };
        let names = |more: Value| read(more).unwrap().as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(json!({ "daysOnly": true })), ["2026-12-10", "2026-12-12_10-00-00-back.mp4", "2026-12-12_folder", "2026-12-13_00-00-00-front.mp4"]);
        assert_eq!(names(json!({ "day": "2026-12-12" })), ["2026-12-12_10-00-00-back.mp4", "2026-12-12_10-00-00-front.mp4", "2026-12-12_10-00-00.txt", "2026-12-12_10-01-00-front.mp4"]);
        assert_eq!(names(json!({ "day": null, "daysOnly": false })), names(json!({})));
        assert_eq!(names(json!({})).len(), 10);
        // the entries themselves are those of the whole list
        let whole = read(json!({})).unwrap();
        for e in read(json!({ "day": "2026-12-12" })).unwrap().as_array().unwrap() {
            assert!(whole.as_array().unwrap().contains(e), "{e}");
        }
        for day in [json!("2026-12"), json!("2026-12-1x"), json!("2026-12-12_10"), json!(""), json!(5)] {
            assert_eq!(read(json!({ "day": day })).unwrap_err().0, 400, "{day}");
        }
        assert_eq!(read_dir_route(&*car.ctx, &json!({ "path": "/etc", "day": "x" })).unwrap_err().0, 403);
        // a day without clips is none, also while the share is said to be down: the folder was read
        car.ctx.share_down.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(read(json!({ "day": "2020-01-01" })), Ok(json!([])));
    }

    /// A file's bytes with `put` written `at` bytes into the payload of its first box of a type.
    fn patched(from: &Path, to: &Path, typ: &[u8; 4], at: usize, put: &[u8]) {
        let mut b = std::fs::read(from).unwrap();
        let i = b.windows(4).position(|w| w == typ).unwrap() + 4 + at;
        b[i..i + put.len()].copy_from_slice(put);
        std::fs::write(to, b).unwrap();
    }

    #[test]
    fn clip_lengths_come_from_the_headers_or_are_null() {
        let car = Car::new("durations");
        let at = |name: &str| car.root.join("TeslaCam/RecentClips").join(name);
        let good = at("a-front.mp4");
        crate::viewer::testkit::drive(&good, &[10.0, 20.0], 37.0, -122.0);
        let seven = at("b-front.mp4");
        crate::viewer::testkit::clip(&seven, 4, &[None; 7], 4);
        // the movie says another length than its track, none at all, or is cut off
        patched(&good, &at("other.mp4"), b"mvhd", 16, &4000u32.to_be_bytes());
        patched(&good, &at("rounded.mp4"), b"mvhd", 16, &8001u32.to_be_bytes());
        patched(&good, &at("none.mp4"), b"mdhd", 16, &0u32.to_be_bytes());
        patched(&good, &at("unknown.mp4"), b"mvhd", 16, &u32::MAX.to_be_bytes());
        std::fs::write(at("cut.mp4"), &std::fs::read(&good).unwrap()[..60]).unwrap();
        std::fs::write(at("c.mp4.binned"), std::fs::read(&good).unwrap()).unwrap();
        std::os::unix::fs::symlink("/etc", car.root.join("out")).unwrap();
        let p = |f: PathBuf| json!(f.to_string_lossy());
        let ask = |paths: Vec<Value>| durations_route(&*car.ctx, &json!({ "paths": paths })).map(|v| v["durations"].clone());
        let asked = vec![p(good.clone()), p(at("gone.mp4")), p(seven), p(at("other.mp4")), p(at("rounded.mp4")), p(at("none.mp4")), p(at("unknown.mp4")), p(at("cut.mp4")), p(at("c.mp4.binned")), p(car.root.join("out/hostname")), json!("/etc/hostname"), p(car.root.join("TeslaCam")), json!(5), p(good.clone())];
        // (8 frames of 4 a second, and 7; the last movie is one tick of its clock longer)
        let want = json!([2.0, null, 1.75, null, 2.00025, null, null, null, null, null, null, null, null, 2.0]);
        assert_eq!(ask(asked).unwrap(), want);
        assert_eq!(ask(vec![p(good.clone()); DURATIONS_MOST]).unwrap(), json!(vec![2.0; DURATIONS_MOST]));
        assert_eq!(ask(vec![p(good.clone()); DURATIONS_MOST + 1]).unwrap_err().0, 400);
        assert_eq!(durations_route(&*car.ctx, &Value::Null).unwrap(), json!({ "durations": [] }));
        // no time left: as many answers, none known
        let reach = reach(&*car.ctx);
        assert_eq!(durations(&HEADER_READS, &[p(good.clone()), p(good)], Instant::now(), move |p| clip_seconds(&reach, p)), [Value::Null, Value::Null]);
    }

    #[test]
    fn durations_use_only_the_requested_root_for_watch_only_access() {
        let mut car = Car::new("duration-roots");
        let hidden = car.root.join(".private");
        let alias = car.root.with_file_name("other-car");
        let clip = hidden.join("clip.mp4");
        crate::viewer::testkit::drive(&clip, &[10.0, 20.0], 37.0, -122.0);
        std::os::unix::fs::symlink(&hidden, &alias).unwrap();
        let ctx = Arc::get_mut(&mut car.ctx).unwrap();
        let mut other = ctx.vehicles[0].clone();
        other.id = "other".into();
        other.root = alias.clone();
        ctx.vehicles.push(other);
        ctx.watch_only.store(true, Ordering::SeqCst);
        // An unrelated root must not be resolved and used to allow a hidden path of this car.
        let paths = json!({ "paths": [clip, alias.join("clip.mp4"), alias.join("../footage/.private/clip.mp4")] });
        assert_eq!(durations_route(ctx, &paths).unwrap()["durations"], json!([null, 2.0, null]));
    }

    #[test]
    fn durations_return_in_order_before_a_stuck_read_finishes() {
        static LIMIT: LazyLock<Arc<Limiter>> = LazyLock::new(|| Limiter::new(|| 2));
        let (send, recv) = std::sync::mpsc::channel();
        let gate = Mutex::new(recv);
        let began = Instant::now();
        let out = durations(&LIMIT, &[json!("2"), json!("slow"), json!("4"), Value::Null], began + Duration::from_millis(250), move |p| {
            if p == "slow" {
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(3));
                Some(3.0)
            } else {
                p.parse().ok()
            }
        });
        let _ = send.send(());
        assert_eq!(out, [json!(2.0), Value::Null, json!(4.0), Value::Null]);
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn timed_out_duration_reads_still_occupy_their_slots() {
        static LIMIT: LazyLock<Arc<Limiter>> = LazyLock::new(|| Limiter::new(|| 1));
        let (release, wait) = std::sync::mpsc::channel();
        let gate = Mutex::new(wait);
        let slow = durations(&LIMIT, &[json!("slow")], Instant::now() + Duration::from_millis(250), move |_| {
            let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(3));
            None
        });
        assert_eq!(slow, [Value::Null]);
        let again = || durations(&LIMIT, &[json!("fast")], Instant::now() + Duration::from_millis(50), |_| Some(1.0));
        for _ in 0..3 {
            assert_eq!(again(), [Value::Null], "a stuck reader still holds the one slot");
        }
        release.send(()).unwrap();
        assert_eq!(again(), [json!(1.0)]);
    }

    #[test]
    fn the_times_of_both_box_versions_are_read() {
        let mut v0 = vec![0u8; 24];
        v0[12..20].copy_from_slice(&[0, 0, 0x27, 0x10, 0, 0, 0x4e, 0x20]);
        assert_eq!(box_time(&v0), Some((10000.0, 20000.0)));
        let mut v1 = vec![0u8; 36];
        v1[0] = 1;
        v1[20..24].copy_from_slice(&1000u32.to_be_bytes());
        v1[24..32].copy_from_slice(&60_000u64.to_be_bytes());
        assert_eq!(box_time(&v1), Some((1000.0, 60000.0)));
        assert_eq!(box_time(&v1[..30]), None, "cut short");
        v1[24..32].copy_from_slice(&u64::MAX.to_be_bytes());
        assert_eq!(box_time(&v1), None, "not known");
        assert_eq!(box_time(&[]), None);
    }

    #[test]
    fn a_folder_of_a_share_that_is_down_is_not_told_as_empty() {
        let car = Car::new("readdir-down");
        std::fs::create_dir_all(car.root.join("empty")).unwrap();
        let read = |p: &str| read_dir_route(&*car.ctx, &json!({ "path": p })).map_err(|e| e.0);
        let at = |rel: &str| car.root.join(rel).to_string_lossy().into_owned();
        assert_eq!((read(&at("empty")), read(&at("gone")), read("/etc")), (Ok(json!([])), Err(403), Err(403)));
        car.ctx.share_down.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!((read(&at("empty")), read(&at("gone")), read("/etc")), (Err(503), Err(503), Err(403)));
    }

    #[test]
    fn the_clips_after_the_clocks_went_back_say_so_in_their_folder() {
        use crate::viewer::clock_back::{tests::{SUMMER, WINTER}, HOUR};
        let mut car = Car::new("readdir-clock-back");
        Arc::get_mut(&mut car.ctx).unwrap().vehicles[0].timezone = "America/New_York".into();
        let dir = car.root.join("TeslaCam/RecentClips");
        std::fs::create_dir_all(&dir).unwrap();
        let put = |stamp: &str, lag: f64| {
            let f = std::fs::File::create(dir.join(format!("{stamp}-front.mp4"))).unwrap();
            std::io::Write::write_all(&mut &f, b"x").unwrap();
            f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs_f64(js::stamp_seconds(stamp) + lag)).unwrap();
        };
        put("2026-11-01_01-10-00", SUMMER);
        put("2026-11-01_01-10-30", WINTER);
        put("2026-11-01_01-11-00", SUMMER);
        let marks = || -> Vec<bool> {
            let list = read_dir_route(&*car.ctx, &json!({ "path": dir.to_string_lossy() })).unwrap();
            list.as_array().unwrap().iter().map(|e| e.get("clockBack") == Some(&json!(true))).collect()
        };
        assert_eq!(marks(), [false, false, false], "not scanned yet");
        car.scan();
        assert_eq!(marks(), [false, true, false]);
        // its time is not that of the pass it would be in: all stay as their names say
        put("2026-11-01_01-10-30", WINTER + HOUR);
        car.scan();
        assert_eq!(marks(), [false, false, false]);
    }

    #[test]
    fn the_clips_named_late_say_so_in_their_folder() {
        let car = Car::new("readdir-late");
        let dir = car.root.join("RecentClips");
        std::fs::create_dir_all(&dir).unwrap();
        let names = ["12-59-21-front", "13-00-51-back", "13-00-51-front", "13-01-26-front"].map(|t| format!("2026-11-10_{t}.mp4"));
        for name in &names {
            let f = std::fs::File::create(dir.join(name)).unwrap();
            std::io::Write::write_all(&mut &f, b"x").unwrap();
            f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000)).unwrap();
        }
        car.scan();
        let files = car.ctx.files.lock().unwrap()["v1"].clone();
        let entries: serde_json::Map<String, Value> = [(0, 59), (2, 60), (3, 60)]
            .into_iter()
            .map(|(i, len)| {
                let rel = format!("RecentClips/{}", names[i]);
                let f = files.get(rel.as_str()).unwrap();
                let entry = json!([f.size, f.mtime_ms, vec![1; len], null]);
                (rel, entry)
            })
            .collect();
        std::fs::create_dir_all(car.data.join("speeds/v1")).unwrap();
        std::fs::write(car.data.join("speeds/v1/2026-11-10.json"), Value::Object(entries).to_string()).unwrap();
        let pace = Arc::new(crate::viewer::pace::Pace::fixed(|| false));
        let index = crate::viewer::speed_index::SpeedIndex::new(car.data.join("speeds"), car.ctx.clone(), pace, 0, Limiter::new(|| 1));
        let starts = clip_starts::ClipStarts::new(car.ctx.clone(), index);
        let real = std::fs::canonicalize(&dir).unwrap();
        let mut list = read_dir(&real).unwrap();
        mark_late(&*car.ctx, &real, &mut list, &|vid| starts.lates(vid));
        let told: Vec<Option<&Value>> = list.iter().map(|e| e.get("lateS")).collect();
        assert_eq!(told, [None, Some(&json!(25)), Some(&json!(25)), None]);
        // (a folder of no vehicle)
        let mut other = read_dir(&car.data).unwrap();
        mark_late(&*car.ctx, &car.data, &mut other, &|vid| starts.lates(vid));
        assert!(other.iter().all(|e| e.get("lateS").is_none()));
    }

    #[test]
    fn studio_settings_and_the_clock() {
        let car = Car::new("studio-settings");
        let ctx = &*car.ctx;
        assert_eq!(settings(ctx).unwrap(), json!({ "timeFormat": "12h" }));
        assert_eq!(set_setting(ctx, &json!({ "key": "timeFormat", "value": "24h" })).unwrap(), json!({ "ok": true }));
        assert_eq!(ctx.setting("appearance").unwrap(), Some(json!({ "reduceEffects": false, "clock24": true })));
        set_setting(ctx, &json!({ "key": "speedUnit", "value": "kmh" })).unwrap();
        assert_eq!(settings(ctx).unwrap(), json!({ "speedUnit": "kmh", "timeFormat": "24h" }));
        assert_eq!(set_setting(ctx, &json!({ "key": 3 })).unwrap_err(), (400, "Invalid setting".to_string()));
        assert_eq!(set_setting(ctx, &json!({ "key": "x".repeat(101) })).unwrap_err().0, 400);
    }

    #[test]
    fn studio_settings_that_cannot_be_read_or_kept_answer_500_and_change_nothing() {
        let car = Car::new("studio-settings-fail");
        let ctx = &*car.ctx;
        set_setting(ctx, &json!({ "key": "speedUnit", "value": "kmh" })).unwrap();
        // (they cannot be read, while a write would still be kept)
        car.ctx.reads_fail.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(settings(ctx).unwrap_err().0, 500, "not the defaults");
        assert_eq!(set_setting(ctx, &json!({ "key": "timeFormat", "value": "24h" })).unwrap_err().0, 500);
        assert_eq!(set_setting(ctx, &json!({ "key": "speedUnit", "value": "mph" })).unwrap_err().0, 500);
        car.ctx.reads_fail.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(settings(ctx).unwrap(), json!({ "speedUnit": "kmh", "timeFormat": "12h" }), "not written over");
        // (they read, but no change can be kept)
        car.ctx.writes_fail.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(set_setting(ctx, &json!({ "key": "timeFormat", "value": "24h" })).unwrap_err().0, 500);
        assert_eq!(settings(ctx).unwrap(), json!({ "speedUnit": "kmh", "timeFormat": "12h" }));
        car.ctx.writes_fail.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(settings(ctx).unwrap(), json!({ "speedUnit": "kmh", "timeFormat": "12h" }));
    }

    #[test]
    fn browse_the_roots() {
        let car = Car::new("browse");
        std::fs::create_dir_all(car.root.join("TeslaCam/.hidden")).unwrap();
        std::fs::create_dir_all(car.data.join("converted")).unwrap();
        let top = browse(&*car.ctx, &json!({})).unwrap();
        assert_eq!(top["entries"][0]["name"], json!("Car"));
        assert_eq!(top["entries"][1]["name"], json!("Converted copies"));
        let at = browse(&*car.ctx, &json!({ "path": car.root.to_string_lossy() })).unwrap();
        assert_eq!(at["parent"], Value::Null);
        assert_eq!(at["entries"].as_array().unwrap().len(), 1);
        let down = browse(&*car.ctx, &json!({ "path": car.root.join("TeslaCam").to_string_lossy() })).unwrap();
        assert_eq!(down["parent"], json!(std::fs::canonicalize(&car.root).unwrap().to_string_lossy()));
        assert!(down["entries"].as_array().unwrap().is_empty(), "dot folders left out");
    }
}
