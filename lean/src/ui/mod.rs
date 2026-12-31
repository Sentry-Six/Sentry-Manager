//! The ui area: everything that makes the browser pages work unchanged.
//! The pages stay as they are (`web/`, the Studio pages in `src/renderer`,
//! the interface packs); this serves them exactly as server/index.js does:
//! static files (ETag, 304, compression, the security headers and CSP),
//! versioned links (/v/<version>/…), the critical-update bar, the early-data
//! hint, the Studio translations, the /original switch, interface packs
//! (Settings → Interface), exports (server/exporter.js) and the settings
//! routes of the "Other" group (general settings, look, dashboards; the work
//! limits are the viewer area's, which applies them).
//!
//! What it needs from core is the small trait in `ctx.rs`, implemented on
//! core's state in `src/wire/ui.rs`.

pub mod ctx;
pub mod exporter;
pub mod html;
pub mod http;
pub mod js;
pub mod packs;
pub mod settings;
pub mod translations;
pub mod zip;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use ctx::{Level, UiCtx};
use html::LONG_CACHE;
use http::{error, error_code, not_found, redirect, send_json, FileCache, Req, Res, ServeOpts};
use serde_json::{json, Map, Value};
use sha2::Digest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const UI_COOKIE: &str = "sm_ui_original";
const ENCODER_PAGE: &str = "/studio/encoder.html";
const PREFETCH_WINDOW_MS: u64 = 2000;
const LOGIN_PAGES: [&str; 3] = ["login.html", "login-code.html", "login-two-factor.html"];
const PUBLIC_STATIC: [&str; 9] = ["/web/s6/login.css", "/login", "/web/login.js", "/web/shell.css", "/web/icon.png", "/login/code", "/web/login-code.js", "/web/login-two-factor.js", "/web/qr.js"];

// (the security headers, CSP and /healthz are core's: core/http.rs security_headers, core/server.rs)

/// parseCookies (server/auth.js): the first of a repeated name wins.
pub fn parse_cookies(header: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for part in header.split(';') {
        let Some(i) = part.find('=') else { continue };
        if i == 0 {
            continue;
        }
        let name = part[..i].trim().to_string();
        let raw = part[i + 1..].trim();
        let value = crate::api::decode(raw, false).unwrap_or_else(|| raw.to_string());
        out.entry(name).or_insert(value);
    }
    out
}

// ---- configuration

pub struct UiConfig {
    pub app_root: PathBuf,
    pub data: PathBuf,
    /// DEFAULT_UI (sentry): the interface everyone gets until an admin chooses one; None for Original
    pub default_ui: Option<String>,
    /// APP_VERSION (named in the original interface's ui.json)
    pub app_version: String,
    pub ffmpeg: String,
    pub ffprobe: Option<String>,
    /// EXPORT_ENCODER != cpu
    pub export_gpu: bool,
    /// BUILD_INFO.json's sha: the version of /v/<version>/ links (else this start)
    pub build_sha: Option<String>,
}

impl UiConfig {
    /// From the Node server's environment names.
    pub fn from_env(app_root: PathBuf, data: PathBuf) -> UiConfig {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let ui = env("DEFAULT_UI").unwrap_or_else(|| "sentry".into()).trim().to_lowercase();
        let build = std::fs::read_to_string(app_root.join("BUILD_INFO.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let sha = build.as_ref().and_then(|b| b.get("sha")).filter(|s| js::truthy(s)).map(js::string);
        UiConfig {
            default_ui: if ui == "original" { None } else { Some(ui) },
            app_version: env("APP_VERSION").unwrap_or_default(),
            ffmpeg: env("FFMPEG_PATH").unwrap_or_else(|| "ffmpeg".into()),
            ffprobe: env("FFPROBE_PATH"),
            export_gpu: std::env::var("EXPORT_ENCODER").ok().as_deref() != Some("cpu"),
            build_sha: sha,
            app_root,
            data,
        }
    }
}

// ---- the early data of the main page (web/prefetch.js)

struct Learning {
    key: String,
    until: std::time::Instant,
    urls: Vec<String>,
    serial: u64,
}

#[derive(Default)]
struct Prefetch {
    learning: HashMap<String, Learning>,
    /// `${user}|${version}` -> (last, hints), oldest first
    learnt: Vec<(String, Vec<String>, Vec<String>)>,
    /// openings a newer one replaced before their window ended (their timers still save them)
    retired: HashMap<u64, Learning>,
    serial: u64,
    /// counts the snapshots of `learnt` made for saving, so an older one is never saved over a newer
    snapshots: u64,
}

/// The end of an opening's learning window: what it asked for becomes the page's hints. The
/// settings write happens after the lock is let go: every signed-in API GET takes that lock on
/// an async worker, and a write can wait seconds for a busy manager.db. `saved` (taken only
/// here) is the newest snapshot kept.
fn finish_learning(state: &Mutex<Prefetch>, saved: &Mutex<u64>, ctx: &dyn UiCtx, h: &str, serial: u64) {
    let (snapshot, m) = {
        let mut g = state.lock().unwrap();
        let l = if g.learning.get(h).is_some_and(|l| l.serial == serial) { g.learning.remove(h) } else { g.retired.remove(&serial) };
        let Some(l) = l else { return };
        let (key, urls) = (l.key, l.urls);
        let had = g.learnt.iter().position(|e| e.0 == key);
        // only what the last two openings both asked for
        let hints: Vec<String> = match had {
            Some(i) => urls.iter().filter(|u| g.learnt[i].1.contains(u)).cloned().collect(),
            None => Vec::new(),
        };
        let same_set = |a: &Vec<String>, b: &Vec<String>| a.len() == b.len() && a.iter().all(|u| b.contains(u));
        let same = had.is_some_and(|i| same_set(&g.learnt[i].2, &hints) && same_set(&g.learnt[i].1, &urls));
        if let Some(i) = had {
            g.learnt.remove(i);
        }
        g.learnt.push((key, urls, hints));
        if g.learnt.len() > 200 {
            g.learnt.remove(0);
        }
        if same {
            return;
        }
        let mut m = Map::new();
        for (k, last, hints) in &g.learnt {
            m.insert(k.clone(), json!({ "last": last, "hints": hints }));
        }
        g.snapshots += 1;
        (g.snapshots, m)
    };
    let mut kept = saved.lock().unwrap();
    if *kept > snapshot {
        return;
    }
    match ctx.set_setting("prefetch", &Value::Object(m)) {
        Ok(()) => *kept = snapshot,
        Err(e) => ctx.log(Level::Warn, "ui", &format!("Page start hints were not kept: {e}")),
    }
}

/// A path without its /v/<version>/ prefix, and whether it may be kept a year.
pub struct Unversioned {
    pub path: String,
    pub version: Option<String>,
    pub long_cache: bool,
}

pub struct Ui {
    pub cfg: UiConfig,
    ctx: Arc<dyn UiCtx>,
    pub packs: packs::Packs,
    files: FileCache,
    translations: translations::Translations,
    pub exporter: Arc<exporter::Exporter>,
    boot_id: String,
    prefetch: Arc<Mutex<Prefetch>>,
    prefetch_saved: Arc<Mutex<u64>>,
    original_zip: Mutex<Option<Arc<Vec<u8>>>>,
}

/// The bytes a Range header asks for of a file this long, first and last: None when the whole
/// file is the answer (no range, several, or one that is not understood), Err when there is
/// nothing at that place.
fn range_of(range: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((a, z)) = range.and_then(|r| r.strip_prefix("bytes=")).and_then(|r| r.split_once('-')) else { return Ok(None) };
    let num = |s: &str| if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) { s.parse::<u64>().ok() } else { None };
    let (first, last) = match (num(a), num(z)) {
        (Some(a), Some(z)) if a <= z => (a, z),
        (Some(a), None) if z.is_empty() => (a, u64::MAX),
        (None, Some(n)) if a.is_empty() => {
            if n == 0 {
                return Err(());
            }
            (size.saturating_sub(n), u64::MAX)
        }
        _ => return Ok(None),
    };
    if first >= size {
        return Err(());
    }
    Ok(Some((first, last.min(size - 1))))
}

/// A finished export as a download. One that was cut off goes on where it stopped: the rest is
/// sent in one answer (footage's own ranges are answered a chunk at a time). None: not readable.
fn send_export(req: &Req, mut f: std::fs::File, file: &Path, name: &str) -> Option<Res> {
    use std::io::Seek;
    let md = f.metadata().ok()?;
    let size = md.len();
    // (an export's file is never written again: its name and size tell it apart)
    let etag = format!("\"{}-{size}\"", file.file_stem()?.to_string_lossy());
    let modified = chrono::DateTime::<chrono::Utc>::from(md.modified().ok()?).format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    let same = req.header("if-range").is_none_or(|v| v == etag || v == modified);
    let range = if req.head() || !same { Ok(None) } else { range_of(req.header("range"), size) };
    let b = Response::builder()
        .header(header::CONTENT_TYPE, "video/mp4")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        .header(header::LAST_MODIFIED, modified)
        .header(header::CACHE_CONTROL, "private, no-cache")
        .header("X-Content-Type-Options", "nosniff");
    let (b, from, len) = match range {
        Err(()) => return b.status(StatusCode::RANGE_NOT_SATISFIABLE).header(header::CONTENT_RANGE, format!("bytes */{size}")).body(Body::empty()).ok(),
        Ok(Some((a, z))) => (b.status(StatusCode::PARTIAL_CONTENT).header(header::CONTENT_RANGE, format!("bytes {a}-{z}/{size}")), a, z - a + 1),
        Ok(None) => (b, 0, size),
    };
    let b = b.header(header::CONTENT_LENGTH, len).header(header::CONTENT_DISPOSITION, exporter::disposition(name));
    if req.head() {
        return b.body(Body::empty()).ok();
    }
    f.seek(std::io::SeekFrom::Start(from)).ok()?;
    let rest = tokio::io::AsyncReadExt::take(tokio::fs::File::from_std(f), len);
    b.body(Body::from_stream(crate::media::file_stream(rest))).ok()
}

fn list_of(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

impl Ui {
    pub fn new(cfg: UiConfig, ctx: Arc<dyn UiCtx>) -> Arc<Ui> {
        let builtin = [cfg.app_root.join("ui-packs"), cfg.app_root.join("examples").join("ui-packs")].into_iter().find(|d| d.exists());
        let packs = packs::Packs::new(cfg.data.join("ui-packs"), ctx.clone(), builtin.as_deref(), cfg.default_ui.clone());
        if let Err(e) = packs.tidy() {
            ctx.log(Level::Warn, "ui", &format!("UI packs folder: {e}"));
        }
        let exporter = exporter::Exporter::new(
            exporter::ExporterCfg {
                dir: cfg.data.join("exports"),
                ffmpeg: cfg.ffmpeg.clone(),
                ffprobe: cfg.ffprobe.clone(),
                gpu: cfg.export_gpu,
                gpu_encoders: exporter::GPU_ENCODERS.iter().map(|s| s.to_string()).collect(),
            },
            ctx.clone(),
        );
        if let Err(e) = exporter.tidy() {
            ctx.log(Level::Warn, "export", &format!("Exports folder: {e}"));
        }
        let every = exporter.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
            let _ = every.tidy();
        });
        let mut prefetch = Prefetch::default();
        // (what pages asked for at their start: hints only; unreadable, it is learnt again)
        match ctx.setting("prefetch") {
            Ok(Some(Value::Object(m))) => {
                for (k, v) in m {
                    prefetch.learnt.push((k, list_of(v.get("last")), list_of(v.get("hints"))));
                }
            }
            Ok(_) => {}
            Err(e) => ctx.log(Level::Warn, "ui", &format!("Page start hints learnt again: they could not be read: {e}")),
        }
        let boot_id = cfg.build_sha.clone().unwrap_or_else(|| format!("start-{}", chrono::Utc::now().timestamp_millis()));
        // (index.js works out once at start whether the Viewer shows car data)
        if let Err(e) = ctx.viewer_car_data() {
            ctx.log(Level::Warn, "ui", &format!("Car data in the Viewer: not worked out at start: {e}"));
        }
        Arc::new(Ui {
            translations: translations::Translations::new(cfg.app_root.join("src/renderer/scripts/data/translations.js")),
            cfg,
            ctx,
            packs,
            files: FileCache::default(),
            exporter,
            boot_id,
            prefetch: Arc::new(Mutex::new(prefetch)),
            prefetch_saved: Arc::new(Mutex::new(0)),
            original_zip: Mutex::new(None),
        })
    }

    fn web(&self) -> PathBuf {
        self.cfg.app_root.join("web")
    }

    fn by(&self, req: &Req) -> String {
        format!("{} from {}", self.ctx.user(&req.info()).unwrap_or_else(|| "someone".into()), self.ctx.client_key(&req.info()))
    }

    /// This browser opened /original: the built-in interface there.
    pub fn original_only(&self, req: &Req) -> bool {
        parse_cookies(req.header("cookie").unwrap_or("")).get(UI_COOKIE).map(String::as_str) == Some("1")
    }

    /// The chosen interface (Packs::active), read once per request.
    fn shown(&self, req: &Req) -> Option<String> {
        req.shown.get_or_init(|| self.packs.active()).clone()
    }

    /// The version in /v/<version>/ links: this build and the interface this browser is shown.
    pub fn asset_version(&self, req: &Req) -> String {
        let which = if self.original_only(req) { "original".to_string() } else { self.shown(req).unwrap_or_else(|| "builtin".into()) };
        let digest = sha2::Sha256::digest(format!("{}|{which}", self.boot_id).as_bytes());
        base64url(&digest).chars().take(12).collect()
    }

    /// /v/<version>/<path> is <path>, kept a year when the version is the current one.
    pub fn strip_version(&self, req: &Req, p: &str) -> Unversioned {
        let mut p = p.to_string();
        // a versioned Studio page's ../../assets/… lands on /v/assets/…
        if p.starts_with("/v/assets/") {
            p = p[2..].to_string();
        }
        if let Some(rest) = p.strip_prefix("/v/") {
            if let Some(slash) = rest.find('/') {
                let v = &rest[..slash];
                let inner = &rest[slash..];
                let ok = !v.is_empty() && v.len() <= 40 && v.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
                if ok && !inner.starts_with("/api/") && !inner.starts_with("/v/") {
                    let long = v == self.asset_version(req);
                    return Unversioned { path: inner.to_string(), version: Some(v.to_string()), long_cache: long };
                }
            }
        }
        Unversioned { path: p, version: None, long_cache: false }
    }

    // ---- early data

    /// noteStartCall: a fetch() the main page made in its first two seconds (every signed-in GET under /api/).
    pub fn note_api_call(&self, req: &Req, p: &str) {
        if req.method != Method::GET {
            return;
        }
        let info = req.info();
        if self.ctx.user(&info).is_none() {
            return;
        }
        let Some(h) = self.ctx.session_hash(&info) else { return };
        self.note_start_call(&h, p, &req.search, &req.headers);
    }

    /// noteStartCall as core's request handler calls it (a signed-in GET under /api/ of the
    /// session `h`): `p` the decoded path, `search` "?a=1" or "".
    pub fn note_start_call(&self, h: &str, p: &str, search: &str, headers: &HeaderMap) {
        let mut g = self.prefetch.lock().unwrap();
        let Some(l) = g.learning.get_mut(h) else { return };
        if std::time::Instant::now() > l.until || l.urls.len() >= 20 {
            return;
        }
        if headers.get("sec-fetch-dest").and_then(|v| v.to_str().ok()) != Some("empty") {
            return;
        }
        for skip in ["/api/events", "/api/media", "/api/scrub", "/api/converter/events"] {
            if let Some(rest) = p.strip_prefix(skip) {
                if !rest.bytes().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_') {
                    return;
                }
            }
        }
        let u = format!("{p}{search}");
        if !l.urls.contains(&u) {
            l.urls.push(u);
        }
    }

    fn start_learning(&self, h: Option<String>, key: String) {
        let Some(h) = h else { return };
        let serial = {
            let mut g = self.prefetch.lock().unwrap();
            g.serial += 1;
            let serial = g.serial;
            if let Some(old) = g.learning.insert(h.clone(), Learning { key, until: std::time::Instant::now() + std::time::Duration::from_millis(PREFETCH_WINDOW_MS), urls: Vec::new(), serial }) {
                g.retired.insert(old.serial, old);
            }
            serial
        };
        let state = self.prefetch.clone();
        let saved = self.prefetch_saved.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(PREFETCH_WINDOW_MS + 100));
            finish_learning(&state, &saved, ctx.as_ref(), &h, serial);
        });
    }

    fn hints(&self, key: &str) -> Vec<String> {
        self.prefetch.lock().unwrap().learnt.iter().find(|e| e.0 == key).map(|e| e.2.clone()).unwrap_or_default()
    }

    // ---- pages and files

    /// The page side of the handler, after /api/: /original, the sign-in redirects, the
    /// shell pages, /web/, /studio/, /shared/ and /assets/.
    pub fn page(&self, req: &Req, u: &Unversioned) -> Res {
        let p = u.path.as_str();
        let info = req.info();
        let h = &req.headers;
        if p == "/original" {
            let off = req.query.get("off").map(String::as_str) == Some("1");
            let cookie = format!(
                "{UI_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}",
                if off { "" } else { "1" },
                if off { 0 } else { 365 * 86400 },
                if self.ctx.is_secure(&info) { "; Secure" } else { "" }
            );
            return redirect(StatusCode::FOUND, "/#/settings/interface", &[("Set-Cookie", cookie), ("Cache-Control", "no-store".into())]);
        }
        let public_static = PUBLIC_STATIC.contains(&p) || p.strip_prefix("/web/fonts/").is_some_and(|r| !r.contains('/'));
        let user = self.ctx.user(&info);
        if user.is_some() && self.ctx.setup_only(&info) && !public_static && p != "/login/two-factor" && (p == "/" || is_html(p) || p.starts_with("/studio")) {
            return redirect(StatusCode::FOUND, "/login/two-factor", &[("Cache-Control", "no-store".into())]);
        }
        if user.is_none() && !public_static {
            let where_ = if self.ctx.pending_code(&info) { "/login/code" } else { "/login" };
            let next = if p == "/" { String::new() } else { format!("?next={}", exporter::encode_uri_component(&format!("{p}{}", req.search))) };
            return redirect(StatusCode::FOUND, &format!("{where_}{next}"), &[]);
        }
        let web = self.web();
        let renderer = self.cfg.app_root.join("src").join("renderer");
        match p {
            "/" | "/index.html" => {
                let key = format!("{}|{}", user.clone().unwrap_or_else(|| "null".into()), self.asset_version(req));
                self.start_learning(self.ctx.session_hash(&info), key.clone());
                let hints = self.hints(&key);
                let hints_key = format!("prefetch|{}", serde_json::to_string(&hints).unwrap_or_default());
                return self.ui(req, u, "web", &web, "index.html", Some(Arc::new(move |html: &str| html::with_prefetch(html, &hints))), &hints_key, None);
            }
            "/login" => return self.ui(req, u, "web", &web, "login.html", None, "", None),
            "/login/code" => return self.ui(req, u, "web", &web, "login-code.html", None, "", None),
            "/login/two-factor" => return self.ui(req, u, "web", &web, "login-two-factor.html", None, "", None),
            // always the built-in one: an interface pack cannot replace the bar
            "/web/critical.js" => return self.serve(req, u, &web, "critical.js", ServeParts::default()),
            "/studio" | "/studio/" => return redirect(StatusCode::FOUND, &format!("/studio/index.html{}", req.search), &[]),
            _ => {}
        }
        if let Some(rel) = p.strip_prefix("/web/") {
            let cache = if p.contains("/fonts/") { "public, max-age=604800" } else { "no-cache" };
            return self.ui(req, u, "web", &web, rel, None, "", Some(cache.into()));
        }
        if p == "/studio/index.html" && req.query.get("embed").map(String::as_str) == Some("encoder") {
            return redirect(StatusCode::FOUND, &format!("{ENCODER_PAGE}{}", req.search), &[]);
        }
        if p == "/studio/scripts/data/translations.js" {
            return match self.translations.module() {
                Ok((body, etag)) => http::send_text(req, &body, "text/javascript; charset=utf-8", &etag, u.long_cache.then_some(LONG_CACHE)),
                Err(e) => self.internal(req, &e),
            };
        }
        if let Some(lang) = studio_lang(p) {
            return match self.translations.language(lang) {
                Ok(Some((body, etag))) => http::send_text(req, &body, "application/json; charset=utf-8", &etag, None),
                Ok(None) => not_found(h),
                Err(e) => self.internal(req, &e),
            };
        }
        if let Some(rel) = p.strip_prefix("/studio/") {
            let (transform, key): (Option<PageTransform>, String) = match rel {
                "index.html" => (Some(Arc::new(html::studio_html)), "studio".into()),
                "encoder.html" => {
                    let skeleton = std::fs::read_to_string(web.join("encoderSkeleton.css")).ok();
                    let key = format!("encoder|{}", serde_json::to_string(&skeleton).unwrap_or_default());
                    (Some(Arc::new(move |h: &str| html::encoder_html(h, skeleton.as_deref()))), key)
                }
                _ => (None, String::new()),
            };
            let cache = rel.starts_with("fonts/").then(|| "public, max-age=604800".to_string());
            return self.ui(req, u, "studio", &renderer, rel, transform, &key, cache);
        }
        if let Some(rel) = p.strip_prefix("/shared/") {
            return self.serve(req, u, &self.cfg.app_root.join("src").join("shared"), rel, ServeParts::default());
        }
        if let Some(rel) = p.strip_prefix("/assets/") {
            return self.serve(req, u, &self.cfg.app_root.join("assets"), rel, ServeParts::default());
        }
        not_found(h)
    }

    fn internal(&self, req: &Req, e: &str) -> Res {
        self.ctx.log(Level::Warn, "server", &format!("{} {}: {e}", req.method, req.raw_path));
        error(&req.headers, StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
    }

    /// A change that was not made: a refusal as written (400), or what failed (500, logged).
    fn not_done(&self, req: &Req, (status, msg): (u16, String)) -> Res {
        if status >= 500 {
            return self.internal(req, &msg);
        }
        // (429: too many exports waiting)
        error(&req.headers, if status == 429 { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::BAD_REQUEST }, &msg)
    }

    /// PUT /api/dashboards: the account's dashboards, or with { active } alone only which one is
    /// shown. Each save of the list counts one up (`version`); a page that says which version it
    /// started from and is behind gets a 409 with the dashboards kept now, and nothing is changed.
    fn put_dashboards(&self, req: &Req, user: &str, body: Option<&Value>) -> Res {
        let h = &req.headers;
        let key = format!("dash:{user}");
        let _edit = crate::setting_edit();
        let saved = match self.ctx.setting(&key) {
            Ok(s) => s,
            Err(e) => return self.internal(req, &e),
        };
        let version = saved.as_ref().and_then(|s| s.get("version")).and_then(Value::as_u64).unwrap_or(0);
        if let Some(active) = body.filter(|b| b.get("boards").is_none()).and_then(|b| b.get("active")).and_then(Value::as_str) {
            let Some(Value::Object(mut now)) = saved else { return error(h, StatusCode::BAD_REQUEST, "Send at least one dashboard.") };
            let there = now.get("boards").and_then(Value::as_array).is_some_and(|l| l.iter().any(|b| b["id"].as_str() == Some(active)));
            // (one deleted on another page meanwhile: the choice stays as it was)
            if there {
                now.insert("active".into(), json!(active));
                if let Err(e) = self.ctx.set_setting(&key, &Value::Object(now.clone())) {
                    return self.internal(req, &e);
                }
            }
            return send_json(h, StatusCode::OK, &json!({ "active": now.get("active") }));
        }
        let mut clean = match settings::clean_boards(body) {
            Ok(c) => c,
            Err(e) => return error(h, StatusCode::BAD_REQUEST, &e),
        };
        // (a page from before versions sends none: kept as before)
        if body.and_then(|b| b.get("version")).and_then(Value::as_u64).is_some_and(|v| v != version) {
            let mut out = Map::new();
            out.insert("error".into(), json!("Your dashboards were changed on another page."));
            if let Some(Value::Object(now)) = settings::upgrade_boards(saved) {
                out.extend(now);
            }
            return send_json(h, StatusCode::CONFLICT, &Value::Object(out));
        }
        clean["version"] = json!(version + 1);
        match self.ctx.set_setting(&key, &clean) {
            Ok(()) => send_json(h, StatusCode::OK, &clean),
            Err(e) => self.internal(req, &e),
        }
    }

    /// The options of one serveFile call, with versionedScript applied.
    fn opts(&self, u: &Unversioned, p: &str, parts: &ServeParts) -> ServeOpts {
        let script_version = u.version.as_ref().filter(|_| is_script(p));
        let mut o = ServeOpts { transform: parts.transform.clone().map(|t| Box::new(move |s: &str| t(s)) as http::Transform), transform_key: None, page_key: parts.page_key.clone(), cache: parts.cache.clone() };
        if let (Some(v), None) = (script_version, &parts.transform) {
            let v = v.clone();
            o.transform_key = Some(v.clone());
            o.transform = Some(Box::new(move |js: &str| html::version_script_links(js, &v)));
            o.cache = Some(if u.long_cache { LONG_CACHE.into() } else { "no-cache".into() });
        }
        o
    }

    /// serve: a built-in file (kept a year when its version is the current one).
    fn serve(&self, req: &Req, u: &Unversioned, root: &Path, rel: &str, mut parts: ServeParts) -> Res {
        if u.long_cache {
            parts.cache = Some(LONG_CACHE.into());
        }
        let o = self.opts(u, &u.path, &parts);
        self.files.serve_file(req, root, rel, o).unwrap_or_else(|| not_found(&req.headers))
    }

    /// ui: the chosen interface's file first, else the built-in one; pages rewritten.
    /// (`inner_key`: everything `inner` makes differ)
    #[allow(clippy::too_many_arguments)]
    fn ui(&self, req: &Req, u: &Unversioned, kind: &str, root: &Path, rel: &str, inner: Option<PageTransform>, inner_key: &str, cache: Option<String>) -> Res {
        let p = u.path.as_str();
        let mut parts = ServeParts { transform: inner.clone(), page_key: None, cache };
        if is_html(rel) {
            let version = self.asset_version(req);
            let page_dir = if p.ends_with('/') { p.to_string() } else { format!("{}/", html::posix_dirname(p)).replace("//", "/") };
            // sign-in pages have no authenticated status yet
            let critical = !LOGIN_PAGES.contains(&rel);
            parts.page_key = Some(format!("{critical}|{page_dir}|{version}|{inner_key}"));
            parts.transform = Some(Arc::new(move |h: &str| {
                let page = match &inner {
                    Some(t) => t(h),
                    None => h.to_string(),
                };
                html::version_links(&if critical { html::with_critical_bar(&page) } else { page }, &page_dir, &version)
            }));
        }
        let own = if self.original_only(req) { None } else { self.shown(req).and_then(|id| self.packs.root_of(&id, kind)) };
        if let Some(own) = own {
            let own_parts = ServeParts { transform: parts.transform.clone(), page_key: parts.page_key.clone(), cache: Some(if u.long_cache { LONG_CACHE.into() } else { "no-cache".into() }) };
            let o = self.opts(u, p, &own_parts);
            if let Some(r) = self.files.serve_file(req, &own, rel, o) {
                return r;
            }
        }
        self.serve(req, u, root, rel, parts)
    }

    // ---- API

    /// The ui area's API routes; None when the path is not one of them.
    pub fn api(&self, req: &Req, p: &str) -> Option<Res> {
        let seg: Vec<&str> = req.raw_path.trim_start_matches("/api/").split('/').collect();
        let m = &req.method;
        let mine = matches!(
            (m.as_str(), seg.as_slice()),
            ("GET", ["ui-packs"])
                | ("PUT", ["ui-packs", "active"])
                | ("DELETE", ["ui-packs", _])
                | ("GET", ["ui-packs", "original.zip"])
                | (_, ["ui-packs", "upload"])
                | ("POST", ["vehicles", _, "exports"])
                | ("POST" | "GET", ["exports"])
                | ("GET" | "DELETE", ["exports", _])
                | ("GET", ["exports", _, "file"])
                | ("GET", ["settings"])
                | ("PUT", ["settings", "appearance"])
                | ("GET" | "PUT", ["dashboards"])
        );
        // (the upload is answered by hand: any method reaches it, as on the Node server)
        if !mine {
            return None;
        }
        let h = &req.headers;
        let info = req.info();
        // (core checked the session, the role, X-Requested-With and the origin before this)
        let Some(user) = self.ctx.user(&info) else { return Some(error(h, StatusCode::UNAUTHORIZED, "Sign in first.")) };
        if p == "/api/ui-packs/upload" {
            return Some(self.upload(req));
        }
        // the route's parameters, decoded (a bad escape: no route)
        let param = |i: usize| crate::api::decode(seg[i], false);
        if seg.iter().skip(1).any(|s| crate::api::decode(s, false).is_none()) {
            return Some(not_found(h));
        }
        let body = if m == Method::GET {
            None
        } else {
            match read_json(req) {
                Ok(b) => b,
                Err(r) => return Some(r),
            }
        };
        let ok = |v: Value| send_json(h, StatusCode::OK, &v);
        let bad = |msg: &str| error(h, StatusCode::BAD_REQUEST, msg);
        Some(match (m.as_str(), seg.as_slice()) {
            // (a choice that cannot be read is a 500 here; only serving pages falls back to the default)
            ("GET", ["ui-packs"]) => match self.packs.chosen() {
                Ok(active) => ok(json!({ "active": active, "packs": self.packs.list(), "original": self.original_only(req) })),
                Err(e) => self.not_done(req, (500, e)),
            },
            ("PUT", ["ui-packs", "active"]) => {
                let id = body.as_ref().and_then(|b| b.as_object()).and_then(|b| b.get("id")).cloned().unwrap_or(Value::Null);
                if !id.is_null() && !id.is_string() {
                    return Some(bad("Choose an interface."));
                }
                // a pack's scripts run as whoever signs in: the password again
                if !id.is_null() && !self.ctx.recently_confirmed(&info) {
                    return Some(confirm_required(h));
                }
                let before = match self.packs.chosen() {
                    Ok(b) => b,
                    Err(e) => return Some(self.not_done(req, (500, e))),
                };
                let now = match self.packs.set_active(id.as_str()) {
                    Ok(n) => n,
                    Err(e) => return Some(self.not_done(req, e)),
                };
                let mut res = ok(json!({ "ok": true, "active": now }));
                // and this browser leaves /original, to see the choice
                if self.original_only(req) {
                    let c = format!("{UI_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}", if self.ctx.is_secure(&info) { "; Secure" } else { "" });
                    res.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&c).unwrap());
                }
                if now != before {
                    self.ctx.announce("interface");
                    match &now {
                        Some(n) => self.ctx.audit(Level::Warn, &format!("Interface: \"{}\" ({n}), for everyone: {}", self.packs.name_of(n).unwrap_or_else(|| "undefined".into()), self.by(req))),
                        None => self.ctx.audit(Level::Info, &format!("Interface: the built-in one, for everyone: {}", self.by(req))),
                    }
                }
                res
            }
            ("GET", ["ui-packs", "original.zip"]) => {
                let zip = {
                    let mut g = self.original_zip.lock().unwrap();
                    g.get_or_insert_with(|| Arc::new(packs::original_pack(&self.web(), &self.cfg.app_root.join("src").join("renderer"), &self.cfg.app_version))).clone()
                };
                Response::builder()
                    .header(header::CONTENT_TYPE, "application/zip")
                    .header(header::CONTENT_DISPOSITION, "attachment; filename=\"sentry-manager-interface.zip\"")
                    .header(header::CONTENT_LENGTH, zip.len())
                    .header(header::CACHE_CONTROL, "no-store")
                    .body(Body::from((*zip).clone()))
                    .unwrap()
            }
            ("DELETE", ["ui-packs", _]) => {
                let id = param(1).unwrap();
                let name = self.packs.name_of(&id).unwrap_or_else(|| "undefined".into());
                let was_active = match self.packs.chosen() {
                    Ok(a) => a.as_deref() == Some(id.as_str()),
                    Err(e) => return Some(self.not_done(req, (500, e))),
                };
                if let Err(e) = self.packs.remove(&id) {
                    return Some(self.not_done(req, e));
                }
                if was_active {
                    self.ctx.announce("interface");
                }
                self.ctx.audit(Level::Info, &format!("Interface \"{name}\" ({id}) deleted: {}", self.by(req)));
                match self.packs.chosen() {
                    Ok(active) => ok(json!({ "ok": true, "active": active })),
                    Err(e) => self.not_done(req, (500, e)),
                }
            }
            ("POST", ["vehicles", _, "exports"]) => {
                let Some(v) = self.ctx.vehicle(&param(1).unwrap()) else { return Some(error(h, StatusCode::NOT_FOUND, "No such vehicle.")) };
                match self.exporter.start(&v, Some(user.as_str()), body.as_ref().unwrap_or(&Value::Null)) {
                    Ok(x) => ok(x),
                    Err(e) => self.not_done(req, e),
                }
            }
            ("POST", ["exports"]) => {
                let b = body.clone().unwrap_or(Value::Null);
                let owner = exporter::first_file(&b).and_then(|f| self.ctx.resolve_footage(&f));
                let Some((_, v)) = owner else { return Some(bad("These clips are not in any vehicle's footage.")) };
                match self.exporter.start(&v, Some(user.as_str()), &b) {
                    Ok(x) => ok(x),
                    Err(e) => self.not_done(req, e),
                }
            }
            ("GET", ["exports"]) => ok(json!({ "exports": self.exporter.list(req.query.get("vehicle").filter(|v| !v.is_empty()).map(String::as_str)) })),
            ("GET", ["exports", _]) => match self.exporter.get(&param(1).unwrap()) {
                Some(x) => ok(x),
                None => error(h, StatusCode::NOT_FOUND, "No such export (exports are kept for a day)."),
            },
            ("DELETE", ["exports", _]) => ok(json!({ "ok": self.exporter.cancel(&param(1).unwrap()) })),
            ("GET", ["exports", _, "file"]) => {
                let Some((file, name)) = self.exporter.file(&param(1).unwrap(), req.query.get("camera").map(String::as_str).filter(|c| !c.is_empty())) else {
                    return Some(error(h, StatusCode::NOT_FOUND, "This export is not ready, or it was removed after a day."));
                };
                let Ok(f) = std::fs::File::open(&file) else { return Some(self.internal(req, "export file")) };
                send_export(req, f, &file, &name).unwrap_or_else(|| self.internal(req, "export file"))
            }
            ("GET", ["settings"]) => match (self.ctx.setting("appearance"), self.ctx.setting("power")) {
                (Ok(appearance), Ok(power)) => ok(settings::settings(appearance, power)),
                (Err(e), _) | (_, Err(e)) => self.internal(req, &e),
            },
            ("PUT", ["settings", "appearance"]) => {
                let _edit = crate::setting_edit();
                match self.ctx.setting("appearance").map(|a| settings::put_appearance(a, body.as_ref())) {
                    Ok(Ok(next)) => match self.ctx.set_setting("appearance", &next) {
                        Ok(()) => ok(next),
                        Err(e) => self.internal(req, &e),
                    },
                    Ok(Err(())) => self.internal(req, "appearance: not an object"),
                    Err(e) => self.internal(req, &e),
                }
            }
            ("GET", ["dashboards"]) => match (self.ctx.setting(&format!("dash:{user}")), self.ctx.viewer_car_data()) {
                (Ok(boards), Ok(car_data)) => ok(settings::dashboards(boards, car_data)),
                (Err(e), _) | (_, Err(e)) => self.internal(req, &e),
            },
            ("PUT", ["dashboards"]) => self.put_dashboards(req, &user, body.as_ref()),
            _ => not_found(h),
        })
    }

    /// POST /api/ui-packs/upload: the .zip as the raw body, its name in X-File-Name.
    fn upload(&self, req: &Req) -> Res {
        let h = &req.headers;
        if req.method != Method::POST {
            return error(h, StatusCode::METHOD_NOT_ALLOWED, "Use POST.");
        }
        // a pack's scripts run as whoever signs in: the password again
        if !self.ctx.recently_confirmed(&req.info()) {
            return confirm_required(h);
        }
        if req.body.len() as u64 > packs::MAX_ZIP_BYTES {
            return error(h, StatusCode::PAYLOAD_TOO_LARGE, "That file is too large.");
        }
        let file_name = crate::api::decode(req.header("x-file-name").unwrap_or(""), false).unwrap_or_default();
        match self.packs.install(&req.body, &file_name) {
            Ok(pack) => {
                self.ctx.audit(Level::Warn, &format!("Interface \"{}\" ({}) uploaded, {} files: {}", pack["name"].as_str().unwrap_or(""), pack["id"].as_str().unwrap_or(""), pack["files"], self.by(req)));
                send_json(h, StatusCode::OK, &json!({ "ok": true, "pack": pack }))
            }
            Err(e) => error(h, StatusCode::BAD_REQUEST, &e.0),
        }
    }
}

type PageTransform = Arc<dyn Fn(&str) -> String + Send + Sync>;

#[derive(Default, Clone)]
struct ServeParts {
    transform: Option<PageTransform>,
    /// what makes the transformed page differ (it is kept ready)
    page_key: Option<String>,
    cache: Option<String>,
}

fn is_html(p: &str) -> bool {
    let l = p.to_ascii_lowercase();
    l.ends_with(".html") || l.ends_with(".htm")
}

fn is_script(p: &str) -> bool {
    let l = p.to_ascii_lowercase();
    l.ends_with(".js") || l.ends_with(".mjs")
}

/// /^\/studio\/i18n\/([a-z]{2,3}(?:-[A-Za-z]{2,4})?)\.json$/
fn studio_lang(p: &str) -> Option<&str> {
    let l = p.strip_prefix("/studio/i18n/")?.strip_suffix(".json")?;
    let (a, b) = match l.split_once('-') {
        Some((a, b)) => (a, Some(b)),
        None => (l, None),
    };
    let ok_a = (2..=3).contains(&a.len()) && a.bytes().all(|c| c.is_ascii_lowercase());
    let ok_b = b.map_or(true, |b| (2..=4).contains(&b.len()) && b.bytes().all(|c| c.is_ascii_alphabetic()));
    (ok_a && ok_b).then_some(l)
}

fn confirm_required(h: &HeaderMap) -> Res {
    error_code(h, StatusCode::FORBIDDEN, "Enter your password to confirm this change.", "CONFIRM_PASSWORD")
}

/// readJson: nothing (or only white space) is no body; anything else must be JSON.
fn read_json(req: &Req) -> Result<Option<Value>, Res> {
    if req.body.len() > 1024 * 1024 {
        return Err(error(&req.headers, StatusCode::PAYLOAD_TOO_LARGE, "Request body too large"));
    }
    let text = String::from_utf8_lossy(&req.body);
    if packs::js_trim(&text).is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&text).map(Some).map_err(|_| error(&req.headers, StatusCode::BAD_REQUEST, "Invalid JSON"))
}

/// base64url without padding
pub fn base64url(b: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        if c.len() > 1 {
            out.push(A[(n >> 6) as usize & 63] as char);
        }
        if c.len() > 2 {
            out.push(A[n as usize & 63] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::packs::tests::MemCtx;
    use super::*;
    use axum::body::Bytes;
    use std::sync::atomic::Ordering;

    // The settings write at the end of a learning window waits on a busy manager.db (here the
    // settings table held by the test); the lock every API GET takes must be free meanwhile.
    #[test]
    fn a_slow_hints_write_does_not_hold_the_lock_api_calls_take() {
        let ctx = Arc::new(MemCtx::default());
        let state = Arc::new(Mutex::new(Prefetch::default()));
        let saved = Arc::new(Mutex::new(0u64));
        state.lock().unwrap().learning.insert("h".into(), Learning { key: "u|v".into(), until: std::time::Instant::now(), urls: vec!["/api/a".into()], serial: 1 });
        let busy = ctx.0.lock().unwrap();
        let t = {
            let (state, saved, ctx) = (state.clone(), saved.clone(), ctx.clone());
            std::thread::spawn(move || finish_learning(&state, &saved, ctx.as_ref(), "h", 1))
        };
        let start = std::time::Instant::now();
        while state.lock().unwrap().snapshots == 0 {
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "the snapshot was never made");
            std::thread::yield_now();
        }
        // the writer is parked on the settings table now; the prefetch lock stays free
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(state.try_lock().is_ok(), "the prefetch lock is held across the settings write");
        drop(busy);
        t.join().unwrap();
        assert_eq!(*saved.lock().unwrap(), 1);
        assert_eq!(ctx.0.lock().unwrap()["prefetch"]["u|v"]["last"], json!(["/api/a"]));
    }

    #[tokio::test]
    async fn an_export_download_goes_on_where_it_stopped() {
        let file = std::env::temp_dir().join(format!("lean-ui-range-{}.mp4", std::process::id()));
        let video: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &video).unwrap();
        let ask = |headers: &[(&str, &str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in headers {
                h.insert(header::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
            }
            let req = Req { method: Method::GET, raw_path: String::new(), search: String::new(), query: HashMap::new(), headers: h, body: Bytes::new(), peer: None, shown: Default::default() };
            send_export(&req, std::fs::File::open(&file).unwrap(), &file, "Sentry.mp4").unwrap()
        };
        let told = |r: &Res, k: &str| r.headers().get(k).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        let whole = ask(&[]);
        assert_eq!((whole.status(), told(&whole, "content-length"), told(&whole, "accept-ranges")), (StatusCode::OK, "1000".into(), "bytes".into()));
        assert!(told(&whole, "content-disposition").contains("Sentry.mp4"));
        let (etag, modified) = (told(&whole, "etag"), told(&whole, "last-modified"));
        assert_eq!(axum::body::to_bytes(whole.into_body(), usize::MAX).await.unwrap(), video);
        for same in [&etag, &modified] {
            let rest = ask(&[("range", "bytes=100-"), ("if-range", same.as_str())]);
            assert_eq!((rest.status(), told(&rest, "content-range"), told(&rest, "content-length")), (StatusCode::PARTIAL_CONTENT, "bytes 100-999/1000".into(), "900".into()));
            assert_eq!(axum::body::to_bytes(rest.into_body(), usize::MAX).await.unwrap(), video[100..]);
        }
        assert_eq!(ask(&[("range", "bytes=100-"), ("if-range", "\"another\"")]).status(), StatusCode::OK, "another file: whole");
        assert_eq!(told(&ask(&[("range", "bytes=10-19")]), "content-range"), "bytes 10-19/1000");
        assert_eq!(told(&ask(&[("range", "bytes=-5")]), "content-range"), "bytes 995-999/1000");
        let past = ask(&[("range", "bytes=1000-")]);
        assert_eq!((past.status(), told(&past, "content-range")), (StatusCode::RANGE_NOT_SATISFIABLE, "bytes */1000".into()));
        assert_eq!(ask(&[("range", "bytes=0-1,5-6")]).status(), StatusCode::OK, "several ranges: the whole file");
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn a_page_behind_on_the_dashboards_is_refused_and_a_choice_alone_changes_no_board() {
        let dir = std::env::temp_dir().join(format!("lean-ui-dash-{}", std::process::id()));
        let cfg = UiConfig { app_root: dir.join("app"), data: dir.join("data"), default_ui: None, app_version: String::new(), ffmpeg: "ffmpeg".into(), ffprobe: None, export_gpu: false, build_sha: None };
        let ctx = Arc::new(MemCtx::default());
        let ui = Ui::new(cfg, ctx.clone());
        let put = |body: Value| {
            let req = Req { method: Method::PUT, raw_path: "/api/dashboards".into(), search: String::new(), query: HashMap::new(), headers: HeaderMap::new(), body: Bytes::from(body.to_string()), peer: None, shown: Default::default() };
            ui.api(&req, "/api/dashboards").expect("a route of this area").status().as_u16()
        };
        let kept = || ctx.0.lock().unwrap()["dash:admin"].clone();
        let ids = || kept()["boards"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let board = |id: &str| json!({ "id": id, "name": id, "blocks": [] });
        assert_eq!(put(json!({ "active": "a" })), 400, "none saved yet");
        // saved before versions: it counts as 0
        ctx.0.lock().unwrap().insert("dash:admin".into(), json!({ "boards": [board("a"), board("b")], "active": "a", "rev": 2 }));
        assert_eq!(put(json!({ "boards": [board("a"), board("b"), board("track")], "active": "track", "version": 0 })), 200);
        assert_eq!(kept()["version"], 1);
        assert_eq!(put(json!({ "boards": [board("a"), board("b")], "active": "b", "version": 0 })), 409);
        assert_eq!(ids(), ["a", "b", "track"], "the dashboard made on the other page stays");
        assert_eq!(put(json!({ "active": "b" })), 200);
        assert_eq!((kept()["active"].clone(), kept()["version"].clone()), (json!("b"), json!(1)));
        assert_eq!(ids().len(), 3);
        assert_eq!(put(json!({ "active": "gone" })), 200);
        assert_eq!(kept()["active"], "b");
        // a page from before versions still saves
        assert_eq!(put(json!({ "boards": [board("a")], "active": "a" })), 200);
        assert_eq!((ids(), kept()["version"].clone()), (vec!["a".to_string()], json!(2)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_interface_routes_answer_500_when_the_choice_cannot_be_read_and_pages_keep_the_default() {
        let dir = std::env::temp_dir().join(format!("lean-ui-choice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = Arc::new(MemCtx::default());
        let cfg = UiConfig { app_root: dir.join("app"), data: dir.join("data"), default_ui: None, app_version: String::new(), ffmpeg: "ffmpeg".into(), ffprobe: None, export_gpu: false, build_sha: None };
        let ui = Ui::new(cfg, ctx.clone());
        let ask = |method: Method, path: &str, body: &str| {
            let req = Req { method, raw_path: path.into(), search: String::new(), query: HashMap::new(), headers: HeaderMap::new(), body: Bytes::from(body.to_string()), peer: None, shown: Default::default() };
            ui.api(&req, path).expect("a route of this area").status().as_u16()
        };
        assert_eq!(ask(Method::GET, "/api/ui-packs", ""), 200);
        ctx.1.store(true, Ordering::SeqCst);
        assert_eq!(ask(Method::GET, "/api/ui-packs", ""), 500, "not the default answered as the choice");
        assert_eq!(ask(Method::DELETE, "/api/ui-packs/night-viewer", ""), 500);
        assert_eq!(ask(Method::PUT, "/api/ui-packs/active", r#"{"id":null}"#), 500);
        assert_eq!(ui.packs.active(), None, "serving pages falls back to the default (Original here)");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
