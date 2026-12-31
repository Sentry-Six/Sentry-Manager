//! The request handler and the listeners (index.js handler and "listen"):
//! HTTPS and plain HTTP on one port (a TLS handshake starts with 0x16; plain
//! HTTP only answers /healthz and Let's Encrypt's check and redirects
//! everything else to HTTPS, so no password or footage ever goes over it),
//! HTTP/2 with HTTP/1.1, and the device port (CAN_PORT) while CAN uploads are on.

use super::accounts::{encode_uri_component, viewer_may};
use super::client_addr::{client_address, from_trusted_proxy};
use super::events;
use super::http::{error_json, security_headers, send_json, status, ConnInfo, Ctx, Handler, HttpError, RawReq, Reply, Res, Router, WebReq, RESERVED_RAW};
use super::state::AppState;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub const BANNED_TEXT: &str = "Too many failed attempts from this address, so it is blocked for a while. Try again later.";
pub const TWO_FACTOR_OUTSIDE_TEXT: &str = "This account has no two-step sign-in, so it can only sign in from the home network. Sign in at home and turn it on under Account (two-step sign-in), then you can sign in from anywhere.";
pub const TWO_FACTOR_EVERYONE_TEXT: &str = "Every account needs two-step sign-in, and this one has none yet. Sign in once from the home network to set it up.";
pub const HOME_ONLY_CHANGES_TEXT: &str = "Changes that need an admin can only be made from the home network (Settings → Security). Viewing works from anywhere.";
pub const HOME_ONLY_PAGES_TEXT: &str = "From outside the home network, admin accounts can only watch (Settings → Security). Settings and the other admin pages open at home.";
pub const TWO_FACTOR_SETUP_TEXT: &str = "Turn on two-step sign-in first: every account needs it (Settings → Security).";
pub const UI_COOKIE: &str = "sm_ui_original";

// (qr.js: the QR code of the two-step set-up, which can come before the sign-in; the same list is in ui/mod.rs)
const PUBLIC_STATIC: [&str; 9] = ["/web/s6/login.css", "/login", "/web/login.js", "/web/shell.css", "/web/icon.png", "/login/code", "/web/login-code.js", "/web/login-two-factor.js", "/web/qr.js"];
const BAN_STEPS: [&str; 5] = ["/api/auth/login", "/api/auth/2fa/code", "/api/auth/setup", "/api/auth/confirm", "/api/auth/password"];
const SETUP_ONLY_API: [&str; 6] = ["GET /api/auth/me", "GET /api/auth/2fa", "POST /api/auth/2fa/start", "POST /api/auth/2fa/enable", "POST /api/auth/confirm", "POST /api/auth/logout"];

fn hval(h: &HeaderMap, k: &str) -> String {
    h.get(k).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default()
}

/// isSecure(req): TLS on this connection, or a trusted proxy says it was HTTPS.
pub fn is_secure(state: &AppState, conn: &ConnInfo, headers: &HeaderMap) -> bool {
    if conn.encrypted {
        return true;
    }
    from_trusted_proxy(conn.peer_ip().as_deref(), &state.proxy) && hval(headers, "x-forwarded-proto").split(',').next().unwrap_or("").trim().to_lowercase() == "https"
}

/// The Host header, if it is a plain host[:port] (and trusted, when TRUSTED_HOSTS is set).
pub fn clean_host(state: &AppState, conn: &ConnInfo, headers: &HeaderMap, authority: Option<&str>) -> Option<String> {
    let fwd = if from_trusted_proxy(conn.peer_ip().as_deref(), &state.proxy) { hval(headers, "x-forwarded-host") } else { String::new() };
    let host = hval(headers, "host");
    let raw_all = if !fwd.is_empty() { fwd } else if !host.is_empty() { host } else { authority.unwrap_or("").to_string() };
    let raw = raw_all.split(',').next().unwrap_or("").trim().to_string();
    if raw.is_empty() || raw.len() > 300 || !raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':')) {
        return None;
    }
    if !state.config.trusted_hosts.is_empty() {
        let mut name = raw.clone();
        if let Some(i) = name.rfind(':') {
            if !name[i + 1..].is_empty() && name[i + 1..].bytes().all(|b| b.is_ascii_digit()) {
                name.truncate(i);
            }
        }
        let name = name.trim_start_matches('[').trim_end_matches(']').to_lowercase();
        if !state.config.trusted_hosts.contains(&name) {
            return None;
        }
    }
    Some(raw)
}

fn redirect(status_code: u16, location: &str, cookie: Option<&str>) -> Res {
    let mut b = Response::builder().status(status_code).header(header::LOCATION, location);
    if let Some(c) = cookie {
        b = b.header(header::SET_COOKIE, c);
    }
    b.body(Body::empty()).unwrap()
}

fn text(status_code: u16, body: &str, extra: &[(&str, &str)]) -> Res {
    let mut b = Response::builder().status(status_code).header(header::CONTENT_TYPE, "text/plain");
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    b.body(Body::from(body.to_string())).unwrap()
}

/// Let's Encrypt's HTTP-01 check: only the exact tokens of a pending order.
fn acme_answer(state: &AppState, method: &Method, path: &str) -> Option<Res> {
    let tls = state.tls.as_ref()?;
    if (method != Method::GET && method != Method::HEAD) || !path.starts_with(super::acme::CHALLENGE_PREFIX) {
        return None;
    }
    let ka = tls.challenge(&path[super::acme::CHALLENGE_PREFIX.len()..])?;
    let len = ka.len().to_string();
    Some(
        Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "text/plain")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::CONTENT_LENGTH, len)
            .body(if method == Method::HEAD { Body::empty() } else { Body::from(ka) })
            .unwrap(),
    )
}

/// One decoded, normalized path for every decision (no %2F tricks).
pub(super) fn clean_path(raw: &str) -> Option<String> {
    let p = crate::api::decode(raw, false)?;
    if p.contains('\0') || p.contains('\\') || p.contains("//") || p.split('/').any(|s| s == "." || s == "..") || !p.starts_with('/') {
        return None;
    }
    Some(p)
}

fn query_map(q: Option<&str>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in q.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        out.insert(crate::api::decode(k, true).unwrap_or_default(), crate::api::decode(v, true).unwrap_or_default());
    }
    out
}

/// /v/<version>/<path> (VERSIONED in index.js): (path, version)
pub(super) fn unversion(mut p: String) -> (String, Option<String>) {
    if p.starts_with("/v/assets/") {
        p = p[2..].to_string();
    }
    if let Some(rest) = p.strip_prefix("/v/") {
        if let Some(i) = rest.find('/') {
            let (v, tail) = (&rest[..i], &rest[i..]);
            if (1..=40).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') && !tail.starts_with("/api/") && !tail.starts_with("/v/") {
                return (tail.to_string(), Some(v.to_string()));
            }
        }
    }
    (p, None)
}

/// What a signed-in request was allowed on (the session, two-step sign-in, the role, the
/// home-network rules), to be read again later: once its body has arrived, and while a
/// live-updates stream stays open. A request without a session has none.
#[derive(Clone)]
pub struct SessionCheck {
    state: Arc<AppState>,
    session: String,
    user: String,
    client: String,
    method: Method,
    path: String,
}

impl SessionCheck {
    /// Whether all of it still allows the request (it reads the database: on a blocking thread).
    /// A read that fails is a 500, never a sign-out.
    pub fn read(&self) -> Result<(), HttpError> {
        let st = &self.state;
        if st.auth.user_of(&self.session)?.as_deref() != Some(self.user.as_str()) {
            return Err(HttpError::new(401, "Sign in first."));
        }
        match st.two_factor_state(&self.user, st.from_home(&self.client))? {
            "out" => return Err(two_factor_out(st)),
            "setup" if !SETUP_ONLY_API.contains(&format!("{} {}", self.method, self.path).as_str()) => {
                return Err(HttpError::new(403, TWO_FACTOR_SETUP_TEXT).code("TWO_FACTOR_SETUP"));
            }
            _ => {}
        }
        if !viewer_may(self.method.as_str(), &self.path) {
            admin_rules(st, st.accounts.role_of(Some(&self.user))?.as_deref(), &self.client, &self.method)?;
        }
        Ok(())
    }

    /// The same from an async task.
    async fn read_later(self) -> Result<(), HttpError> {
        match tokio::task::spawn_blocking(move || self.read()).await {
            Ok(r) => r,
            Err(e) => Err(HttpError::internal(format!("the session could not be read: {e}"))),
        }
    }

    /// Whether an open stream may go on (a database that cannot be read ends none).
    pub fn still_on(&self) -> bool {
        self.read().map_or_else(|e| e.status >= 500, |()| true)
    }

    /// Whether this is an admin who may make changes from here; None when it cannot be read.
    pub fn admin_here(&self) -> Option<bool> {
        self.state.admin_here(&self.client, &self.user).ok()
    }

    pub fn owner(&self) -> events::Owner {
        events::Owner { session: self.session.clone(), user: self.user.clone() }
    }
}

/// The answer to a session the two-step rules do not allow from outside the home network.
fn two_factor_out(state: &AppState) -> HttpError {
    let everyone = super::accounts::truthy(&state.access.part("twoFactor")["everyone"]);
    HttpError::new(401, if everyone { TWO_FACTOR_EVERYONE_TEXT } else { TWO_FACTOR_OUTSIDE_TEXT }).code("TWO_FACTOR_REQUIRED")
}

/// Whether an account of this role may call an admin route from `client`.
fn admin_rules(state: &AppState, role: Option<&str>, client: &str, method: &Method) -> Result<(), HttpError> {
    if role == Some("viewer") {
        return Err(HttpError::new(403, "This account can only watch footage. An admin account can do this."));
    }
    let rules = state.access.part("homeOnly");
    let pages = super::accounts::truthy(&rules["adminPages"]);
    let changes = super::accounts::truthy(&rules["adminChanges"]);
    if (pages || (changes && method != Method::GET && method != Method::HEAD)) && !state.from_home(client) {
        return Err(HttpError::new(403, if pages { HOME_ONLY_PAGES_TEXT } else { HOME_ONLY_CHANGES_TEXT }).code("HOME_NETWORK_ONLY"));
    }
    Ok(())
}

/// A body whose reader (a route answered by hand) finds its end only when `check` still allows
/// the request then; else the body ends with an error and `refused` holds the answer.
fn checked_body(body: Body, check: SessionCheck, refused: Arc<std::sync::Mutex<Option<HttpError>>>) -> Body {
    use http_body_util::BodyExt;
    Body::from_stream(futures_util::stream::unfold(Some((body, check, refused)), |st| async move {
        let (mut body, check, refused) = st?;
        loop {
            match body.frame().await {
                Some(Ok(frame)) => {
                    if let Ok(d) = frame.into_data() {
                        return Some((Ok::<bytes::Bytes, std::io::Error>(d), Some((body, check, refused))));
                    }
                }
                Some(Err(e)) => return Some((Err(std::io::Error::other(e)), None)),
                None => break,
            }
        }
        let e = check.read_later().await.err()?;
        *refused.lock().unwrap() = Some(e);
        Some((Err(std::io::Error::other("no longer allowed")), None))
    }))
}

async fn read_json(body: Body, limit: usize, whole: Duration) -> Result<Option<serde_json::Value>, HttpError> {
    let bytes = match super::body::collect_by(body, limit, whole).await {
        Ok(b) => b,
        Err(super::body::BodyError::TooLarge) => return Err(HttpError::new(413, "Request body too large")),
        Err(super::body::BodyError::TimedOut) => return Err(HttpError::new(408, super::body::TIMED_OUT_TEXT)),
        Err(super::body::BodyError::Failed(e)) => return Err(HttpError::internal(e)),
    };
    let text = String::from_utf8_lossy(&bytes);
    if text.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&text).map(Some).map_err(|_| HttpError::new(400, "Invalid JSON"))
}

fn reply_response(r: Reply, accept: &str) -> Res {
    match r {
        Reply::Json(v, headers) => {
            let mut res = send_json(200, &v, accept);
            for (k, val) in headers {
                res.headers_mut().append(k, val);
            }
            res
        }
        Reply::Raw(res) => res,
    }
}

fn error_response(state: &AppState, e: &HttpError, method: &Method, raw_path: &str, accept: &str) -> Res {
    if e.status >= 500 {
        state.log.error(format!("{method} {raw_path}: {}", e.message));
        if !e.explicit {
            if let Some(f) = state.hooks.server_error.get() {
                f("Error", &e.message, &format!("    at {method} {raw_path}"));
            }
        }
    }
    let msg = if !e.explicit { "Internal error" } else if e.message.is_empty() { "Error" } else { e.message.as_str() };
    let mut r = error_json(e.status, msg, e.code.as_deref(), accept);
    for c in &e.set_cookie {
        if let Ok(v) = HeaderValue::from_str(c) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    if e.status == 408 {
        // (the rest of that body is not read: the connection closes)
        super::body::close_after(&mut r);
    }
    r
}

/// The path as `new URL(req.url, 'http://localhost').pathname` gives it: `\` is `/`, and dot
/// segments (also written %2e) are worked out. Every decision in Node starts from this.
pub fn whatwg_path(raw: &str) -> String {
    let p = raw.replace('\\', "/");
    let body = p.strip_prefix('/').unwrap_or(&p);
    let parts: Vec<&str> = body.split('/').collect();
    let mut out: Vec<&str> = Vec::new();
    let n = parts.len();
    for (i, s) in parts.iter().enumerate() {
        let l = s.to_ascii_lowercase();
        let last = i + 1 == n;
        if matches!(l.as_str(), ".." | ".%2e" | "%2e." | "%2e%2e") {
            out.pop();
            if last {
                out.push("");
            }
        } else if matches!(l.as_str(), "." | "%2e") {
            if last {
                out.push("");
            }
        } else {
            out.push(s);
        }
    }
    format!("/{}", out.join("/"))
}

/// An HTTP/2 browser may send each cookie as a Cookie header of its own (RFC 9113 8.2.3):
/// they are joined into one, as HTTP/1 sends them, so every reader of the header sees them
/// all (the session, the /original fallback, a two-step sign-in in progress).
fn join_cookies(h: &mut HeaderMap) {
    let all: Vec<&[u8]> = h.get_all(axum::http::header::COOKIE).iter().map(|v| v.as_bytes()).collect();
    if all.len() < 2 {
        return;
    }
    let joined = all.join(&b"; "[..]);
    if let Ok(v) = axum::http::HeaderValue::from_bytes(&joined) {
        h.insert(axum::http::header::COOKIE, v);
    }
}

/// The whole request handler.
pub async fn dispatch(state: Arc<AppState>, mut req: Request<Body>, conn: ConnInfo) -> Res {
    join_cookies(req.headers_mut());
    let path = req.uri().path();
    if path.contains('\\') || path.split('/').any(|s| s == "." || s == ".." || s.to_ascii_lowercase().contains("%2e")) {
        let fixed = whatwg_path(path);
        let pq = match req.uri().query() {
            Some(q) => format!("{fixed}?{q}"),
            None => fixed,
        };
        let mut parts = req.uri().clone().into_parts();
        if let Ok(v) = pq.parse() {
            parts.path_and_query = Some(v);
            if let Ok(u) = axum::http::Uri::from_parts(parts) {
                *req.uri_mut() = u;
            }
        }
    }
    let raw_path = req.uri().path().to_string();
    let mut res = handle(state, req, conn).await;
    // securityHeaders first in Node: a handler's own header of the same name wins
    let mut sec = HeaderMap::new();
    security_headers(&mut sec, &raw_path);
    for (k, v) in sec.iter() {
        if !res.headers().contains_key(k) {
            res.headers_mut().insert(k.clone(), v.clone());
        }
    }
    res
}

async fn handle(state: Arc<AppState>, req: Request<Body>, conn: ConnInfo) -> Res {
    let router = state.router();
    let method = req.method().clone();
    let headers = req.headers().clone();
    let accept = hval(&headers, "accept-encoding");
    let raw_path = req.uri().path().to_string();
    let raw_query = req.uri().query().map(String::from);
    let authority = req.uri().authority().map(|a| a.to_string());
    let client = client_address(conn.peer_ip().as_deref(), &headers, &state.proxy);
    let secure = is_secure(&state, &conn, &headers);

    // tokens of their own, before any other check: /metrics, CAN uploads, nodes
    if let Some(f) = router.raw_for(&raw_path) {
        return f(RawReq { state: state.clone(), req, conn, client, secure }).await;
    }
    if RESERVED_RAW.iter().any(|r| if r.ends_with('/') { raw_path.starts_with(r) } else { raw_path == *r }) {
        // (CAN uploads without the can area: as Node answers while they are off)
        let off = raw_path == "/api/can/logs" || raw_path.starts_with("/api/can/logs/");
        return error_json(404, "Not found", off.then_some("off"), &accept);
    }
    if let Some(r) = acme_answer(&state, &method, &raw_path) {
        return r;
    }
    if raw_path == "/healthz" {
        // readable cross-origin: the plain-HTTP page checks with it whether this device trusts the certificate
        return text(200, "ok", &[("cache-control", "no-store"), ("cross-origin-resource-policy", "cross-origin")]);
    }
    let Some(req_host) = clean_host(&state, &conn, &headers, authority.as_deref()) else { return error_json(421, "Unknown host name.", None, &accept) };
    let Some(p) = clean_path(&raw_path) else { return error_json(400, "Bad request", None, &accept) };
    let (p, version) = unversion(p);
    let query = query_map(raw_query.as_deref());
    let cookie_header = hval(&headers, "cookie");
    let view = super::auth::ReqView { secure, cookie: &cookie_header, agent: "" };
    let is_api = p.starts_with("/api/");
    // the session's user, its two-step state and (for an admin route) its role are read on a
    // blocking thread: the async workers run no SQLite. A read that fails, or the step itself, is a
    // 500: never signed out
    let session = state.auth.session_hash(&view);
    let (mut user, two_factor, role) = match session.clone() {
        None => (None, None, None),
        Some(h) => {
            let (st, home, admin_route) = (state.clone(), state.from_home(&client), is_api && !viewer_may(method.as_str(), &p));
            let read = tokio::task::spawn_blocking(move || -> Result<_, super::db::DbError> {
                let user = st.auth.user_of(&h)?;
                let two_factor = match user.as_deref() {
                    Some(u) => Some(st.two_factor_state(u, home)?),
                    None => None,
                };
                let role = match user.as_deref() {
                    Some(u) if admin_route => st.accounts.role_of(Some(u))?,
                    _ => None,
                };
                Ok((user, two_factor, role))
            })
            .await;
            match read {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => return error_response(&state, &HttpError::from(e), &method, &raw_path, &accept),
                Err(e) => return error_response(&state, &HttpError::internal(format!("the session could not be read: {e}")), &method, &raw_path, &accept),
            }
        }
    };

    // a banned address: every sign-in step (and anything else without a session) is refused
    if is_api && p != "/api/auth/me" && (user.is_none() || BAN_STEPS.contains(&p.as_str())) && state.access.banned(&client).is_some() {
        return error_json(429, BANNED_TEXT, Some("BANNED"), &accept);
    }
    let mut setup_only = false;
    if let (Some(u), Some(two_factor)) = (user.clone(), two_factor) {
        match two_factor {
            "out" => {
                if let Some(h) = session.clone() {
                    // (refused either way; a session that stays is refused again while the rule holds)
                    let st = state.clone();
                    let gone = tokio::task::spawn_blocking(move || st.db.delete_session(&h).map_err(|e| e.to_string())).await;
                    if let Err(e) = gone.unwrap_or_else(|e| Err(e.to_string())) {
                        state.log.warn(format!("A session the two-step rule signed out could not be removed: {e}"));
                    }
                }
                state.audit.warn(format!("Signed out (no two-step sign-in, outside the home network): {u} from {client}"));
                if is_api {
                    return error_response(&state, &two_factor_out(&state), &method, &raw_path, &accept);
                }
                user = None;
            }
            "setup" => {
                setup_only = true;
                if is_api && !SETUP_ONLY_API.contains(&format!("{method} {p}").as_str()) {
                    return error_json(403, TWO_FACTOR_SETUP_TEXT, Some("TWO_FACTOR_SETUP"), &accept);
                }
            }
            _ => {}
        }
    }
    if user.is_some() {
        let h = session.clone();
        let now = super::db::now_ms();
        if let Some(h) = &h {
            if is_api && method == Method::GET {
                if let Some(f) = state.hooks.note_start_call.get() {
                    let search = raw_query.as_ref().map(|q| format!("?{q}")).unwrap_or_default();
                    f(h, &format!("{p}{search}"), &headers);
                }
            }
            let due = {
                let mut seen = state.seen_at.lock().unwrap();
                if seen.get(h).is_some_and(|t| *t > now - 60_000) {
                    false
                } else {
                    seen.insert(h.clone(), now);
                    if seen.len() > 5000 {
                        seen.clear();
                    }
                    true
                }
            };
            if due {
                // (a write: it waits for another connection's write, so not on one of the two async workers;
                // when and where a session was last used is shown on the signed-in devices list)
                let (st, h, ip) = (state.clone(), h.clone(), client.clone());
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = st.db.touch_session(&h, Some(&ip)) {
                        st.log.warn(format!("A session's last use could not be noted: {e}"));
                    }
                });
            }
        }
        if is_api && !viewer_may(method.as_str(), &p) {
            if let Err(e) = admin_rules(&state, role.as_deref(), &client, &method) {
                return error_response(&state, &e, &method, &raw_path, &accept);
            }
        }
    }
    let public_static = PUBLIC_STATIC.contains(&p.as_str()) || (p.starts_with("/web/fonts/") && !p[11..].contains('/'));

    if is_api {
        let m = router.find(&method, &raw_path);
        let is_events = p == "/api/events";
        let by_hand = if m.is_none() { router.api_raw_for(&p) } else { None };
        if m.is_none() && !is_events && by_hand.is_none() {
            return error_json(404, "Not found", None, &accept);
        }
        let public = m.as_ref().is_some_and(|(r, _)| r.access == super::http::Access::Public);
        if user.is_none() && !public {
            return error_json(401, "Sign in first.", None, &accept);
        }
        if method != Method::GET && method != Method::HEAD {
            if headers.get("x-requested-with").map(|v| v.as_bytes()) != Some(b"sentry-six-manager") {
                return error_json(403, "Missing X-Requested-With header.", None, &accept);
            }
            let origin = hval(&headers, "origin");
            if !origin.is_empty() && origin != "null" {
                let origin_host = origin.parse::<axum::http::Uri>().ok().filter(|u| u.scheme().is_some()).and_then(|u| u.authority().map(|a| a.as_str().to_lowercase()));
                if origin_host.as_deref() != Some(req_host.to_lowercase().as_str()) {
                    return error_json(403, "Cross-site request refused.", None, &accept);
                }
            }
        }
        // (a public route needs no session: signing in works with a stale one too)
        let check = match (&user, &session) {
            (Some(u), Some(h)) if !public => Some(SessionCheck { state: state.clone(), session: h.clone(), user: u.clone(), client: client.clone(), method: method.clone(), path: p.clone() }),
            _ => None,
        };
        if is_events {
            let sub = match &check {
                Some(c) => state.hub.subscribe_for(c.owner()),
                None => state.hub.subscribe(),
            };
            let Some(sub) = sub else { return error_json(503, "Too many open connections.", None, &accept) };
            let still = check.map(|c| -> events::StillOn { Arc::new(move || c.still_on()) });
            return Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .header(header::CACHE_CONTROL, "no-store")
                .header("x-accel-buffering", "no")
                .body(events::stream_body(sub, still))
                .unwrap();
        }
        if let Some(f) = by_hand {
            let ctx = Ctx { state: state.clone(), method: method.clone(), raw_path: raw_path.clone(), path: p, params: HashMap::new(), query, raw_query, headers, body: None, user, conn, client, secure };
            // (a change whose body took its time: the session is read again once it is all here)
            let refused: Arc<std::sync::Mutex<Option<HttpError>>> = Default::default();
            let body = match &check {
                Some(c) if method != Method::GET && method != Method::HEAD => checked_body(req.into_body(), c.clone(), refused.clone()),
                _ => req.into_body(),
            };
            let res = f(super::http::ApiRaw { ctx, body, check }).await;
            let no = refused.lock().unwrap().take();
            return match no {
                Some(e) => error_response(&state, &e, &method, &raw_path, &accept),
                None => res,
            };
        }
        let (route, params) = m.unwrap();
        let route = route.clone();
        let body = if method == Method::GET {
            None
        } else {
            // without a session: few at once, and soon all here
            let _place = if public {
                let Some(place) = PUBLIC_BODIES.take(&client) else { return too_many_connections(TOO_MANY_FROM_ADDRESS) };
                Some(place)
            } else {
                None
            };
            match read_json(req.into_body(), route.body_limit, if public { PUBLIC_BODY_TIME } else { super::body::WHOLE }).await {
                Ok(b) => b,
                Err(e) => return error_response(&state, &e, &method, &raw_path, &accept),
            }
        };
        // the body may have taken minutes: whatever ended or changed the session meanwhile counts
        let check = if method == Method::GET { None } else { check };
        let mut ctx = Ctx { state: state.clone(), method: method.clone(), raw_path: raw_path.clone(), path: p, params, query, raw_query, headers, body, user, conn, client, secure };
        let out = match route.handler {
            Handler::Blocking(f) => {
                let run = move || {
                    if let Some(c) = &check {
                        c.read()?;
                    }
                    f(&mut ctx)
                };
                match tokio::task::spawn_blocking(run).await {
                    Ok(r) => r,
                    Err(e) => Err(HttpError::internal(format!("handler failed: {e}"))),
                }
            }
            Handler::Async(f) => {
                let ok = match check {
                    Some(c) => c.read_later().await,
                    None => Ok(()),
                };
                match ok {
                    Ok(()) => f(ctx).await,
                    Err(e) => Err(e),
                }
            }
        };
        return match out {
            Ok(r) => reply_response(r, &accept),
            Err(e) => error_response(&state, &e, &method, &raw_path, &accept),
        };
    }

    // /original: this browser shows the built-in interface from now on (a cookie), whatever pack is chosen
    if p == "/original" {
        let off = query.get("off").map(String::as_str) == Some("1");
        let cookie = format!(
            "{UI_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}",
            if off { "" } else { "1" },
            if off { 0 } else { 365 * 86400 },
            if secure { "; Secure" } else { "" }
        );
        let mut r = redirect(302, "/#/settings/interface", Some(&cookie));
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return r;
    }
    let html = p.to_lowercase().ends_with(".html") || p.to_lowercase().ends_with(".htm");
    if setup_only && !public_static && p != "/login/two-factor" && (p == "/" || html || p.starts_with("/studio")) {
        let mut r = redirect(302, "/login/two-factor", None);
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return r;
    }
    if user.is_none() && !public_static {
        let pending = super::auth::parse_cookies(&cookie_header).get(&state.auth.pending_cookie_name()).cloned().filter(|t| (20..=80).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
        let to = if state.accounts.pending_user(pending.as_deref()).is_some() { "/login/code" } else { "/login" };
        let search = raw_query.as_ref().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default();
        let next = if p == "/" { String::new() } else { format!("?next={}", encode_uri_component(&format!("{p}{search}"))) };
        return redirect(302, &format!("{to}{next}"), None);
    }
    let Some(web) = router.web.clone() else { return error_json(404, "Not found", None, &accept) };
    // (the session's hash, worked out once above)
    web(WebReq { state: state.clone(), method, headers, path: p, raw_query, query, version, user, session_hash: session, secure, client }).await
}

/// The plain-HTTP side of the HTTPS port: /healthz, Let's Encrypt's check, else a redirect to HTTPS.
pub fn plain_redirect(state: &AppState, req: &Request<Body>, conn: &ConnInfo) -> Res {
    let path = &whatwg_path(req.uri().path());
    if path == "/healthz" {
        return text(200, "ok", &[]);
    }
    if let Some(r) = acme_answer(state, req.method(), path) {
        return r;
    }
    let target = clean_host(state, conn, req.headers(), req.uri().authority().map(|a| a.as_str())).unwrap_or_else(|| format!("localhost:{}", state.config.port));
    let search = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let mut r = redirect(308, &format!("https://{target}{path}{search}"), None);
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn service(state: Arc<AppState>, conn: ConnInfo, plain_only: bool) -> impl hyper::service::Service<Request<hyper::body::Incoming>, Response = Res, Error = std::convert::Infallible, Future = futures_util::future::BoxFuture<'static, Result<Res, std::convert::Infallible>>> + Clone {
    hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
        let state = state.clone();
        let conn = conn.clone();
        let fut: futures_util::future::BoxFuture<'static, Result<Res, std::convert::Infallible>> = Box::pin(async move {
            let req = req.map(Body::new);
            if plain_only {
                return Ok(plain_redirect(&state, &req, &conn));
            }
            Ok(dispatch(state, req, conn).await)
        });
        fut
    })
}

/// The HTTPS connection's builder for the protocol the TLS handshake chose (ALPN): h2 when
/// the client asked for it, else HTTP/1.1. Choosing here means hyper never waits, unbounded,
/// for the first bytes to tell the two apart. An HTTP/1.1 connection is bounded by its header
/// timeout (also between requests); an HTTP/2 one by keep-alive pings (a peer that stops
/// answering them is dropped) and the idle watchdog in `serve_tls`.
fn auto_builder(h2: bool) -> hyper_util::server::conn::auto::Builder<hyper_util::rt::TokioExecutor> {
    let mut b = hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
    b.http1().timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(Duration::from_secs(120));
    b.http2().timer(hyper_util::rt::TokioTimer::new()).keep_alive_interval(Some(Duration::from_secs(30))).keep_alive_timeout(Duration::from_secs(20));
    if h2 {
        b.http2_only()
    } else {
        b.http1_only()
    }
}

/// An HTTP/2 connection with no request open for this long is closed (gracefully: GOAWAY).
const H2_IDLE: Duration = Duration::from_secs(120);
/// After the GOAWAY, the most a connection is kept for its peer to finish.
const H2_CLOSE_GRACE: Duration = Duration::from_secs(10);
/// A connection that has sent no request this long after it opened is closed.
const FIRST_REQUEST: Duration = Duration::from_secs(15);

/// What one connection is doing: requests open (until their answer's body is done or
/// dropped) and when the last one started.
struct Activity {
    open: std::sync::atomic::AtomicUsize,
    last: std::sync::Mutex<tokio::time::Instant>,
    /// a request has started on it
    used: std::sync::atomic::AtomicBool,
}

impl Activity {
    fn new() -> Arc<Activity> {
        Arc::new(Activity { open: Default::default(), last: std::sync::Mutex::new(tokio::time::Instant::now()), used: Default::default() })
    }

    fn start(self: &Arc<Activity>) -> InFlight {
        self.used.store(true, std::sync::atomic::Ordering::SeqCst);
        self.open.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.last.lock().unwrap() = tokio::time::Instant::now();
        InFlight(self.clone())
    }

    fn used(&self) -> bool {
        self.used.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether nothing is open and nothing started for `idle`.
    fn idle_for(&self, idle: Duration) -> bool {
        self.open.load(std::sync::atomic::Ordering::SeqCst) == 0 && self.last.lock().unwrap().elapsed() >= idle
    }
}

/// One open request: counted until dropped.
struct InFlight(Arc<Activity>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        *self.0.last.lock().unwrap() = tokio::time::Instant::now();
    }
}

/// An answer's body that keeps its request counted as open until it is done or dropped
/// (a live-updates stream stays open as long as it runs).
struct TrackedBody {
    inner: Body,
    _open: InFlight,
}

impl hyper::body::Body for TrackedBody {
    type Data = bytes::Bytes;
    type Error = axum::Error;
    fn poll_frame(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Result<hyper::body::Frame<bytes::Bytes>, axum::Error>>> {
        std::pin::Pin::new(&mut self.inner).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

/// `service` with each request counted in `activity` while it is open.
fn tracked_service(state: Arc<AppState>, conn: ConnInfo, activity: Arc<Activity>) -> impl hyper::service::Service<Request<hyper::body::Incoming>, Response = Res, Error = std::convert::Infallible, Future = futures_util::future::BoxFuture<'static, Result<Res, std::convert::Infallible>>> + Clone {
    let inner = service(state, conn, false);
    hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
        use hyper::service::Service;
        let open = activity.start();
        let fut = inner.call(req);
        let fut: futures_util::future::BoxFuture<'static, Result<Res, std::convert::Infallible>> = Box::pin(async move {
            let r = fut.await?;
            Ok(r.map(|inner| Body::new(TrackedBody { inner, _open: open })))
        });
        fut
    })
}

/// Serves an HTTPS connection after its handshake (or, with TLS_MODE=off, a plain one). One
/// that sends no request within `FIRST_REQUEST` is closed (a browser opens another when it
/// needs one). An HTTP/2 one that has had no request
/// open for `H2_IDLE` is asked to close (GOAWAY), and dropped `H2_CLOSE_GRACE` later if the
/// peer has not let it go, so silent connections cannot hold the port's slots for ever.
async fn serve_tls<I>(io: I, state: Arc<AppState>, conn: ConnInfo, h2: bool, idle: Duration)
where
    I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let builder = auto_builder(h2);
    let activity = Activity::new();
    let c = builder.serve_connection(hyper_util::rt::TokioIo::new(io), tracked_service(state, conn, activity.clone()));
    let mut c = std::pin::pin!(c);
    let used = tokio::select! {
        _ = c.as_mut() => return,
        _ = tokio::time::sleep(FIRST_REQUEST) => activity.used(),
    };
    if !used {
        if h2 {
            c.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(Duration::from_secs(1), c).await;
        }
        return;
    }
    if !h2 {
        let _ = c.await;
        return;
    }
    let tick = (idle / 4).max(Duration::from_millis(10));
    loop {
        tokio::select! {
            _ = c.as_mut() => return,
            _ = tokio::time::sleep(tick) => {
                if activity.idle_for(idle) {
                    break;
                }
            }
        }
    }
    c.as_mut().graceful_shutdown();
    let _ = tokio::time::timeout(H2_CLOSE_GRACE, c).await;
}

/// Load (or make) the certificate and put it in use.
pub fn reload_tls(state: &AppState) -> Result<(), String> {
    let Some(tls) = &state.tls else { return Ok(()) };
    let m = tls.load()?;
    let cfg = serving_config(state, m)?;
    *state.tls_config.write().unwrap() = Some(cfg);
    Ok(())
}

/// The setting (Settings > Security) that serves the post-quantum certificate to
/// the clients that can check it. Off until the owner turns it on: a device that
/// trusts only the classic CA would otherwise warn in Chrome 150+.
pub const PQ_SETTING: &str = "tlsPostQuantum";

pub fn pq_on(state: &AppState) -> bool {
    matches!(state.setting(PQ_SETTING), Ok(Some(serde_json::Value::Bool(true))))
}

/// The TLS settings for this key and certificate, with the post-quantum twin only while it is on.
pub fn serving_config(state: &AppState, mut m: super::tls::Material) -> Result<std::sync::Arc<rustls::ServerConfig>, String> {
    if !pq_on(state) {
        m.pq = None;
    }
    super::tls::server_config(&m, true)
}

/// Connections open on the web port in all (more than a household's devices ever need),
/// when the open-files limit allows that many (see `web_connections`).
const WEB_CONNECTIONS: usize = 1024;
/// Connections from this machine (the container's health check) that are still taken when
/// the web port is full.
const LOOPBACK_RESERVE: usize = 8;
/// Open files kept free for everything else (the database, logs, ffmpeg's pipes, mounts).
const FD_RESERVE: usize = 256;

/// The web port's connection limit for an open-files limit of `soft`: WEB_CONNECTIONS, or
/// fewer so that every port's connections and FD_RESERVE still fit under it.
fn web_connections(soft: u64) -> usize {
    let soft = usize::try_from(soft).unwrap_or(usize::MAX);
    let others = FD_RESERVE + DEVICE_CONNECTIONS + 2 * REFUSING + LOOPBACK_RESERVE;
    soft.saturating_sub(others).clamp(64, WEB_CONNECTIONS)
}

/// The soft open-files limit asked for at start (no higher: programs started from here,
/// such as ffmpeg and mount, inherit it, and some walk every possible descriptor).
const OPEN_FILES_WANTED: u64 = 65536;

/// Raises the soft open-files limit towards the hard one, up to OPEN_FILES_WANTED (Docker
/// gives 1024 by default, fewer than the connection limits need). The soft limit after.
pub fn raise_open_files_limit() -> u64 {
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit/setrlimit only read and write the struct passed
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) } != 0 {
        return 1024;
    }
    let want = (r.rlim_max as u64).min(OPEN_FILES_WANTED) as libc::rlim_t;
    if r.rlim_cur < want {
        let next = libc::rlimit { rlim_cur: want, rlim_max: r.rlim_max };
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &next) } == 0 {
            r.rlim_cur = want;
        }
    }
    r.rlim_cur as u64
}

/// The soft open-files limit now.
fn open_files_limit() -> u64 {
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: as above
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) } != 0 {
        return 1024;
    }
    r.rlim_cur as u64
}

/// Whether an accept() error is about one connection only (taken again at once); any other
/// (out of open files or memory) is waited out.
fn accept_error_is_per_connection(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::Interrupted)
}

/// The next connection on `listener`. An accept() error never ends the port: one about a
/// single connection is passed over, any other (too many open files) is named in the log
/// once a minute and retried every 100 ms, so the server neither exits nor spins.
async fn accept_retry(listener: &tokio::net::TcpListener, log: &super::log::Scope, what: &str, warned_at: &mut Option<tokio::time::Instant>) -> (tokio::net::TcpStream, std::net::SocketAddr) {
    loop {
        match listener.accept().await {
            Ok(c) => {
                // (a small answer leaves at once: held back, it waited for the client's
                // acknowledgement of the one before it on the same connection)
                let _ = c.0.set_nodelay(true);
                return c;
            }
            Err(e) if accept_error_is_per_connection(&e) => continue,
            Err(e) => {
                if warned_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(60)) {
                    *warned_at = Some(tokio::time::Instant::now());
                    log.warn(format!("{what}: cannot take connections: {e}; retrying"));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Whether an address is this machine (an IPv4-mapped one too).
fn is_loopback(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(a) => a.is_loopback(),
        std::net::IpAddr::V6(a) => a.is_loopback() || a.to_ipv4_mapped().is_some_and(|m| m.is_loopback()),
    }
}

/// A web-port slot for a connection from `ip`: one of the port's own, else (from this
/// machine) one of the loopback reserve.
fn web_slot(slots: &Arc<tokio::sync::Semaphore>, loopback: &Arc<tokio::sync::Semaphore>, ip: std::net::IpAddr) -> Option<tokio::sync::OwnedSemaphorePermit> {
    slots.clone().try_acquire_owned().ok().or_else(|| if is_loopback(ip) { loopback.clone().try_acquire_owned().ok() } else { None })
}

/// Once more than half of the web port's connections are taken, the most one address may hold
/// (many more than a browser opens). Before that nobody is limited: behind Docker or a proxy
/// a whole household can share one address.
const WEB_PER_ADDRESS: usize = 64;

/// The web port's connections: how many in all, and how many of each address.
struct WebPlaces {
    cap: usize,
    slots: Arc<tokio::sync::Semaphore>,
    loopback: Arc<tokio::sync::Semaphore>,
    per_address: OpenByAddress,
}

impl WebPlaces {
    fn new(cap: usize) -> WebPlaces {
        WebPlaces { cap, slots: Arc::new(tokio::sync::Semaphore::new(cap)), loopback: Arc::new(tokio::sync::Semaphore::new(LOOPBACK_RESERVE)), per_address: Default::default() }
    }

    /// A place for a connection from `ip` (given back when dropped), or why there is none.
    /// `free`: no share for this address (a trusted reverse proxy carries everybody's).
    fn take(&self, ip: std::net::IpAddr, free: bool) -> Result<(tokio::sync::OwnedSemaphorePermit, AddressSlot), Refusal> {
        let Some(permit) = web_slot(&self.slots, &self.loopback, ip) else {
            return Err(Refusal { line: format!("Web port: {} connections open in all; answering 503 to {ip}", self.cap), answer: TOO_MANY_IN_ALL });
        };
        let share = WEB_PER_ADDRESS.min(self.cap / 4);
        let filling = self.slots.available_permits() < self.cap / 2;
        let limit = if filling && !free && !is_loopback(ip) { share } else { usize::MAX };
        match AddressSlot::take(&self.per_address, address_share(ip), limit) {
            Some(slot) => Ok((permit, slot)),
            None => Err(Refusal { line: format!("Web port: more than half of its {} connections are open, {share} or more of them from {ip}; answering 503 to more from there", self.cap), answer: TOO_MANY_FROM_ADDRESS }),
        }
    }
}

/// Listen on PORT: HTTPS with plain HTTP redirected, or plain HTTP only with TLS_MODE=off.
pub async fn serve(state: Arc<AppState>) -> std::io::Result<()> {
    let host = state.config.host.clone();
    let port = state.config.port;
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
    if state.tls.is_none() {
        state.log.warn(format!("Sentry Manager on http://{host}:{port} WITHOUT HTTPS (TLS_MODE=off): only use this behind a reverse proxy that does HTTPS."));
        let places = WebPlaces::new(web_connections(open_files_limit()));
        let refusing = Arc::new(tokio::sync::Semaphore::new(REFUSING));
        let warned: Arc<Warned> = Default::default();
        let mut accept_warned = None;
        loop {
            let (sock, peer) = accept_retry(&listener, &state.log, "Web port", &mut accept_warned).await;
            let place = match places.take(peer.ip(), from_trusted_proxy(Some(&peer.ip().to_string()), &state.proxy)) {
                Ok(p) => p,
                Err(why) => {
                    refused_connection(&state, &refusing, &warned, sock, peer, why, "Web port");
                    continue;
                }
            };
            let st = state.clone();
            tokio::spawn(async move {
                let _place = place;
                let conn = ConnInfo { peer: Some(peer), encrypted: false, device: false };
                serve_tls(sock, st, conn, false, H2_IDLE).await;
            });
        }
    }
    reload_tls(&state).map_err(std::io::Error::other)?;
    // renew before it expires (checked daily); Let's Encrypt says when it changed
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_secs(24 * 3600));
            t.tick().await;
            loop {
                t.tick().await;
                let s2 = st.clone();
                let r = tokio::task::spawn_blocking(move || reload_tls(&s2)).await;
                if let Ok(Err(e)) = r {
                    st.log.warn(format!("HTTPS certificate check failed: {e}"));
                }
            }
        });
        if let Some(super::tls::TlsSource::Local(m)) = &state.tls {
            if let Some(a) = &m.acme {
                let st = state.clone();
                a.start(
                    Arc::new(move |changed| {
                        if changed {
                            let s2 = st.clone();
                            tokio::task::spawn_blocking(move || {
                                if let Err(e) = reload_tls(&s2) {
                                    s2.log.warn(format!("HTTPS certificate check failed: {e}"));
                                }
                            });
                        }
                    }),
                    3000,
                );
            }
        }
    }
    state.log.info(format!("Sentry Manager on https://{host}:{port} (lean)"));
    let places = WebPlaces::new(web_connections(open_files_limit()));
    // past it, a connection is answered 503 too_many_connections (a CAN upload can arrive here)
    let refusing = Arc::new(tokio::sync::Semaphore::new(REFUSING));
    let warned: Arc<Warned> = Default::default();
    let mut accept_warned = None;
    loop {
        let (sock, peer) = accept_retry(&listener, &state.log, "Web port", &mut accept_warned).await;
        let place = match places.take(peer.ip(), from_trusted_proxy(Some(&peer.ip().to_string()), &state.proxy)) {
            Ok(p) => p,
            Err(why) => {
                refused_connection(&state, &refusing, &warned, sock, peer, why, "Web port");
                continue;
            }
        };
        let st = state.clone();
        tokio::spawn(async move {
            let _place = place;
            let mut first = [0u8; 1];
            match tokio::time::timeout(Duration::from_secs(15), sock.peek(&mut first)).await {
                Ok(Ok(1)) => {}
                _ => return,
            }
            if first[0] == 0x16 {
                let Some(cfg) = st.tls_config.read().unwrap().clone() else { return };
                let Ok(Ok(tls)) = tokio::time::timeout(Duration::from_secs(15), tokio_rustls::TlsAcceptor::from(cfg).accept(sock)).await else { return };
                let conn = ConnInfo { peer: Some(peer), encrypted: true, device: false };
                let h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2".as_slice());
                serve_tls(tls, st, conn, h2, H2_IDLE).await;
            } else {
                let conn = ConnInfo { peer: Some(peer), encrypted: false, device: false };
                let mut b = hyper::server::conn::http1::Builder::new();
                b.timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(Duration::from_secs(20));
                let _ = b.serve_connection(hyper_util::rt::TokioIo::new(sock), service(st, conn, true)).await;
            }
        });
    }
}

// ---- the device port (CAN_PORT): only /api/can/logs…, while CAN uploads are on

/// Whether the device port should listen (the `can` setting's `enabled`).
pub fn device_port_wanted(state: &AppState) -> Result<bool, super::db::DbError> {
    Ok(state.db.get("can")?.is_some_and(|c| super::accounts::truthy(&c["enabled"])))
}

async fn device_request(state: Arc<AppState>, req: Request<Body>, conn: ConnInfo) -> Res {
    let p = req.uri().path().to_string();
    let accept = hval(req.headers(), "accept-encoding");
    if p == "/api/can/logs" || p.starts_with("/api/can/logs/") {
        if let Some(f) = state.router().raw_for(&p) {
            let client = client_address(conn.peer_ip().as_deref(), req.headers(), &state.proxy);
            let secure = is_secure(&state, &conn, req.headers());
            return f(RawReq { state: state.clone(), req, conn, client, secure }).await;
        }
    }
    let mut r = error_json(404, "Not found", None, &accept);
    security_headers(r.headers_mut(), &p);
    r
}

/// Connections one address may hold open on the device port for requests without a valid
/// CAN Bridge token (the 7th on is only served with one).
const PER_ADDRESS: usize = 6;
/// Connections one address may hold open on the device port when its requests carry a valid
/// CAN Bridge token (a bridge on LTE sends many uploads at once from one address).
pub const PER_ADDRESS_WITH_TOKEN: usize = 32;
/// Connections open on the device port in all.
const DEVICE_CONNECTIONS: usize = 256;
/// Connections on one port that are kept only to answer 503 (past a limit), in all; past
/// this many more are closed without an answer.
const REFUSING: usize = 64;
/// The most of a refused request's body that is read (and dropped) before it is answered:
/// the largest CAN upload request (16 MiB piece and 1 MiB to spare).
const REFUSED_BODY: usize = 17 * 1024 * 1024;

const TOO_MANY_FROM_ADDRESS: &str = "Too many connections from this address; try again in a few seconds.";
const TOO_MANY_IN_ALL: &str = "Too many connections to this server; try again in a few seconds.";

/// 503 too_many_connections with Retry-After: 5, the last answer on its connection.
fn too_many_connections(msg: &str) -> Res {
    let mut r = error_json(503, msg, Some("too_many_connections"), "");
    r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    super::body::close_after(&mut r);
    r
}

/// Reads a refused request's body and drops it (up to REFUSED_BODY, a minute at most, ended
/// by 10 s without a byte), so a client still sending is not reset before it reads the 503.
async fn drop_body(mut body: Body) {
    use http_body_util::BodyExt;
    let end = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut n = 0usize;
    while n <= REFUSED_BODY {
        let by = end.min(tokio::time::Instant::now() + Duration::from_secs(10));
        match tokio::time::timeout_at(by, body.frame()).await {
            Ok(Some(Ok(f))) => n += f.data_ref().map_or(0, |d| d.len()),
            _ => break,
        }
    }
}

/// When each address was last named in the log for being refused (once a minute at most).
#[derive(Default)]
struct Warned(std::sync::Mutex<HashMap<std::net::IpAddr, tokio::time::Instant>>);

impl Warned {
    /// Whether `ip` may be named in the log now (then not again for a minute).
    fn once(&self, ip: std::net::IpAddr) -> bool {
        let now = tokio::time::Instant::now();
        let mut m = self.0.lock().unwrap();
        m.retain(|_, at| now.duration_since(*at) < Duration::from_secs(60));
        if m.contains_key(&ip) {
            return false;
        }
        m.insert(ip, now);
        true
    }
}

/// Why a request is answered 503: the line for the log and the answer's sentence.
#[derive(Clone)]
struct Refusal {
    line: String,
    answer: &'static str,
}

/// A refused request: its body read and dropped, the log line (once a minute per address),
/// then 503 too_many_connections. A request with `Expect: 100-continue` is answered without
/// reading its body: hyper then sends no 100 Continue and closes the connection after the
/// 503, so the client never sends the body (reading it would ask for all of it first).
async fn refuse(state: &AppState, warned: &Warned, ip: std::net::IpAddr, why: &Refusal, req: Request<Body>) -> Res {
    if !super::body::expects_continue(req.headers()) {
        drop_body(req.into_body()).await;
    }
    if warned.once(ip) {
        state.log.warn(why.line.clone());
    }
    too_many_connections(why.answer)
}

/// The TLS settings with HTTP/1.1 only (an answer's Connection: close then ends the connection).
fn http1_tls(state: &AppState) -> Option<Arc<rustls::ServerConfig>> {
    state.tls_config.read().unwrap().clone().map(|c| {
        let mut c = (*c).clone();
        c.alpn_protocols = vec![b"http/1.1".to_vec()];
        Arc::new(c)
    })
}

/// A connection taken past a connection limit: the TLS handshake (when it starts one) as for
/// any other, then each request on it answered 503 too_many_connections and the connection
/// closed. It holds a `REFUSING` permit, not one of the port's own.
fn serve_refused(state: Arc<AppState>, sock: tokio::net::TcpStream, peer: std::net::SocketAddr, why: Refusal, warned: Arc<Warned>, permit: tokio::sync::OwnedSemaphorePermit) {
    tokio::spawn(async move {
        let _permit = permit;
        let mut first = [0u8; 1];
        if !matches!(tokio::time::timeout(Duration::from_secs(15), sock.peek(&mut first)).await, Ok(Ok(1))) {
            return;
        }
        let svc = {
            let st = state.clone();
            hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                let (st, warned, why) = (st.clone(), warned.clone(), why.clone());
                async move { Ok::<_, std::convert::Infallible>(refuse(&st, &warned, peer.ip(), &why, req.map(Body::new)).await) }
            })
        };
        let mut b = hyper::server::conn::http1::Builder::new();
        b.timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(Duration::from_secs(20));
        if first[0] == 0x16 {
            let Some(cfg) = http1_tls(&state) else { return };
            if let Ok(Ok(tls)) = tokio::time::timeout(Duration::from_secs(15), tokio_rustls::TlsAcceptor::from(cfg).accept(sock)).await {
                let _ = b.serve_connection(hyper_util::rt::TokioIo::new(tls), svc).await;
            }
        } else {
            let _ = b.serve_connection(hyper_util::rt::TokioIo::new(sock), svc).await;
        }
    });
}

/// A connection past a limit: answered 503 while fewer than `REFUSING` such are open, else
/// closed without an answer (both named in the log once a minute per address).
fn refused_connection(state: &Arc<AppState>, refusing: &Arc<tokio::sync::Semaphore>, warned: &Arc<Warned>, sock: tokio::net::TcpStream, peer: std::net::SocketAddr, why: Refusal, port: &str) {
    match refusing.clone().try_acquire_owned() {
        Ok(p) => serve_refused(state.clone(), sock, peer, why, warned.clone(), p),
        Err(_) => {
            if warned.once(peer.ip()) {
                state.log.warn(format!("{port}: {REFUSING} refused connections already waiting for their 503; closing {}'s without an answer", peer.ip()));
            }
            drop(sock);
        }
    }
}

/// What each address holds open.
type OpenByAddress = Arc<std::sync::Mutex<HashMap<std::net::IpAddr, usize>>>;

/// The address a share is counted for: an IPv4-mapped one as IPv4, an IPv6 one as its /64 (one
/// home has at least that many).
fn address_share(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(m) => m.into(),
            None => std::net::Ipv6Addr::from((u128::from(a) >> 64) << 64).into(),
        },
        v4 => v4,
    }
}

/// How long the body of a request without a session (sign-in, its code, the first account) may take.
const PUBLIC_BODY_TIME: Duration = Duration::from_secs(15);

/// Bodies of requests without a session being read now, so that unfinished ones cannot use up
/// the memory: so many in all (of http::PUBLIC_BODY_LIMIT each) and of one address.
struct PublicBodies {
    all: Arc<tokio::sync::Semaphore>,
    per_address: OpenByAddress,
}

impl PublicBodies {
    const ALL: usize = 512;
    const PER_ADDRESS: usize = 32;

    fn new() -> PublicBodies {
        PublicBodies { all: Arc::new(tokio::sync::Semaphore::new(Self::ALL)), per_address: Default::default() }
    }

    fn take(&self, client: &str) -> Option<(tokio::sync::OwnedSemaphorePermit, AddressSlot)> {
        let ip = client.parse().unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
        let slot = AddressSlot::take(&self.per_address, address_share(ip), Self::PER_ADDRESS)?;
        Some((self.all.clone().try_acquire_owned().ok()?, slot))
    }
}

static PUBLIC_BODIES: std::sync::LazyLock<PublicBodies> = std::sync::LazyLock::new(PublicBodies::new);

/// One of the things an address holds open (a connection, a body being read): given back when
/// dropped, however it ended (index.js: on the socket's 'close').
struct AddressSlot {
    open: OpenByAddress,
    ip: std::net::IpAddr,
    /// which of the address's open connections this one was when it was taken (1 = the first)
    nth: usize,
}

impl AddressSlot {
    /// None when the address already holds `limit` (at least 1).
    fn take(open: &OpenByAddress, ip: std::net::IpAddr, limit: usize) -> Option<AddressSlot> {
        let mut m = open.lock().unwrap();
        let n = m.entry(ip).or_insert(0);
        if *n >= limit {
            return None;
        }
        *n += 1;
        Some(AddressSlot { open: open.clone(), ip, nth: *n })
    }
}

impl Drop for AddressSlot {
    fn drop(&mut self) {
        let mut m = self.open.lock().unwrap();
        if let Some(n) = m.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.ip);
            }
        }
    }
}

async fn device_listen(state: Arc<AppState>) {
    let (host, port) = (state.config.host.clone(), state.config.can_port);
    let listener = match tokio::net::TcpListener::bind((host.as_str(), port)).await {
        Ok(l) => l,
        Err(e) => {
            state.log.warn(format!("Device port: {e}"));
            return;
        }
    };
    let scheme = if state.tls.is_some() { "https" } else { "http" };
    state.log.info(format!("Device port on {scheme}://{host}:{port} (CAN Bridge uploads at /api/can/logs)"));
    device_serve(state, listener).await
}

/// Whether a request's headers carry a valid CAN Bridge token (the CAN area's check).
async fn has_can_token(state: &AppState, h: HeaderMap) -> bool {
    let Some(f) = state.hooks.can_token_valid.get() else { return false };
    tokio::task::spawn_blocking(move || f(&h)).await.unwrap_or(false)
}

async fn device_serve(state: Arc<AppState>, listener: tokio::net::TcpListener) {
    let slots = Arc::new(tokio::sync::Semaphore::new(DEVICE_CONNECTIONS));
    let refusing = Arc::new(tokio::sync::Semaphore::new(REFUSING));
    let per_address: OpenByAddress = Default::default();
    let warned: Arc<Warned> = Default::default();
    let mut accept_warned = None;
    loop {
        let (sock, peer) = accept_retry(&listener, &state.log, "Device port", &mut accept_warned).await;
        let ip = peer.ip();
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            let why = Refusal { line: format!("Device port: {DEVICE_CONNECTIONS} connections open in all; answering 503 to {ip}"), answer: TOO_MANY_IN_ALL };
            refused_connection(&state, &refusing, &warned, sock, peer, why, "Device port");
            continue;
        };
        let Some(slot) = AddressSlot::take(&per_address, ip, PER_ADDRESS_WITH_TOKEN) else {
            drop(permit);
            let why = Refusal { line: format!("Device port: {ip} already has {PER_ADDRESS_WITH_TOKEN} connections open; answering 503 to more"), answer: TOO_MANY_FROM_ADDRESS };
            refused_connection(&state, &refusing, &warned, sock, peer, why, "Device port");
            continue;
        };
        // past the address's first 6, each request is served only with a valid token
        let token_only = slot.nth > PER_ADDRESS;
        let st = state.clone();
        let warned = warned.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _slot = slot;
            let why = Refusal { line: format!("Device port: {ip} already has {PER_ADDRESS} connections open; answering 503 to a request without a valid CAN Bridge token"), answer: TOO_MANY_FROM_ADDRESS };
            let svc = {
                let st = st.clone();
                move |encrypted: bool| {
                    let (st, warned, why) = (st.clone(), warned.clone(), why.clone());
                    hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                        let (st, warned, why) = (st.clone(), warned.clone(), why.clone());
                        async move {
                            let req = req.map(Body::new);
                            if token_only && !has_can_token(&st, req.headers().clone()).await {
                                return Ok::<_, std::convert::Infallible>(refuse(&st, &warned, ip, &why, req).await);
                            }
                            Ok(device_request(st, req, ConnInfo { peer: Some(peer), encrypted, device: true }).await)
                        }
                    })
                }
            };
            // (header_read_timeout also bounds a connection idle between requests: hyper starts
            // it when it waits for the next request's first line)
            let mut b = hyper::server::conn::http1::Builder::new();
            b.timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(Duration::from_secs(20));
            // a connection that has not sent a request within 15 s is closed
            let mut first = [0u8; 1];
            if !matches!(tokio::time::timeout(Duration::from_secs(15), sock.peek(&mut first)).await, Ok(Ok(1))) {
            } else if st.tls.is_some() {
                if let Some(cfg) = http1_tls(&st) {
                    if let Ok(Ok(tls)) = tokio::time::timeout(Duration::from_secs(15), tokio_rustls::TlsAcceptor::from(cfg).accept(sock)).await {
                        let _ = b.serve_connection(hyper_util::rt::TokioIo::new(tls), svc(true)).await;
                    }
                }
            } else {
                let _ = b.serve_connection(hyper_util::rt::TokioIo::new(sock), svc(false)).await;
            }
        });
    }
}

/// Open or close the device port to match the setting (call after changing `can.enabled`).
pub fn sync_device_port(state: &Arc<AppState>) {
    let wanted = match device_port_wanted(state) {
        Ok(w) => w,
        Err(e) => {
            // (whether CAN uploads are on is not known: the port stays as it is)
            state.log.warn(format!("Device port left as it is: {e}"));
            return;
        }
    };
    let mut h = state.device_port.lock().unwrap();
    if wanted && h.as_ref().is_none_or(|j| j.is_finished()) {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            *h = Some(rt.spawn(device_listen(state.clone())));
        }
    } else if !wanted {
        if let Some(j) = h.take() {
            j.abort();
            state.log.info("Device port closed (CAN uploads are off)");
        }
    }
}

/// index.js shutdown(signal): every live stream ends, the areas' shutdown work runs, the process exits 0.
pub fn shutdown(state: &AppState, why: &str) {
    static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STOPPING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    state.log.info(format!("{why}: shutting down"));
    state.hub.close_all();
    let work: Vec<_> = std::mem::take(&mut *state.hooks.on_shutdown.lock().unwrap());
    let failed = run_shutdown_work(work);
    if failed > 0 {
        state.log.warn(format!("{failed} part(s) of the shutdown work failed"));
    }
    state.log.info("Stopped cleanly");
    std::process::exit(0);
}

/// The areas' shutdown work, on a thread of its own: shutdown is called from async tasks (the
/// signal task, the supervisor link) whose worker threads may not block on the runtime, and
/// some of the work does (the supervisor mounter's unmount and forget). The thread still sees
/// the runtime, so work that spawns onto it keeps working. One piece that panics does not stop
/// the rest, nor the exit. Answers how many pieces failed.
fn run_shutdown_work(work: Vec<Box<dyn FnOnce() + Send>>) -> usize {
    let rt = tokio::runtime::Handle::try_current().ok();
    let t = std::thread::spawn(move || {
        let _in_rt = rt.as_ref().map(|h| h.enter());
        work.into_iter().map(|f| std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err()).filter(|e| *e).count()
    });
    t.join().unwrap_or(1)
}

/// The router every request goes through (set once, before listening).
pub fn install(state: &Arc<AppState>, router: Router) {
    let _ = state.router.set(Arc::new(router));
}

pub fn not_found_status() -> axum::http::StatusCode {
    status(404)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shutdown runs on an async worker; work that blocks on the runtime (the supervisor
    // mounter's forget) must not panic there, and a piece that panics must not stop the rest.
    #[test]
    fn shutdown_work_may_block_on_the_runtime() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let h = rt.handle().clone();
        let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let d = done.clone();
        let failed = rt.block_on(async move {
            tokio::spawn(async move {
                let d1 = d.clone();
                let work: Vec<Box<dyn FnOnce() + Send>> = vec![
                    Box::new(move || {
                        h.block_on(async { tokio::task::yield_now().await });
                        d1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }),
                    Box::new(|| panic!("one piece fails")),
                    Box::new(move || {
                        let _ = tokio::runtime::Handle::current();
                        d.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }),
                ];
                run_shutdown_work(work)
            })
            .await
            .unwrap()
        });
        assert_eq!(failed, 1);
        assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn paths_as_whatwg_url() {
        // values from new URL(p, 'http://localhost').pathname
        for (p, want) in [("/web/%2e%2e/x", "/x"), ("/a/.", "/a/"), ("/a/..", "/"), ("/..", "/"), ("/a\\b", "/a/b"), ("/a/%2E/b", "/a/b"), ("/a//b/../c", "/a//c"), ("/", "/"), ("/x", "/x")] {
            assert_eq!(whatwg_path(p), want, "{p}");
        }
    }

    #[tokio::test]
    async fn a_connection_taken_sends_small_answers_at_once() {
        let log = super::super::log::Logger::with("info", 100, true, None, 1).scope("web");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut warned = None;
        let (client, (sock, _)) = tokio::join!(TcpStream::connect(addr), accept_retry(&listener, &log, "Web port", &mut warned));
        client.unwrap();
        assert!(sock.nodelay().unwrap());
    }

    // ---- the device port: a CAN Bridge that went away mid-upload (Wi-Fi or power lost)

    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::time::Instant;

    /// A device port of its own (HTTPS off) on a free port, whose /api/can/logs reads the body
    /// as the CAN upload does and answers how much arrived, and whose /api/can/logs/long
    /// answers a byte a minute for 15 minutes. Its address, the warnings logged, the folder.
    async fn device_port(name: &str) -> (std::net::SocketAddr, Arc<Mutex<Vec<String>>>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("lean-device-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let env = [("DATA_PATH", dir.to_string_lossy().into_owned()), ("TLS_MODE", "off".into())];
        let config = crate::core::Config::from_map(env.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let logger = super::super::log::Logger::with("info", 100, true, None, 1);
        // (only the device port's warnings: a new server also says how to make its account)
        let warnings: Arc<Mutex<Vec<String>>> = Default::default();
        let w = warnings.clone();
        logger.on_line(move |e| {
            if e.level == "warn" && e.message.starts_with("Device port") {
                w.lock().unwrap().push(e.message.clone());
            }
        });
        let st = AppState::open_with(config, logger).unwrap();
        let mut r = Router::new();
        r.raw("/api/can/logs", |q: RawReq| {
            Box::pin(async move {
                match super::super::body::collect(q.req.into_body(), 1024).await {
                    Ok(b) => text(200, &format!("got {}", b.len()), &[]),
                    Err(super::super::body::BodyError::TimedOut) => super::super::body::timed_out(""),
                    Err(e) => text(500, &format!("{e:?}"), &[]),
                }
            })
        });
        r.raw("/api/can/logs/long", |_q: RawReq| {
            Box::pin(async move {
                let s = futures_util::stream::unfold(0, |i| async move {
                    if i == 15 {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    Some((Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"x")), i + 1))
                });
                Response::builder().status(200).body(Body::from_stream(s)).unwrap()
            })
        });
        install(&st, r);
        // the one valid CAN Bridge token here: "good"
        st.hooks.can_token_valid.set(Arc::new(|h: &HeaderMap| h.get(header::AUTHORIZATION).is_some_and(|v| v == "Bearer good")));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(device_serve(st, listener));
        (addr, warnings, dir)
    }

    /// An upload whose body (of `length` bytes) starts with `sent` and then stops.
    async fn upload(addr: std::net::SocketAddr, length: usize, sent: &[u8]) -> TcpStream {
        upload_from([127, 0, 0, 1], addr, length, sent, None).await
    }

    /// The same from the address `from` (127.0.0.x), with `Authorization: Bearer <token>`.
    async fn upload_from(from: [u8; 4], addr: std::net::SocketAddr, length: usize, sent: &[u8], token: Option<&str>) -> TcpStream {
        let sock = tokio::net::TcpSocket::new_v4().unwrap();
        sock.bind((std::net::Ipv4Addr::from(from), 0).into()).unwrap();
        let mut s = sock.connect(addr).await.unwrap();
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        s.write_all(format!("POST /api/can/logs HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: {length}\r\n\r\n").as_bytes()).await.unwrap();
        s.write_all(sent).await.unwrap();
        s
    }

    /// Whether an answer is the 503 too_many_connections with Retry-After: 5, closing.
    fn too_many(a: &str) -> bool {
        let l = a.to_ascii_lowercase();
        a.starts_with("HTTP/1.1 503") && l.contains("\r\nretry-after: 5\r\n") && l.contains("\r\nconnection: close\r\n") && l.contains("content-type: application/json") && a.contains(r#""code":"too_many_connections""#) && a.contains(r#""error":"Too many connections"#)
    }

    /// Everything the server sends until it closes the connection (or nothing in an hour).
    async fn answer(s: &mut TcpStream) -> String {
        let mut got = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3600), s.read_to_end(&mut got)).await;
        String::from_utf8_lossy(&got).into_owned()
    }

    #[tokio::test(start_paused = true)]
    async fn a_bridge_whose_uploads_stalled_is_answered_again() {
        let (addr, _, dir) = device_port("stalled").await;
        let mut stalled = Vec::new();
        for _ in 0..6 {
            stalled.push(upload(addr, 100, b"part").await);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        // the seventh (no token) is answered 503 while the six are open
        let mut seventh = upload(addr, 2, b"ok").await;
        let a = answer(&mut seventh).await;
        assert!(too_many(&a), "refused: {a:?}");
        // the six end (408) once they have sent nothing for 2 minutes: their connections close
        for s in &mut stalled {
            let a = answer(s).await;
            assert!(a.starts_with("HTTP/1.1 408"), "{a}");
        }
        let mut next = upload(addr, 2, b"ok").await;
        let a = answer(&mut next).await;
        assert!(a.starts_with("HTTP/1.1 200") && a.ends_with("got 2"), "a new upload is answered: {a:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_that_sends_nothing_for_2_minutes_gets_408_and_the_connection_closes() {
        let (addr, _, dir) = device_port("silent").await;
        let mut s = upload(addr, 100, b"part").await;
        let began = Instant::now();
        let a = answer(&mut s).await;
        let took = began.elapsed();
        assert!(a.starts_with("HTTP/1.1 408"), "{a:?}");
        assert!(a.to_ascii_lowercase().contains("connection: close"), "{a}");
        assert!((Duration::from_secs(120)..Duration::from_secs(121)).contains(&took), "{took:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_but_steady_body_is_received_and_one_past_10_minutes_is_not() {
        let (addr, _, dir) = device_port("steady").await;
        // a byte a minute, 9 bytes: answered once it is all there
        let mut s = upload(addr, 9, b"").await;
        let began = Instant::now();
        for _ in 0..9 {
            tokio::time::sleep(Duration::from_secs(60)).await;
            s.write_all(b"x").await.unwrap();
        }
        let mut head = [0u8; 12];
        s.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 200", "after {:?}", began.elapsed());
        // a byte a minute, 20 bytes: 408 at 10 minutes
        let mut s = upload(addr, 20, b"").await;
        let began = Instant::now();
        let writer = tokio::spawn(async move {
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_secs(60)).await;
                if s.write_all(b"x").await.is_err() {
                    break;
                }
            }
            s
        });
        let mut s = writer.await.unwrap();
        let a = answer(&mut s).await;
        assert!(a.starts_with("HTTP/1.1 408"), "{a:?}");
        assert!(began.elapsed() >= Duration::from_secs(600), "{:?}", began.elapsed());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_answer_is_not_cut_off() {
        let (addr, _, dir) = device_port("long").await;
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /api/can/logs/long HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let began = Instant::now();
        let a = answer(&mut s).await;
        assert!(a.starts_with("HTTP/1.1 200"), "{a:?}");
        // (chunked: 15 chunks of "x", then the last chunk)
        assert_eq!(a.matches("1\r\nx\r\n").count(), 15, "{a:?}");
        assert!(a.ends_with("\r\n0\r\n\r\n"), "{a:?}");
        assert!(began.elapsed() >= Duration::from_secs(900), "{:?}", began.elapsed());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_connection_is_closed() {
        let (addr, _, dir) = device_port("idle").await;
        // after an answer, kept alive: closed when no next request starts within 20 s
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /nothing HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let began = Instant::now();
        let a = answer(&mut s).await;
        assert!(a.starts_with("HTTP/1.1 404"), "{a:?}");
        assert!(began.elapsed() <= Duration::from_secs(21), "{:?}", began.elapsed());
        // nothing sent at all: closed after 15 s
        let mut s = TcpStream::connect(addr).await.unwrap();
        let began = Instant::now();
        assert_eq!(answer(&mut s).await, "");
        assert!(began.elapsed() <= Duration::from_secs(16), "{:?}", began.elapsed());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(start_paused = true)]
    async fn a_7th_connection_without_a_token_gets_503_with_retry_after() {
        let (addr, _, dir) = device_port("seventh").await;
        let mut held = Vec::new();
        for _ in 0..6 {
            held.push(upload(addr, 100, b"part").await);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let began = Instant::now();
        let mut s = upload(addr, 2, b"ok").await;
        let a = answer(&mut s).await;
        assert!(too_many(&a), "{a:?}");
        assert!(began.elapsed() < Duration::from_secs(1), "answered at once: {:?}", began.elapsed());
        // a wrong token is no better
        let mut s = upload_from([127, 0, 0, 1], addr, 2, b"ok", Some("bad")).await;
        let a = answer(&mut s).await;
        assert!(too_many(&a), "{a:?}");
        // a request on it that has not sent its whole body yet is answered once it stops
        let mut s = upload(addr, 100, b"part").await;
        let a = answer(&mut s).await;
        assert!(too_many(&a), "{a:?}");
        drop(held);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(start_paused = true)]
    async fn with_a_valid_token_an_address_may_hold_32_connections() {
        let (addr, warnings, dir) = device_port("token32").await;
        let me = [127, 0, 0, 1];
        let mut held = Vec::new();
        for _ in 0..6 {
            held.push(upload(addr, 100, b"part").await);
        }
        // connections 7 to 32, each with the token: served (408 after 2 minutes, not a 503)
        for _ in 6..32 {
            held.push(upload_from(me, addr, 100, b"part", Some("good")).await);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        // the 33rd is answered 503, token or not
        let mut s = upload_from(me, addr, 2, b"ok", Some("good")).await;
        let a = answer(&mut s).await;
        assert!(too_many(&a), "{a:?}");
        assert_eq!(*warnings.lock().unwrap(), vec!["Device port: 127.0.0.1 already has 32 connections open; answering 503 to more".to_string()]);
        let began = Instant::now();
        for s in &mut held {
            let a = answer(s).await;
            assert!(a.starts_with("HTTP/1.1 408"), "{a}");
        }
        assert!(began.elapsed() >= Duration::from_secs(110), "{:?}", began.elapsed());
        // every slot was given back: 6 without a token and 26 with one are served again
        let mut again = Vec::new();
        for i in 0..32 {
            again.push(upload_from(me, addr, 2, b"ok", (i >= 6).then_some("good")).await);
        }
        for s in &mut again {
            let a = answer(s).await;
            assert!(a.starts_with("HTTP/1.1 200") && a.ends_with("got 2"), "{a:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(start_paused = true)]
    async fn past_256_connections_in_all_the_next_gets_503() {
        let (addr, warnings, dir) = device_port("all").await;
        let mut held = Vec::new();
        for host in 2..10u8 {
            for _ in 0..32 {
                held.push(upload_from([127, 0, 0, host], addr, 100, b"part", Some("good")).await);
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut s = upload_from([127, 0, 0, 20], addr, 2, b"ok", Some("good")).await;
        let a = answer(&mut s).await;
        assert!(too_many(&a), "{a:?}");
        assert_eq!(*warnings.lock().unwrap(), vec!["Device port: 256 connections open in all; answering 503 to 127.0.0.20".to_string()]);
        drop(held);
        // (the test's clock does not wait for the real sockets: asked until their end has been seen)
        let mut a = String::new();
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(10));
            tokio::time::sleep(Duration::from_secs(1)).await;
            let mut s = upload_from([127, 0, 0, 20], addr, 2, b"ok", None).await;
            a = answer(&mut s).await;
            if !too_many(&a) {
                break;
            }
        }
        assert!(a.starts_with("HTTP/1.1 200"), "slots given back: {a:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_address_is_logged_once_a_minute() {
        let (addr, warnings, dir) = device_port("refused").await;
        let mut held = Vec::new();
        for _ in 0..6 {
            held.push(upload(addr, 100, b"part").await);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let refused = |n: usize| async move {
            for _ in 0..n {
                let mut s = upload(addr, 2, b"ok").await;
                let a = answer(&mut s).await;
                assert!(too_many(&a), "{a:?}");
            }
        };
        refused(3).await;
        let want = "Device port: 127.0.0.1 already has 6 connections open; answering 503 to a request without a valid CAN Bridge token";
        assert_eq!(*warnings.lock().unwrap(), vec![want.to_string()]);
        tokio::time::sleep(Duration::from_secs(61)).await;
        refused(2).await;
        assert_eq!(*warnings.lock().unwrap(), vec![want.to_string(), want.to_string()]);
        // another address is named on its own
        let mut s = upload_from([127, 0, 0, 3], addr, 2, b"ok", None).await;
        assert!(answer(&mut s).await.starts_with("HTTP/1.1 200"));
        drop(held);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An upload from `from` that sends `Expect: 100-continue` and holds its body back.
    async fn expecting(from: [u8; 4], addr: std::net::SocketAddr, length: usize, token: Option<&str>) -> TcpStream {
        let sock = tokio::net::TcpSocket::new_v4().unwrap();
        sock.bind((std::net::Ipv4Addr::from(from), 0).into()).unwrap();
        let mut s = sock.connect(addr).await.unwrap();
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        s.write_all(format!("POST /api/can/logs HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: {length}\r\nExpect: 100-continue\r\n\r\n").as_bytes()).await.unwrap();
        s
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_upload_that_expects_100_continue_gets_its_503_before_its_body() {
        let (addr, _, dir) = device_port("expect").await;
        let me = [127, 0, 0, 1];
        let mut held = Vec::new();
        for _ in 0..6 {
            held.push(upload(addr, 100, b"part").await);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        // the 7th without a token: 503 at once, no 100 Continue, the body never asked for
        let began = Instant::now();
        let mut s = expecting(me, addr, 8 * 1024 * 1024, None).await;
        let a = answer(&mut s).await;
        assert!(too_many(&a) && !a.contains("100 Continue"), "{a:?}");
        assert!(began.elapsed() < Duration::from_secs(1), "answered at once: {:?}", began.elapsed());
        // the 33rd, token or not (a connection kept only to answer 503)
        for _ in 6..32 {
            held.push(upload_from(me, addr, 100, b"part", Some("good")).await);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let began = Instant::now();
        let mut s = expecting(me, addr, 8 * 1024 * 1024, Some("good")).await;
        let a = answer(&mut s).await;
        assert!(too_many(&a) && !a.contains("100 Continue"), "{a:?}");
        assert!(began.elapsed() < Duration::from_secs(1), "answered at once: {:?}", began.elapsed());
        // a served one still gets 100 Continue, then sends its body
        let mut s = expecting([127, 0, 0, 3], addr, 2, None).await;
        let mut head = [0u8; 25];
        s.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 100 Continue\r\n\r\n");
        s.write_all(b"ok").await.unwrap();
        let mut ok = [0u8; 12];
        s.read_exact(&mut ok).await.unwrap();
        assert_eq!(&ok, b"HTTP/1.1 200");
        drop(held);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn versioned_paths() {
        assert_eq!(unversion("/v/abc123/web/app.js".into()), ("/web/app.js".into(), Some("abc123".into())));
        assert_eq!(unversion("/v/abc/api/jobs".into()), ("/v/abc/api/jobs".into(), None));
        assert_eq!(unversion("/v/assets/x.png".into()), ("/assets/x.png".into(), None));
    }

    // ---- the web port under load: open-files limit, accept errors, idle HTTP/2

    #[test]
    fn web_connections_fit_under_the_open_files_limit() {
        assert_eq!(web_connections(65536), WEB_CONNECTIONS);
        let n = web_connections(1024);
        assert!(n + DEVICE_CONNECTIONS + 2 * REFUSING + LOOPBACK_RESERVE + FD_RESERVE <= 1024, "{n}");
        assert!(n >= 64);
        assert_eq!(web_connections(10), 64);
    }

    #[test]
    fn only_per_connection_accept_errors_are_passed_over_at_once() {
        use std::io::{Error, ErrorKind};
        assert!(accept_error_is_per_connection(&Error::from(ErrorKind::ConnectionAborted)));
        assert!(accept_error_is_per_connection(&Error::from(ErrorKind::Interrupted)));
        // EMFILE, ENFILE, ENOBUFS: waited out, never the end of the port
        assert!(!accept_error_is_per_connection(&Error::from_raw_os_error(libc::EMFILE)));
        assert!(!accept_error_is_per_connection(&Error::from_raw_os_error(libc::ENFILE)));
        assert!(!accept_error_is_per_connection(&Error::from_raw_os_error(libc::ENOBUFS)));
    }

    #[test]
    fn the_loopback_reserve_is_only_for_this_machine() {
        let slots = Arc::new(tokio::sync::Semaphore::new(0));
        let loopback = Arc::new(tokio::sync::Semaphore::new(1));
        assert!(web_slot(&slots, &loopback, "203.0.113.5".parse().unwrap()).is_none());
        assert!(is_loopback("::ffff:127.0.0.1".parse().unwrap()));
        let p = web_slot(&slots, &loopback, "127.0.0.1".parse().unwrap());
        assert!(p.is_some());
        assert!(web_slot(&slots, &loopback, "::1".parse().unwrap()).is_none(), "reserve used up");
    }

    #[test]
    fn raising_the_open_files_limit_never_lowers_it() {
        let before = open_files_limit();
        let after = raise_open_files_limit();
        assert!(after >= before.min(OPEN_FILES_WANTED));
        assert_eq!(after, open_files_limit());
    }

    fn bare_state(name: &str) -> Arc<AppState> {
        let dir = std::env::temp_dir().join(format!("lean-web-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let env = [("DATA_PATH", dir.to_string_lossy().into_owned()), ("TLS_MODE", "off".into())];
        let config = crate::core::Config::from_map(env.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let logger = super::super::log::Logger::with("info", 100, true, None, 1);
        AppState::open_with(config, logger).unwrap()
    }

    /// A state whose /api/can/logs/long answers a byte a minute for 15 minutes.
    fn web_state(name: &str) -> Arc<AppState> {
        let st = bare_state(name);
        let mut r = Router::new();
        r.raw("/api/can/logs/long", |_q: RawReq| {
            Box::pin(async move {
                let s = futures_util::stream::unfold(0, |i| async move {
                    if i == 15 {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    Some((Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"x")), i + 1))
                });
                Response::builder().status(200).body(Body::from_stream(s)).unwrap()
            })
        });
        install(&st, r);
        st
    }

    fn web_conn() -> ConnInfo {
        ConnInfo { peer: Some("127.0.0.1:5000".parse().unwrap()), encrypted: true, device: false }
    }

    /// An HTTP/2 client on `io`: its request sender (the connection driven in a task).
    #[test]
    fn cookies_sent_as_separate_headers_are_read_as_one() {
        use axum::http::{header::COOKIE, HeaderValue};
        let mut h = HeaderMap::new();
        h.append(COOKIE, HeaderValue::from_static("sm_ui_original=1"));
        h.append(COOKIE, HeaderValue::from_static("sid=abc"));
        join_cookies(&mut h);
        assert_eq!(h.get_all(COOKIE).iter().count(), 1);
        assert_eq!(h.get(COOKIE).unwrap(), "sm_ui_original=1; sid=abc");
        let mut one = HeaderMap::new();
        one.insert(COOKIE, HeaderValue::from_static("sid=abc"));
        join_cookies(&mut one);
        assert_eq!(one.get(COOKIE).unwrap(), "sid=abc");
    }

    async fn h2_client(io: tokio::io::DuplexStream) -> hyper::client::conn::http2::SendRequest<http_body_util::Empty<bytes::Bytes>> {
        let (send, conn) = hyper::client::conn::http2::handshake(hyper_util::rt::TokioExecutor::new(), hyper_util::rt::TokioIo::new(io)).await.unwrap();
        tokio::spawn(conn);
        send
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_http2_connection_is_closed() {
        let st = web_state("h2idle");
        let (client, server) = tokio::io::duplex(64 * 1024);
        let served = tokio::spawn(serve_tls(server, st, web_conn(), true, Duration::from_secs(120)));
        let mut send = h2_client(client).await;
        let r = send.send_request(Request::get("https://x/healthz").body(http_body_util::Empty::new()).unwrap()).await.unwrap();
        assert_eq!(r.status(), 200);
        drop(r);
        let start = Instant::now();
        tokio::time::timeout(Duration::from_secs(3600), served).await.expect("closed").unwrap();
        let took = start.elapsed();
        assert!(took >= Duration::from_secs(119) && took < Duration::from_secs(120 + 60), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_http2_connection_is_closed() {
        let st = web_state("h2silent");
        // the peer finished its TLS handshake and then sent nothing at all
        let (_client, server) = tokio::io::duplex(64 * 1024);
        let start = Instant::now();
        tokio::time::timeout(Duration::from_secs(3600), serve_tls(server, st, web_conn(), true, Duration::from_secs(120))).await.expect("closed");
        assert!(start.elapsed() <= Duration::from_secs(17), "{:?}", start.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn an_http1_connection_that_made_a_request_stays_open_past_the_first_15_s() {
        let st = web_state("h1used");
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let served = tokio::spawn(serve_tls(server, st, web_conn(), false, Duration::from_secs(120)));
        client.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let mut head = [0u8; 12];
        client.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 200");
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(!served.is_finished());
        tokio::time::timeout(Duration::from_secs(3600), served).await.expect("closed once idle").unwrap();
    }

    #[test]
    fn one_address_cannot_take_the_whole_web_port() {
        let places = WebPlaces::new(8);
        let (a, b): (std::net::IpAddr, std::net::IpAddr) = ("203.0.113.5".parse().unwrap(), "203.0.113.6".parse().unwrap());
        // up to half of the port nobody is limited
        let mut held: Vec<_> = (0..4).map(|_| places.take(a, false).ok().unwrap()).collect();
        // past it, one address may hold two (a quarter): the first has more already
        assert_eq!(places.take(a, false).err().unwrap().answer, TOO_MANY_FROM_ADDRESS);
        let other: Vec<_> = (0..2).map(|_| places.take(b, false).ok().unwrap()).collect();
        assert!(places.take(b, false).is_err());
        // a trusted proxy and this machine are not limited
        drop(places.take(a, true).ok().unwrap());
        drop(places.take("127.0.0.1".parse().unwrap(), false).ok().unwrap());
        // places are given back
        drop(other);
        held.truncate(1);
        held.push(places.take(a, false).ok().unwrap());
        drop(held);
        assert_eq!(places.slots.available_permits(), 8);
        assert!(places.per_address.lock().unwrap().is_empty());
    }

    #[test]
    fn an_ipv6_share_is_counted_for_its_64() {
        let s = |a: &str| address_share(a.parse().unwrap());
        assert_eq!(s("2001:db8:1:2:aaaa::1"), s("2001:db8:1:2:bbbb::2"));
        assert_ne!(s("2001:db8:1:2::1"), s("2001:db8:1:3::1"));
        assert_eq!(s("::ffff:203.0.113.5"), s("203.0.113.5"));
    }

    // ---- a request whose body is held back while its session ends or its account changes

    const OUTSIDE: &str = "203.0.113.5:5000";

    /// Two admins signed in ("a" and "b", with their cookies), core's routes, and an upload
    /// answered by hand that keeps "uploaded" in the settings.
    fn two_admins(name: &str) -> (Arc<AppState>, String, String) {
        let st = bare_state(name);
        let mut r = Router::new();
        super::super::routes::register(&mut r);
        r.api_raw("/api/ui-packs/upload", |a: super::super::http::ApiRaw| {
            Box::pin(async move {
                match super::super::body::collect_idle(a.body, 1024).await {
                    Ok(b) => {
                        a.ctx.state.set_setting("uploaded", &serde_json::json!(b.len())).unwrap();
                        text(200, "ok", &[])
                    }
                    Err(_) => error_json(413, "That file is too large.", None, ""),
                }
            })
        });
        install(&st, r);
        let sign_in = |u: &str| {
            st.auth.set_password(u, "correct horse").unwrap();
            let set = st.auth.login(&super::super::auth::ReqView { secure: true, cookie: "", agent: "" }, u, None).unwrap();
            set.split(';').next().unwrap().to_string()
        };
        let (a, b) = (sign_in("a"), sign_in("b"));
        (st, a, b)
    }

    fn change(method: Method, path: &str, cookie: &str, body: Body) -> Request<Body> {
        Request::builder().method(method).uri(path).header("host", "x").header("cookie", cookie).header("x-requested-with", "sentry-six-manager").body(body).unwrap()
    }

    /// Sends a request with its body held back; `meanwhile` runs once the server is reading it,
    /// then the rest of the body arrives. The answer's status.
    async fn with_held_body(st: &Arc<AppState>, peer: &str, method: Method, path: &str, cookie: &str, body: &str, meanwhile: impl FnOnce()) -> u16 {
        let (tx, rx) = tokio::sync::mpsc::channel::<bytes::Bytes>(1);
        let held = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (Ok::<_, std::io::Error>(b), rx)) }));
        let conn = ConnInfo { peer: Some(peer.parse().unwrap()), encrypted: true, device: false };
        let answer = tokio::spawn(dispatch(st.clone(), change(method, path, cookie, held), conn));
        let bytes = body.as_bytes();
        tx.send(bytes::Bytes::copy_from_slice(&bytes[..1])).await.unwrap();
        // (taken only once the first is read: the server is past its first checks)
        tx.send(bytes::Bytes::copy_from_slice(&bytes[1..2])).await.unwrap();
        meanwhile();
        tx.send(bytes::Bytes::copy_from_slice(&bytes[2..])).await.unwrap();
        drop(tx);
        answer.await.unwrap().status().as_u16()
    }

    const NEW_ADMIN: &str = r#"{"username":"extra","password":"correct horse","role":"admin"}"#;

    fn accounts_now(st: &AppState) -> Vec<String> {
        let mut names: Vec<String> = st.db.list_users().unwrap().into_iter().map(|(u, _)| u).collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn a_request_held_open_does_not_outlive_its_session_or_role() {
        let home = "127.0.0.1:5000";
        // still an admin: done, however slowly it came
        let (st, _, b) = two_admins("held-ok");
        assert_eq!(with_held_body(&st, home, Method::POST, "/api/accounts", &b, NEW_ADMIN, || {}).await, 200);
        assert!(accounts_now(&st).contains(&"extra".to_string()));
        // removed
        let (st, _, b) = two_admins("held-removed");
        assert_eq!(with_held_body(&st, home, Method::POST, "/api/accounts", &b, NEW_ADMIN, || st.accounts.remove("b").unwrap()).await, 401);
        assert_eq!(accounts_now(&st), ["a"]);
        // watch-only now: not an admin again by its own request
        let (st, _, b) = two_admins("held-demoted");
        assert_eq!(with_held_body(&st, home, Method::PATCH, "/api/accounts/b", &b, r#"{"role":"admin"}"#, || st.accounts.set_role("b", "viewer").unwrap()).await, 403);
        assert_eq!(st.accounts.role_of(Some("b")).unwrap().as_deref(), Some("viewer"));
        // signed out from another device
        let (st, _, b) = two_admins("held-ended");
        assert_eq!(with_held_body(&st, home, Method::POST, "/api/accounts", &b, NEW_ADMIN, || st.db.delete_sessions_for("b").unwrap()).await, 401);
        assert_eq!(accounts_now(&st), ["a", "b"]);
        // changes only from home, turned on meanwhile
        let (st, _, b) = two_admins("held-home");
        let home_only = || {
            let mut s = st.access.get();
            s["homeOnly"]["adminChanges"] = serde_json::json!(true);
            st.access.set(&s).unwrap();
        };
        assert_eq!(with_held_body(&st, OUTSIDE, Method::POST, "/api/accounts", &b, NEW_ADMIN, home_only).await, 403);
        assert_eq!(accounts_now(&st), ["a", "b"]);
    }

    #[tokio::test]
    async fn an_upload_held_open_does_not_outlive_its_session_or_role() {
        let (st, _, b) = two_admins("held-upload");
        let go = |meanwhile: Box<dyn FnOnce() + Send>| {
            let (st, b) = (st.clone(), b.clone());
            async move { with_held_body(&st, "127.0.0.1:5000", Method::POST, "/api/ui-packs/upload", &b, "a pack", meanwhile).await }
        };
        assert_eq!(go(Box::new(|| {})).await, 200);
        assert_eq!(st.setting("uploaded").unwrap(), Some(serde_json::json!(6)));
        st.set_setting("uploaded", &serde_json::json!(0)).unwrap();
        let s = st.clone();
        assert_eq!(go(Box::new(move || s.accounts.set_role("b", "viewer").unwrap())).await, 403);
        st.accounts.set_role("b", "admin").unwrap();
        let s = st.clone();
        assert_eq!(go(Box::new(move || s.accounts.remove("b").unwrap())).await, 401);
        assert_eq!(st.setting("uploaded").unwrap(), Some(serde_json::json!(0)), "nothing was kept");
    }

    #[test]
    fn an_open_stream_ends_with_its_session_only() {
        let (st, _, b) = two_admins("stream-check");
        let session = st.auth.session_hash(&super::super::auth::ReqView { secure: true, cookie: &b, agent: "" }).unwrap();
        let check = SessionCheck { state: st.clone(), session: session.clone(), user: "b".into(), client: "127.0.0.1".into(), method: Method::GET, path: "/api/events".into() };
        assert!(check.still_on());
        assert_eq!(check.admin_here(), Some(true));
        st.accounts.set_role("b", "viewer").unwrap();
        assert!(check.still_on(), "a watch-only account may have it");
        assert_eq!(check.admin_here(), Some(false));
        st.db.delete_session(&session).unwrap();
        assert!(!check.still_on());
    }

    // ---- requests without a session

    /// A sign-in from `from` whose body starts with `sent` and never ends.
    fn unfinished_sign_in(st: &Arc<AppState>, from: &str, sent: Vec<u8>) -> tokio::task::JoinHandle<Res> {
        use futures_util::StreamExt;
        let body = futures_util::stream::once(async move { Ok::<_, std::io::Error>(bytes::Bytes::from(sent)) }).chain(futures_util::stream::pending());
        let conn = ConnInfo { peer: Some(from.parse().unwrap()), encrypted: true, device: false };
        tokio::spawn(dispatch(st.clone(), change(Method::POST, "/api/auth/login", "", Body::from_stream(body)), conn))
    }

    #[tokio::test(start_paused = true)]
    async fn an_unfinished_sign_in_is_small_and_soon_given_up() {
        let (st, _, _) = two_admins("public-body");
        let began = Instant::now();
        assert_eq!(unfinished_sign_in(&st, "198.51.100.1:1", b"{".to_vec()).await.unwrap().status(), 408);
        assert_eq!(began.elapsed(), PUBLIC_BODY_TIME);
        assert_eq!(unfinished_sign_in(&st, "198.51.100.1:1", vec![b' '; super::super::http::PUBLIC_BODY_LIMIT + 1]).await.unwrap().status(), 413);
        // one address holds only its share, others still sign in
        let held: Vec<_> = (0..PublicBodies::PER_ADDRESS).map(|_| unfinished_sign_in(&st, "198.51.100.1:1", b"{".to_vec())).collect();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let r = unfinished_sign_in(&st, "198.51.100.1:1", b"{".to_vec()).await.unwrap();
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers().get(header::RETRY_AFTER).unwrap(), "5");
        let whole = |from: &str| {
            let conn = ConnInfo { peer: Some(from.parse().unwrap()), encrypted: true, device: false };
            // (the password written as escapes, as JSON may)
            let password: String = "correct horse".chars().map(|c| format!("\\u{:04x}", c as u32)).collect();
            dispatch(st.clone(), change(Method::POST, "/api/auth/login", "", Body::from(format!(r#"{{"username":"a","password":"{password}"}}"#))), conn)
        };
        assert_eq!(whole("198.51.100.2:1").await.status(), 200);
        for h in held {
            assert_eq!(h.await.unwrap().status(), 408);
        }
        assert_eq!(whole("198.51.100.1:1").await.status(), 200, "its places were given back");
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_http1_connection_is_closed() {
        let st = web_state("h1silent");
        let (_client, server) = tokio::io::duplex(64 * 1024);
        let start = Instant::now();
        tokio::time::timeout(Duration::from_secs(3600), serve_tls(server, st, web_conn(), false, Duration::from_secs(120))).await.expect("closed");
        assert_eq!(start.elapsed(), FIRST_REQUEST);
    }

    #[tokio::test(start_paused = true)]
    async fn an_http2_answer_still_streaming_keeps_its_connection() {
        let st = web_state("h2stream");
        let (client, server) = tokio::io::duplex(64 * 1024);
        let served = tokio::spawn(serve_tls(server, st, web_conn(), true, Duration::from_secs(120)));
        let mut send = h2_client(client).await;
        let r = send.send_request(Request::get("https://x/api/can/logs/long").body(http_body_util::Empty::new()).unwrap()).await.unwrap();
        assert_eq!(r.status(), 200);
        let body = tokio::spawn(async move { http_body_util::BodyExt::collect(r.into_body()).await.map(|b| b.to_bytes().len()) });
        // 15 minutes of answer: the connection is not idle while it runs
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(!served.is_finished(), "closed while its answer was still streaming");
        let got = tokio::time::timeout(Duration::from_secs(3600), body).await.expect("answer").unwrap().unwrap();
        assert_eq!(got, 15);
        tokio::time::timeout(Duration::from_secs(3600), served).await.expect("closed afterwards").unwrap();
    }
}
