//! Core's routes (index.js): accounts, sessions and access; HTTPS
//! certificates; logs; jobs. `/api/events` is answered by the request
//! handler itself (server.rs), as in Node.

use super::access::{home_under, validate as validate_access};
use super::accounts::{is_recovery, js_string, truthy, CODE_TRIES};
use super::client_addr::ban_key;
use super::db::NewNotification;
use super::http::{number_or, Access, Ctx, HttpError, Reply, Router};
use super::log::{iso, parse_iso, Lines, Search};
use super::server::BANNED_TEXT;
use axum::http::{header, Method, Response};
use serde_json::{json, Map, Value};

fn pending_token(c: &Ctx) -> Option<String> {
    super::auth::parse_cookies(c.header("cookie"))
        .get(&c.state.auth.pending_cookie_name())
        .filter(|t| (20..=80).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .cloned()
}

fn pending_cookie(c: &Ctx, value: &str, max_age: i64) -> String {
    format!("{}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{}", c.state.auth.pending_cookie_name(), if c.secure { "; Secure" } else { "" })
}

fn banned() -> HttpError {
    HttpError::new(429, BANNED_TEXT).code("BANNED")
}

/// A banned address gets this on every sign-in step.
fn refuse_banned(c: &Ctx) -> Result<(), HttpError> {
    if c.state.access.banned(&c.client).is_some() {
        return Err(banned());
    }
    Ok(())
}

/// One failed attempt from this address; a ban it brings from a signed-in session signs that session out.
/// A 500 when that ban could not be saved (it holds in memory; the session stays, as Node stops at the
/// failed save) or that session could not be signed out (it would still work from another address).
fn failed_attempt(c: &Ctx, reason: &str, session: bool) -> Result<bool, HttpError> {
    let banned = c.state.access.fail(&c.client, reason)?.is_some();
    if banned && session {
        if let Some(h) = c.state.auth.session_hash(&c.view()) {
            c.state.db.delete_session(&h)?;
        }
    }
    Ok(banned)
}

fn too_many(wait: i64) -> HttpError {
    HttpError::new(429, format!("Too many attempts. Try again in {wait} s."))
}

/// One password check at a time per throttle key (auth.attempt).
fn guarded<T>(c: &Ctx, keys: &[String], check: impl FnOnce() -> T) -> Result<T, HttpError> {
    c.state.auth.attempt(keys, check).map_err(|e| HttpError::new(429, e.message))
}

/// String(x).slice(0, n) in UTF-16 units.
fn cut(s: &str, n: usize) -> String {
    let u: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&u)
}

fn me(c: &mut Ctx) -> Result<Reply, HttpError> {
    let st = &c.state;
    let user = st.auth.user(&c.view())?;
    let home = st.from_home(&c.client);
    let rules = st.access.get();
    let admin = match &user {
        Some(u) => st.accounts.is_admin(u)?,
        None => false,
    };
    let limited = match &user {
        Some(_) if admin && !home => {
            if truthy(&rules["homeOnly"]["adminPages"]) {
                Some("pages")
            } else if truthy(&rules["homeOnly"]["adminChanges"]) {
                Some("changes")
            } else {
                None
            }
        }
        _ => None,
    };
    let mut out = Map::new();
    out.insert("user".into(), json!(user));
    out.insert("role".into(), json!(match &user {
        Some(u) => st.role_for(&c.client, u)?,
        None => None,
    }));
    out.insert("twoFactor".into(), json!(match &user {
        Some(u) => st.accounts.two_factor_on(u)?,
        None => false,
    }));
    let needs = st.auth.needs_setup()?;
    out.insert("needsSetup".into(), json!(needs));
    out.insert("secure".into(), json!(c.secure));
    out.insert("fingerprint".into(), json!(if c.conn.encrypted { st.cert_fingerprint() } else { None }));
    // the post-quantum certificate's, while Chrome 150+ and Firefox get it instead
    let pq_fp = (c.conn.encrypted && super::server::pq_on(st)).then(|| st.tls.as_ref().and_then(|t| t.status().ok())).flatten().and_then(|s| s["postQuantum"]["certificate"]["fingerprint"].as_str().map(String::from));
    if let Some(fp) = pq_fp {
        out.insert("pqFingerprint".into(), json!(fp));
    }
    if needs {
        let configured = match st.hooks.reports_configured.get() {
            Some(f) => f(),
            None => !matches!(st.config.var("REPORTS").unwrap_or("").to_lowercase().as_str(), "off" | "false" | "0" | "no"),
        };
        out.insert("reports".into(), json!({ "configured": configured }));
    }
    out.insert("homeNetwork".into(), json!(home));
    if let Some(l) = limited {
        out.insert("adminLimited".into(), json!(l));
    }
    if let Some(u) = &user {
        if st.two_factor_state(u, home)? == "setup" {
            out.insert("twoFactorSetupRequired".into(), json!(true));
        }
    }
    Ok(Reply::json(Value::Object(out)))
}

fn login(c: &mut Ctx) -> Result<Reply, HttpError> {
    refuse_banned(c)?;
    let st = c.state.clone();
    let name = c.field_str("username").trim().to_string();
    // (an IPv6 address counts by its /64, as the bans do: one device has as many addresses as it likes)
    let from = ban_key(&c.client);
    let keys = vec![from.clone(), format!("user:{}@{from}", cut(&name.to_lowercase(), 64))];
    let wait = keys.iter().map(|k| st.auth.throttled(k)).max().unwrap_or(0);
    if wait > 0 {
        return Err(too_many(wait));
    }
    let password = c.field("password").and_then(Value::as_str).map(String::from);
    // (an account that cannot be read is a 500, never a wrong password toward a ban)
    // the stored name from here on, never the typed spelling: the role and two-step sign-in are kept
    // under it. A name nobody has is checked like any other, so the answer tells nothing.
    let username = st.auth.account_name(&name)?.unwrap_or_else(|| name.clone());
    let checked = guarded(c, &keys, || st.auth.verify(&username, password.as_deref()))??;
    let Some(hash) = checked else {
        for k in &keys {
            st.auth.note_failure(k);
        }
        st.audit.warn(format!("Sign-in failed for \"{}\" from {}", cut(&name, 64), c.client));
        if failed_attempt(c, "wrong password", false)? {
            return Err(banned());
        }
        return Err(HttpError::new(401, "Wrong user name or password."));
    };
    for k in &keys {
        st.auth.note_success(k);
    }
    let rule = st.two_factor_state(&username, st.from_home(&c.client))?;
    if rule == "out" {
        st.audit.warn(format!("Sign-in refused (no two-step sign-in, outside the home network): {}", c.by(Some(&username))));
        let everyone = truthy(&st.access.get()["twoFactor"]["everyone"]);
        return Err(HttpError::new(403, if everyone { super::server::TWO_FACTOR_EVERYONE_TEXT } else { super::server::TWO_FACTOR_OUTSIDE_TEXT }).code("TWO_FACTOR_REQUIRED"));
    }
    if st.accounts.two_factor_on(&username)? {
        let cookie = pending_cookie(c, &st.accounts.start_pending(&username, &hash), 300);
        st.audit.info(format!("Password right, waiting for the two-step code: {}", c.by(Some(&username))));
        return Ok(Reply::json(json!({ "ok": true, "twoFactor": true, "next": "/login/code" })).cookie(&cookie));
    }
    // (removed, or its password changed, while the password was checked: as a wrong password)
    let Some(cookie) = st.auth.login_with(&c.view(), &username, &hash, Some(&c.client))? else {
        return Err(HttpError::new(401, "Wrong user name or password."));
    };
    if rule == "setup" {
        st.audit.info(format!("Signed in to set up two-step sign-in (every account needs it): {}", c.by(Some(&username))));
        return Ok(Reply::json(json!({ "ok": true, "twoFactorSetup": true, "next": "/login/two-factor" })).cookie(&cookie));
    }
    st.audit.info(format!("Signed in: {}", c.by(Some(&username))));
    Ok(Reply::json(json!({ "ok": true })).cookie(&cookie))
}

/// The alert after many wrong two-step codes. (Every account sees the alerts, so it names none:
/// the audit log does.)
fn tell_wrong_codes(c: &Ctx) {
    let n = NewNotification {
        kind: "security".into(),
        level: Some("warning".into()),
        dedupe_key: Some("two-step-codes".into()),
        title: "Many wrong two-step codes".into(),
        message: Some("Someone entered the right password of an account here and then many wrong two-step codes. If that was not you, change that password. The audit log names the account and the address.".into()),
        ..Default::default()
    };
    if let Err(e) = c.state.notes.raise(n) {
        c.state.log.warn(format!("The alert about wrong two-step codes could not be kept: {e}"));
    }
}

fn two_factor_code(c: &mut Ctx) -> Result<Reply, HttpError> {
    refuse_banned(c)?;
    let st = c.state.clone();
    let token = pending_token(c);
    // (counted per account and address: another account's right code from here clears nothing;
    // the account's own count, over every address, is in finish_pending)
    let account = st.accounts.pending_user(token.as_deref()).unwrap_or_default();
    let code = js_string(c.field("code"));
    let kind = if is_recovery(&code) { "recovery" } else { "code" };
    let key = format!("{kind}:{}:{account}", ban_key(&c.client));
    let wait = st.auth.throttled(&key);
    if wait > 0 {
        return Err(too_many(wait));
    }
    let (username, hash) = match st.accounts.finish_pending(token.as_deref(), &code) {
        Ok(u) => u,
        // (a code that was not checked is not a wrong one: the database failed, or the account waits)
        Err((e, _)) if e.status >= 500 || e.status == 429 => return Err(e.into()),
        Err((e, expired)) => {
            st.auth.note_failure(&key);
            st.audit.warn(format!("Two-step code wrong{} from {}", if account.is_empty() { String::new() } else { format!(" for \"{account}\"") }, c.client));
            if st.accounts.wrong_codes(&account) >= CODE_TRIES {
                tell_wrong_codes(c);
            }
            let clear = pending_cookie(c, "", 0);
            let with = |err: HttpError| if expired { err.with_cookie(&clear) } else { err };
            if failed_attempt(c, "wrong two-step code", false).map_err(&with)? {
                return Err(with(banned()));
            }
            return Err(with(HttpError::new(e.status, e.message)));
        }
    };
    st.auth.note_success(&key);
    // (removed, or its password changed, since the password was checked)
    let Some(cookie) = st.auth.login_with(&c.view(), &username, &hash, Some(&c.client))? else {
        return Err(HttpError::new(401, "The sign-in waited too long: sign in again.").with_cookie(&pending_cookie(c, "", 0)));
    };
    st.audit.info(format!("Signed in with a two-step code: {}", c.by(Some(&username))));
    Ok(Reply::json(json!({ "ok": true })).cookie(&cookie).cookie(&pending_cookie(c, "", 0)))
}

fn setup_reports(v: Option<&Value>) -> Result<Option<(bool, bool)>, HttpError> {
    let Some(v) = v else { return Ok(None) };
    let Value::Object(o) = v else { return Err(HttpError::new(400, "reports is { share, anonymous }.")) };
    for k in o.keys() {
        if k != "share" && k != "anonymous" {
            return Err(HttpError::new(400, format!("reports has no \"{k}\".")));
        }
    }
    for k in ["share", "anonymous"] {
        if o.get(k).is_some_and(|x| !x.is_boolean()) {
            return Err(HttpError::new(400, format!("reports.{k} is on or off.")));
        }
    }
    Ok(Some((o.get("share") == Some(&json!(true)), o.get("anonymous") == Some(&json!(true)))))
}

fn setup(c: &mut Ctx) -> Result<Reply, HttpError> {
    refuse_banned(c)?;
    let st = c.state.clone();
    let key = format!("setup:{}", c.client);
    let wait = st.auth.throttled(&key);
    if wait > 0 {
        return Err(too_many(wait));
    }
    let opt_in = setup_reports(c.field("reports"))?;
    let code = c.field_str("code");
    let username = c.field_str("username").trim().to_string();
    if let Err(e) = st.auth.setup(&username, &c.field_str("password"), &code) {
        if e.status == 403 {
            st.auth.note_failure(&key);
            st.audit.warn(format!("Account setup with a wrong setup code from {}", c.client));
            if failed_attempt(c, "wrong setup code", false)? {
                return Err(banned());
            }
        }
        return Err(e.into());
    }
    let cookie = st.auth.login(&c.view(), &username, Some(&c.client))?;
    st.audit.info(format!("Account \"{username}\" created with the setup code: {}", c.by(Some(&username))));
    if let (Some((share, anonymous)), Some(f)) = (opt_in, st.hooks.reports_setup.get()) {
        let configured = st.hooks.reports_configured.get().is_none_or(|g| g());
        if configured {
            match f(share, anonymous) {
                Ok((before, after)) => {
                    let word = |x: &Value| if truthy(x) { "on" } else { "off" };
                    if before["share"] != after["share"] {
                        st.audit.warn(format!("Share diagnostics with the developers turned {} at setup: {}", word(&after["share"]), c.by(Some(&username))));
                    }
                    if before["anonymous"] != after["anonymous"] {
                        st.audit.warn(format!("Send reports anonymously turned {} at setup: {}", word(&after["anonymous"]), c.by(Some(&username))));
                    }
                }
                Err(e) => st.log.warn(format!("The reporting choice at setup was not saved: {e}")),
            }
        }
    }
    Ok(Reply::json(json!({ "ok": true })).cookie(&cookie))
}

fn logout(c: &mut Ctx) -> Result<Reply, HttpError> {
    let cookie = c.state.auth.logout(&c.view())?;
    c.state.audit.info(format!("Signed out: {}", c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "ok": true })).cookie(&cookie))
}

fn confirm(c: &mut Ctx) -> Result<Reply, HttpError> {
    refuse_banned(c)?;
    let st = c.state.clone();
    let user = c.user().to_string();
    let key = format!("confirm:{user}");
    let wait = st.auth.throttled(&key);
    if wait > 0 {
        return Err(too_many(wait));
    }
    let password = c.field("password").and_then(Value::as_str).map(String::from);
    let ok = guarded(c, std::slice::from_ref(&key), || st.auth.confirm(&c.view(), &user, password.as_deref()))??;
    if !ok {
        st.auth.note_failure(&key);
        st.audit.warn(format!("Password confirmation failed: {}", c.by(Some(&user))));
        if failed_attempt(c, "wrong password confirmation", true)? {
            return Err(banned());
        }
        return Err(HttpError::new(401, "That password is not right."));
    }
    st.auth.note_success(&key);
    st.audit.info(format!("Password confirmed for sensitive changes: {}", c.by(Some(&user))));
    Ok(Reply::json(json!({ "ok": true })))
}

fn change_password(c: &mut Ctx) -> Result<Reply, HttpError> {
    refuse_banned(c)?;
    let st = c.state.clone();
    let user = c.user().to_string();
    let key = format!("confirm:{user}");
    let wait = st.auth.throttled(&key);
    if wait > 0 {
        return Err(too_many(wait));
    }
    let current = c.field("current").and_then(Value::as_str).map(String::from);
    let checked = guarded(c, std::slice::from_ref(&key), || st.auth.verify(&user, current.as_deref()))??;
    let Some(old) = checked else {
        st.auth.note_failure(&key);
        st.audit.warn(format!("Password change with a wrong current password: {}", c.by(Some(&user))));
        if failed_attempt(c, "wrong current password", true)? {
            return Err(banned());
        }
        return Err(HttpError::new(401, "The current password is wrong."));
    };
    st.auth.note_success(&key);
    // (its sessions end in the same step)
    let new = st.auth.change_password(&user, &old, &c.field_str("next"))?;
    st.auth.forget_confirmations();
    let Some(cookie) = st.auth.login_with(&c.view(), &user, &new, Some(&c.client))? else {
        return Err(HttpError::new(401, "This account was changed meanwhile. Sign in again."));
    };
    st.audit.info(format!("Password changed (all other sessions signed out): {}", c.by(Some(&user))));
    Ok(Reply::json(json!({ "ok": true })).cookie(&cookie))
}

/// Two-step sign-in off for this account; refused where the rules would sign it out on the next request.
fn two_factor_off(c: &mut Ctx) -> Result<Reply, HttpError> {
    c.require_confirmed()?;
    let st = c.state.clone();
    let rules = st.access.part("twoFactor");
    if (truthy(&rules["outside"]) || truthy(&rules["everyone"])) && !st.from_home(&c.client) {
        return Err(HttpError::new(409, "You are outside the home network, and the security rules need two-step sign-in here: turning it off would sign you out. Do it at home."));
    }
    st.accounts.disable_totp(c.user())?;
    st.audit.warn(format!("Two-step sign-in turned off: {}", c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "ok": true })))
}

fn access_view(c: &Ctx) -> Result<Value, HttpError> {
    let st = &c.state;
    let ip = &c.client;
    let me = st.auth.user(&c.view())?.unwrap_or_else(|| "null".into());
    let without: Vec<Value> = st.accounts.list()?.into_iter().filter(|a| a["twoFactor"] != true).map(|a| a["username"].clone()).collect();
    Ok(json!({
        "settings": st.access.get(), "bans": st.access.list(), "watching": st.access.watching(),
        "you": { "address": ip, "banKey": ban_key(ip), "home": st.access.is_home(ip) },
        "trustProxy": st.config.trust_proxy, "trustedProxies": st.config.trusted_proxies,
        "twoFactor": { "yours": st.accounts.two_factor_on(&me)?, "without": without }
    }))
}

fn running_as_root() -> bool {
    unsafe { libc::getuid() == 0 }
}

fn security(c: &mut Ctx) -> Result<Reply, HttpError> {
    let st = &c.state;
    let tls = match &st.tls {
        None => Value::Null,
        Some(t) => t.status().unwrap_or_else(|e| json!({ "error": e })),
    };
    let host = super::server::clean_host(st, &c.conn, &c.headers, None);
    let has_pq = !tls["postQuantum"].is_null();
    let mut out = json!({
        "https": c.secure, "tlsMode": st.config.tls_mode, "trustProxy": st.config.trust_proxy, "tls": tls,
        "supervised": st.config.supervised, "runningAsRoot": running_as_root(),
        "currentHost": host, "confirmed": st.auth.recently_confirmed(&c.view())
    });
    if has_pq {
        out["postQuantumOn"] = json!(super::server::pq_on(st));
    }
    Ok(Reply::json(out))
}

/// Settings > Security: serve the post-quantum certificate to the clients that can check it (or stop).
fn set_post_quantum(c: &mut Ctx) -> Result<Reply, HttpError> {
    c.require_confirmed()?;
    let st = c.state.clone();
    let Some(tls) = &st.tls else { return Err(HttpError::new(409, "HTTPS is turned off (TLS_MODE=off).")) };
    let on = c.field("on") == Some(&Value::Bool(true));
    if on && tls.pq_ca_pem().is_none() {
        return Err(HttpError::new(409, "There is no post-quantum certificate here: it is made only for Sentry Manager's own certificate authority, not for your own certificate or Let's Encrypt."));
    }
    st.set_setting(super::server::PQ_SETTING, &Value::Bool(on)).map_err(|e| HttpError::internal(e.to_string()))?;
    super::server::reload_tls(&st).map_err(HttpError::internal)?;
    st.audit.info(format!("Post-quantum HTTPS certificate turned {}: {}", if on { "on" } else { "off" }, c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "ok": true, "on": on })))
}

fn pq_ca_crt(c: &mut Ctx) -> Result<Reply, HttpError> {
    let Some(pem) = c.state.tls.as_ref().and_then(|t| t.pq_ca_pem()) else { return Err(HttpError::new(404, "There is no post-quantum certificate authority here.")) };
    Ok(Reply::Raw(
        Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "application/x-x509-ca-cert")
            .header(header::CONTENT_DISPOSITION, "attachment; filename=\"sentry-manager-post-quantum-ca.crt\"")
            .header(header::CACHE_CONTROL, "no-store")
            .body(axum::body::Body::from(pem))
            .unwrap(),
    ))
}

fn set_hostnames(c: &mut Ctx) -> Result<Reply, HttpError> {
    c.require_confirmed()?;
    let st = c.state.clone();
    let Some(tls) = &st.tls else { return Err(HttpError::new(409, "HTTPS is turned off (TLS_MODE=off).")) };
    let given = match c.field("hostnames") {
        Some(Value::Array(a)) => a.iter().map(|v| if v.is_null() { String::new() } else { js_string(Some(v)) }).collect::<Vec<_>>().join(","),
        other => match other {
            Some(v) if truthy(v) => js_string(Some(v)),
            _ => String::new(),
        },
    };
    let list = super::tls::parse_hostnames(&given)?;
    let (material, ca_replaced) = tls.set_hostnames(&list)?;
    if let Ok(cfg) = super::server::serving_config(&st, material) {
        *st.tls_config.write().unwrap() = Some(cfg);
    }
    st.audit.info(format!("HTTPS certificate names set to [{}]{}: {}", list.join(", "), if ca_replaced { " (new certificate authority)" } else { "" }, c.by(c.user.as_deref())));
    let status = tls.status().map_err(HttpError::internal)?;
    Ok(Reply::json(json!({ "ok": true, "caReplaced": ca_replaced, "tls": status })))
}

fn ca_crt(c: &mut Ctx) -> Result<Reply, HttpError> {
    let pem = c.state.tls.as_ref().and_then(|t| t.ca_pem());
    let Some(pem) = pem else { return Err(HttpError::new(404, "This server uses its own certificate; there is no local certificate authority.")) };
    Ok(Reply::Raw(
        Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "application/x-x509-ca-cert")
            .header(header::CONTENT_DISPOSITION, "attachment; filename=\"sentry-manager-ca.crt\"")
            .header(header::CACHE_CONTROL, "no-store")
            .body(axum::body::Body::from(pem))
            .unwrap(),
    ))
}

fn put_access(c: &mut Ctx) -> Result<Reply, HttpError> {
    c.require_confirmed()?;
    let st = c.state.clone();
    let user = c.user().to_string();
    let before = st.access.get();
    // (the list comes whole: one changed since the page was opened is never written over)
    if let Some(was) = c.body.as_ref().and_then(|b| b.get("was")).and_then(|w| w.get("homeExtra")) {
        if *was != before["home"]["extra"] {
            return Err(HttpError::new(409, "The list of extra home addresses was changed since this page was opened, so nothing was saved. Open the page again to see it, then make your change."));
        }
    }
    let input = match c.body.as_ref() {
        Some(b) => match b.get("settings") {
            Some(s) if !s.is_null() => s.clone(),
            _ => b.clone(),
        },
        None => Value::Null,
    };
    let next = validate_access(&input, &before)?;
    let mine = st.accounts.two_factor_on(&user)?;
    // (home as it is now, and as it will be once these settings hold)
    let home = st.access.is_home(&c.client);
    let home_next = home_under(&next, &c.client);
    if truthy(&next["twoFactor"]["everyone"]) && !truthy(&before["twoFactor"]["everyone"]) && !mine {
        return Err(HttpError::new(409, "Turn on two-step sign-in for your own account first (Account), then every account can be made to need it."));
    }
    if (truthy(&next["twoFactor"]["outside"]) || truthy(&next["twoFactor"]["everyone"])) && !mine && !home_next {
        return Err(HttpError::new(
            409,
            if home {
                "With these settings this device is outside the home network, and your account has no two-step sign-in: this would sign you out. Turn it on for your account first (Account)."
            } else {
                "You are outside the home network without two-step sign-in: this would sign you out. Turn it on for your account first (Account)."
            },
        ));
    }
    if (truthy(&next["homeOnly"]["adminChanges"]) || truthy(&next["homeOnly"]["adminPages"])) && home && !home_next {
        return Err(HttpError::new(409, "With these settings this device is outside the home network, where admin changes are not allowed: you could not undo this from here. Do it from another address at home."));
    }
    st.access.set(&next)?;
    let mut changes = Vec::new();
    if let Value::Object(parts) = &next {
        for (part, v) in parts {
            if let Value::Object(keys) = v {
                for (k, b) in keys {
                    let a = before.get(part).and_then(|p| p.get(k)).map(|x| x.to_string()).unwrap_or_else(|| "undefined".into());
                    let b = b.to_string();
                    if a != b {
                        changes.push(format!("{part}.{k} {a} → {b}"));
                    }
                }
            }
        }
    }
    if !changes.is_empty() {
        st.audit.warn(format!("Security settings changed ({}): {}", changes.join(", "), c.by(Some(&user))));
    }
    Ok(Reply::json(access_view(c)?))
}

fn unban(c: &mut Ctx) -> Result<Reply, HttpError> {
    let addr = cut(&c.field_str("address"), 64);
    c.state.access.unban(&addr, &c.by(c.user.as_deref()))?;
    Ok(Reply::json(access_view(c)?))
}

fn sessions(c: &mut Ctx) -> Result<Reply, HttpError> {
    let mine = c.state.auth.session_hash(&c.view());
    let list: Vec<Value> = c
        .state
        .db
        .sessions_for(c.user())?
        .into_iter()
        .map(|x| json!({ "id": &x.token_hash[..16.min(x.token_hash.len())], "current": Some(&x.token_hash) == mine.as_ref(), "agent": x.agent, "ip": x.ip, "createdAt": x.created_at, "seenAt": x.seen_at }))
        .collect();
    Ok(Reply::json(json!({ "sessions": list })))
}

fn end_session(c: &mut Ctx) -> Result<Reply, HttpError> {
    let id = c.params.get("id").cloned().unwrap_or_default();
    let hit = c.state.db.sessions_for(c.user())?.into_iter().find(|x| x.token_hash.get(..16) == Some(id.as_str()));
    let Some(hit) = hit else { return Err(HttpError::new(404, "No such session.")) };
    c.state.db.delete_session(&hit.token_hash)?;
    c.state.audit.info(format!("Signed out a device: {}", c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "ok": true })))
}

fn end_others(c: &mut Ctx) -> Result<Reply, HttpError> {
    let mine = c.state.auth.session_hash(&c.view());
    let mut n = 0;
    let mut failed = None;
    for x in c.state.db.sessions_for(c.user())? {
        if Some(&x.token_hash) != mine.as_ref() {
            if let Err(e) = c.state.db.delete_session(&x.token_hash) {
                failed = Some(e);
                break;
            }
            n += 1;
        }
    }
    // (the ones that did end are in the audit log even when the rest could not be)
    let rest = if failed.is_some() { "; the others could not be signed out" } else { "" };
    c.state.audit.warn(format!("Signed out everywhere else ({n} session{}{rest}): {}", if n == 1 { "" } else { "s" }, c.by(c.user.as_deref())));
    if let Some(e) = failed {
        return Err(e.into());
    }
    Ok(Reply::json(json!({ "ended": n })))
}

fn add_account(c: &mut Ctx) -> Result<Reply, HttpError> {
    c.require_confirmed()?;
    let st = c.state.clone();
    let name = c.field_str("username").trim().to_string();
    // (one that differs only by case is the same name: signing in finds it either way)
    if st.db.list_users()?.iter().any(|(u, _)| u.eq_ignore_ascii_case(&name)) {
        return Err(HttpError::new(409, "There is an account with that name already."));
    }
    let role = if c.field("role") == Some(&json!("admin")) { "admin" } else { "viewer" };
    // (the account and its role are kept together: never an account without its role, which would be an admin)
    let (key, record) = st.accounts.first_record(&name, role)?;
    st.auth.add_user(&name, &c.field_str("password"), &[(&key, &record)])?;
    st.audit.warn(format!("Account \"{name}\" ({}) created: {}", st.accounts.role_of(Some(&name))?.unwrap_or_default(), c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "accounts": st.accounts.list()? })))
}

fn patch_account(c: &mut Ctx) -> Result<Reply, HttpError> {
    c.require_confirmed()?;
    let st = c.state.clone();
    let name = c.params.get("name").cloned().unwrap_or_default();
    let role = match c.field("role") {
        Some(Value::String(s)) => s.clone(),
        _ => String::from("\u{0}"),
    };
    st.accounts.set_role(&name, &role)?;
    st.audit.warn(format!("Account \"{name}\" is now {role}: {}", c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "accounts": st.accounts.list()? })))
}

fn delete_account(c: &mut Ctx) -> Result<Reply, HttpError> {
    c.require_confirmed()?;
    let st = c.state.clone();
    let name = c.params.get("name").cloned().unwrap_or_default();
    if Some(&name) == c.user.as_ref() {
        return Err(HttpError::new(400, "You cannot remove the account you are signed in with."));
    }
    st.accounts.remove(&name)?;
    st.audit.warn(format!("Account \"{name}\" removed: {}", c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "accounts": st.accounts.list()? })))
}

/// scope=can: only the CAN Bridge's lines (the Nerd panel). Without it they are left out, so
/// no Logs page shows them.
fn only_can(c: &Ctx) -> bool {
    c.query.get("scope").map(String::as_str) == Some(super::log::CAN)
}

fn logs(c: &mut Ctx) -> Result<Reply, HttpError> {
    let limit = number_or(c.query.get("limit"), 300.0).min(1000.0);
    let min = if c.query.get("level").map(String::as_str) == Some("all") { "debug" } else { "warn" };
    let can = only_can(c);
    let log = &c.state.logger;
    // (known: the mark of the answer the page has, "" at first. { same: true } while nothing is new;
    // asked without it, the answer is as it always was)
    if let Some(known) = c.query.get("known").filter(|_| !can) {
        let (mark, lines) = log.recent_since(limit, min, known);
        return Ok(Reply::json(match lines {
            Some(l) => json!({ "lines": l.iter().rev().map(|e| e.to_json()).collect::<Vec<_>>(), "mark": mark }),
            None => json!({ "same": true, "mark": mark }),
        }));
    }
    let mut lines = if can { log.recent_can(limit, min) } else { log.recent(limit, min) };
    lines.reverse();
    Ok(Reply::json(json!({ "lines": lines.iter().map(|e| e.to_json()).collect::<Vec<_>>() })))
}

fn logs_clear(c: &mut Ctx) -> Result<Reply, HttpError> {
    let name = c.state.logger.archive().map_err(|e| HttpError::internal(e.to_string()))?;
    c.state.audit.info(format!("Logs cleared{}: {}", name.as_ref().map(|n| format!(" (earlier lines kept in logs/archive/{n})")).unwrap_or_default(), c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "ok": true, "archived": name })))
}

fn logs_search(c: &mut Ctx) -> Result<Reply, HttpError> {
    let at = |v: Option<&String>, end: bool| -> Option<i64> {
        let v = v.filter(|v| !v.is_empty())?;
        let day = v.len() == 10 && v.as_bytes()[4] == b'-' && v.as_bytes()[7] == b'-' && v.bytes().enumerate().all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
        let text = if day { format!("{v}T{}", if end { "23:59:59.999" } else { "00:00:00" }) } else { v.clone() };
        parse_iso(&text)
    };
    let q = &c.query;
    let level = q.get("level").map(String::as_str).filter(|l| ["debug", "info", "warn", "error"].contains(l)).unwrap_or("info");
    let download = q.get("download").is_some_and(|d| !d.is_empty());
    let mut lines = c.state.logger.search(&Search {
        lines: if only_can(c) { Lines::OnlyCan } else { Lines::NoCan },
        from: at(q.get("from"), false),
        to: at(q.get("to"), true),
        text: q.get("q").cloned().unwrap_or_default(),
        min_level: level.into(),
        limit: if download { 50000 } else { 2000 },
    });
    if !download {
        lines.reverse();
        return Ok(Reply::json(json!({ "lines": lines.iter().map(|e| e.to_json()).collect::<Vec<_>>() })));
    }
    let text = lines.iter().map(|l| l.line()).collect::<Vec<_>>().join("\n");
    // (the day only: a page may send a time, whose colons are no part of a file name)
    let day = |k: &str, none: &str| q.get(k).filter(|s| !s.is_empty()).map_or_else(|| none.to_string(), |s| s.chars().take(10).collect());
    let name = format!("sentry-manager-{}-to-{}.log", day("from", "start"), day("to", "now"));
    Reply::text_download(format!("{text}\n"), &name)
}

fn jobs(c: &mut Ctx) -> Result<Reply, HttpError> {
    let limit = number_or(c.query.get("limit"), 200.0).min(500.0);
    let vehicle = c.query.get("vehicle").filter(|v| !v.is_empty()).cloned();
    let states = c.state.hooks.conversion_states.get().map(|f| f()).unwrap_or_default();
    let list: Vec<Value> = c
        .state
        .jobs
        .list(limit.trunc() as i64, vehicle.as_deref())?
        .into_iter()
        .map(|j| {
            let mut v = j.to_json();
            let energy = j.result.get("energy").filter(|e| truthy(e)).cloned();
            if let Some(e) = energy {
                let mut out = Map::new();
                for k in ["wh", "avgW"] {
                    if let Some(x) = e.get(k) {
                        out.insert(k.into(), x.clone());
                    }
                }
                out.insert("cost".into(), e.get("cost").cloned().unwrap_or(Value::Null));
                v["energy"] = Value::Object(out);
            }
            if let Some(st) = j.external_id.as_deref().and_then(|e| states.get(e)) {
                v["converterState"] = json!(st);
            }
            v
        })
        .collect();
    Ok(Reply::json(json!({ "jobs": list })))
}

fn jobs_clear(c: &mut Ctx) -> Result<Reply, HttpError> {
    let st = c.state.clone();
    let Some(Value::Object(body)) = c.body.clone() else { return Err(HttpError::new(400, "Say which jobs to clear.")) };
    let vehicle = body.get("vehicle").cloned().unwrap_or(Value::Null);
    let preview = body.get("preview").cloned().unwrap_or(json!(false));
    let vehicle_id = match &vehicle {
        Value::Null => None,
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => return Err(HttpError::new(400, "Choose a vehicle, or none for every vehicle.")),
    };
    let Value::Bool(preview) = preview else { return Err(HttpError::new(400, "preview is true or false.")) };
    if !preview && body.get("confirm") != Some(&json!(true)) {
        return Err(HttpError::new(400, "Confirm clearing the finished jobs."));
    }
    if let Some(v) = &vehicle_id {
        if !st.hooks.vehicle_exists.get().is_some_and(|f| f(v)) {
            return Err(HttpError::new(404, "No such vehicle."));
        }
    }
    if let Some(f) = st.hooks.settle_conversions.get() {
        f();
    }
    let keep = st.hooks.conversions_active.get().map(|f| f()).unwrap_or_default();
    if preview {
        return Ok(Reply::json(json!({ "jobs": st.jobs.finished(vehicle_id.as_deref(), &keep)? })));
    }
    let cleared = st.jobs.clear(vehicle_id.as_deref(), &keep)?;
    st.audit.info(format!("Jobs cleared: {cleared} finished job(s){}: {}", vehicle_id.as_ref().map(|v| format!(" of {v}")).unwrap_or_default(), c.by(c.user.as_deref())));
    Ok(Reply::json(json!({ "cleared": cleared })))
}

/// Core's routes, in index.js order.
pub fn register(r: &mut Router) {
    r.add(Method::GET, "/api/auth/me", Access::Public, me);
    r.add(Method::POST, "/api/auth/login", Access::Public, login);
    r.add(Method::POST, "/api/auth/2fa/code", Access::Public, two_factor_code);
    r.get("/api/auth/2fa", |c| {
        let u = c.user().to_string();
        Ok(Reply::json(json!({ "enabled": c.state.accounts.two_factor_on(&u)?, "recoveryLeft": c.state.accounts.recovery_left(&u)? })))
    });
    r.post("/api/auth/2fa/start", |c| {
        c.require_confirmed()?;
        Ok(Reply::json(c.state.accounts.start_totp(c.user())?))
    });
    r.post("/api/auth/2fa/enable", |c| {
        let recovery = c.state.accounts.enable_totp(c.user(), &js_string(c.field("code")))?;
        c.state.audit.warn(format!("Two-step sign-in turned on: {}", c.by(c.user.as_deref())));
        Ok(Reply::json(json!({ "recovery": recovery })))
    });
    r.post("/api/auth/2fa/disable", two_factor_off);
    r.get("/api/auth/sessions", sessions);
    r.post("/api/auth/sessions/:id/end", end_session);
    r.post("/api/auth/sessions-end-others", end_others);
    r.get("/api/accounts", |c| Ok(Reply::json(json!({ "accounts": c.state.accounts.list()? }))));
    r.post("/api/accounts", add_account);
    r.add(Method::PATCH, "/api/accounts/:name", Access::SignedIn, patch_account);
    r.add(Method::DELETE, "/api/accounts/:name", Access::SignedIn, delete_account);
    r.add(Method::POST, "/api/auth/setup", Access::Public, setup);
    r.post("/api/auth/logout", logout);
    r.post("/api/auth/confirm", confirm);
    r.post("/api/auth/password", change_password);
    r.get("/api/security", security);
    r.add(Method::PUT, "/api/security/hostnames", Access::SignedIn, set_hostnames);
    r.get("/api/security/ca.crt", ca_crt);
    r.get("/api/security/pq-ca.crt", pq_ca_crt);
    r.add(Method::PUT, "/api/security/post-quantum", Access::SignedIn, set_post_quantum);
    r.get("/api/security/access", |c| Ok(Reply::json(access_view(c)?)));
    r.add(Method::PUT, "/api/security/access", Access::SignedIn, put_access);
    r.post("/api/security/unban", unban);
    r.get("/api/logs", logs);
    r.post("/api/logs/clear", logs_clear);
    r.get("/api/logs/archive", |c| Ok(Reply::json(json!({ "archives": c.state.logger.archives() }))));
    r.get("/api/logs/archive/:name", |c| {
        let name = c.params.get("name").cloned().unwrap_or_default();
        let Some(text) = c.state.logger.archive_text(&name) else { return Err(HttpError::new(404, "No such archived log.")) };
        Reply::text_download(text, &format!("sentry-manager-{}", &name["manager-".len()..]))
    });
    r.get("/api/logs/download", |c| {
        let text = c.state.logger.file_text();
        Reply::text_download(text, &format!("sentry-manager-{}.log", &iso(super::db::now_ms())[..10]))
    });
    r.get("/api/logs/search", logs_search);
    r.get("/api/jobs", jobs);
    r.post("/api/jobs/clear", jobs_clear);
    // added after the Node server (tools/contract/frozen.js ADDED): What's new
    r.get("/api/changelog", super::changelog::get);
    r.post("/api/changelog/seen", super::changelog::seen);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::http::ConnInfo;
    use crate::core::state::AppState;
    use http_body_util::BodyExt;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A server of its own (DATA in a temporary folder, HTTPS off) with its admin signed in:
    /// the state, the session cookie and the folder.
    fn server(name: &str) -> (Arc<AppState>, String, PathBuf) {
        let dir = std::env::temp_dir().join(format!("lean-routes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let env = [("DATA_PATH", dir.to_string_lossy().into_owned()), ("TLS_MODE", "off".into()), ("UI_USERNAME", "admin".into()), ("UI_PASSWORD", "correct horse".into())];
        let config = crate::core::Config::from_map(env.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let st = AppState::open_with(config, super::super::log::Logger::with("error", 100, true, None, 1)).unwrap();
        super::super::server::install(&st, crate::core::router());
        let set = st.auth.login(&super::super::auth::ReqView { secure: false, cookie: "", agent: "" }, "admin", None).unwrap();
        (st, set.split(';').next().unwrap().to_string(), dir)
    }

    fn put(st: &Arc<AppState>, cookie: &str, path: &str, body: Value) -> Ctx {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::COOKIE, cookie.parse().unwrap());
        let conn = ConnInfo { peer: None, encrypted: false, device: false };
        Ctx { state: st.clone(), method: Method::PUT, raw_path: path.into(), path: path.into(), params: HashMap::new(), query: HashMap::new(), raw_query: None, headers, body: Some(body), user: Some("admin".into()), conn, client: "127.0.0.1".into(), secure: false }
    }

    /// A request from `client` (an address outside the home network can be banned), signed in
    /// as admin with `cookie` when given.
    fn from(st: &Arc<AppState>, cookie: Option<&str>, method: Method, path: &str, body: Value, client: &str) -> Ctx {
        let mut headers = axum::http::HeaderMap::new();
        if let Some(c) = cookie {
            headers.insert(header::COOKIE, c.parse().unwrap());
        }
        let conn = ConnInfo { peer: None, encrypted: false, device: false };
        let user = cookie.map(|_| "admin".to_string());
        Ctx { state: st.clone(), method, raw_path: path.into(), path: path.into(), params: HashMap::new(), query: HashMap::new(), raw_query: None, headers, body: Some(body), user, conn, client: client.into(), secure: false }
    }

    /// Writes matching `when` fail inside manager.db (as a failing disk would), every other write is kept.
    fn failing(st: &Arc<AppState>, name: &str, when: &str) {
        st.db.conn().execute_batch(&format!("CREATE TEMP TRIGGER {name} {when} BEGIN SELECT RAISE(ABORT, 'disk I/O error'); END;")).unwrap();
    }

    #[test]
    fn a_security_settings_save_that_was_not_kept_answers_500_and_changes_nothing() {
        let (st, cookie, dir) = server("access");
        let mut c = put(&st, &cookie, "/api/security/access", json!({ "bans": { "maxFailures": 5 } }));
        st.db.conn().execute_batch("PRAGMA query_only = ON").unwrap();
        let e = put_access(&mut c).err().expect("an error answer, not success");
        assert_eq!((e.status, e.explicit), (500, false), "500 Internal error, logged");
        assert_eq!(st.access.get()["bans"]["maxFailures"], 10, "the rules in force are the ones kept");
        st.db.conn().execute_batch("PRAGMA query_only = OFF").unwrap();
        assert_eq!(st.db.get(super::super::access::KEY_SETTINGS).unwrap(), None, "nothing was written");
        assert!(put_access(&mut c).is_ok());
        assert_eq!(st.access.get()["bans"]["maxFailures"], 5);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Two-step sign-in on (or off) for an account, as its record keeps it.
    fn two_step(st: &Arc<AppState>, name: &str, on: bool) {
        let totp = if on { json!({ "secret": "JBSWY3DPEHPK3PXP", "enabled": true }) } else { Value::Null };
        st.db.set(&format!("account:{name}"), &json!({ "role": "admin", "totp": totp })).unwrap();
    }

    fn rules(st: &Arc<AppState>, change: Value) {
        st.access.set(&super::super::access::validate(&change, &st.access.get()).unwrap()).unwrap();
    }

    #[test]
    fn two_step_sign_in_is_not_turned_off_where_that_would_sign_you_out() {
        let (st, cookie, dir) = server("2fa-off");
        let off = |client: &str| two_factor_off(&mut from(&st, Some(&cookie), Method::POST, "/api/auth/2fa/disable", json!({}), client));
        for rule in ["outside", "everyone"] {
            two_step(&st, "admin", true);
            rules(&st, json!({ "twoFactor": { "outside": rule == "outside", "everyone": rule == "everyone" } }));
            assert_eq!(off("203.0.113.5").err().expect("refused").status, 409, "{rule}");
            assert!(st.accounts.two_factor_on("admin").unwrap());
            assert!(off("192.168.1.5").is_ok(), "{rule}: at home it goes off");
            assert!(!st.accounts.two_factor_on("admin").unwrap());
        }
        two_step(&st, "admin", true);
        rules(&st, json!({ "twoFactor": { "outside": false, "everyone": false } }));
        assert!(off("203.0.113.5").is_ok(), "no rule needs it");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_older_page_never_undoes_another_admins_security_change() {
        let (st, cookie, dir) = server("access-older-page");
        let save = |body: Value| put_access(&mut from(&st, Some(&cookie), Method::PUT, "/api/security/access", body, "127.0.0.1"));
        rules(&st, json!({ "homeOnly": { "adminChanges": true }, "home": { "extra": ["198.51.100.0/24"] } }));
        // an older page sends only its own change
        assert!(save(json!({ "settings": { "bans": { "banMinutes": 30 } } })).is_ok());
        let now = st.access.get();
        assert_eq!(json!([now["homeOnly"]["adminChanges"], now["bans"]["banMinutes"]]), json!([true, 30]));
        // and its list only while it is still the one it started from
        let list = |was: Value| save(json!({ "settings": { "home": { "extra": ["203.0.113.0/24"] } }, "was": { "homeExtra": was } }));
        assert_eq!(list(json!([])).err().expect("refused").status, 409);
        assert_eq!(st.access.get(), now, "nothing changed");
        assert!(list(json!(["198.51.100.0/24"])).is_ok());
        assert_eq!(st.access.get()["home"]["extra"], json!(["203.0.113.0/24"]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn removing_the_home_range_you_come_through_is_refused_when_it_would_lock_you_out() {
        let (st, cookie, dir) = server("home-range");
        let save = |body: Value, client: &str| put_access(&mut from(&st, Some(&cookie), Method::PUT, "/api/security/access", body, client));
        let refused = |body: Value| {
            let before = st.access.get();
            assert_eq!(save(body.clone(), "100.64.0.5").err().expect("refused").status, 409, "{body}");
            assert_eq!(st.access.get(), before, "nothing changed");
        };
        rules(&st, json!({ "home": { "tailscale": true }, "twoFactor": { "outside": true } }));
        refused(json!({ "home": { "tailscale": false } }));
        // both in one save
        rules(&st, json!({ "twoFactor": { "outside": false } }));
        refused(json!({ "home": { "tailscale": false }, "twoFactor": { "outside": true } }));
        // admin changes only from home: it could not be undone from there
        refused(json!({ "home": { "tailscale": false }, "homeOnly": { "adminChanges": true } }));
        // from an address that stays at home it is saved
        assert!(save(json!({ "home": { "tailscale": false }, "twoFactor": { "outside": true } }), "192.168.1.5").is_ok());
        // with two-step sign-in the range may go
        rules(&st, json!({ "home": { "tailscale": true } }));
        two_step(&st, "admin", true);
        assert!(save(json!({ "home": { "tailscale": false } }), "100.64.0.5").is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_name_typed_with_another_case_or_a_blank_signs_in_to_its_account_and_keeps_its_two_step_code() {
        let (st, cookie, dir) = server("name-case");
        let add = |name: &str| add_account(&mut from(&st, Some(&cookie), Method::POST, "/api/accounts", json!({ "username": name, "password": "correct horse", "role": "viewer" }), "127.0.0.1"));
        let sign_in = |name: &str, password: &str| login(&mut from(&st, None, Method::POST, "/api/auth/login", json!({ "username": name, "password": password }), "192.168.1.5"));
        let body = |r: Result<Reply, HttpError>| match r {
            Ok(Reply::Json(v, _)) => v,
            Ok(_) => panic!("not JSON"),
            Err(e) => panic!("{} {}", e.status, e.message),
        };
        add("kyle").unwrap();
        assert_eq!(add("KYLE").err().expect("refused").status, 409);
        assert_eq!(body(sign_in(" Kyle ", "correct horse")), json!({ "ok": true }));
        assert_eq!(st.db.sessions_for("kyle").unwrap().len(), 1, "the session is the stored account's");
        assert!(st.db.sessions_for("Kyle").unwrap().is_empty());
        two_step(&st, "kyle", true);
        assert_eq!(body(sign_in(" Kyle ", "correct horse"))["twoFactor"], true, "the code is still asked for");
        assert_eq!(st.db.sessions_for("kyle").unwrap().len(), 1, "no session before the code");
        two_step(&st, "kyle", false);
        // two such accounts from before: each signs in by its exact name
        st.auth.set_password("Kyle", "another horse").unwrap();
        assert_eq!(body(sign_in("Kyle", "another horse")), json!({ "ok": true }));
        assert_eq!(body(sign_in("kyle", "correct horse")), json!({ "ok": true }));
        // a wrong password and a name nobody has answer the same
        let (a, b) = (sign_in("kyle", "wrong horse").err().unwrap(), sign_in("nobody", "wrong horse").err().unwrap());
        assert_eq!((a.status, a.message), (b.status, b.message));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_password_change_ends_a_sign_in_that_waits_for_its_code_and_every_other_session() {
        let (st, cookie, dir) = server("password-change");
        st.auth.login(&super::super::auth::ReqView { secure: false, cookie: "", agent: "" }, "admin", None).unwrap();
        let hash = st.auth.verify("admin", Some("correct horse")).unwrap().unwrap();
        let token = st.accounts.start_pending("admin", &hash);
        let secret = "JBSWY3DPEHPK3PXP";
        two_step(&st, "admin", true);
        let mut c = from(&st, Some(&cookie), Method::POST, "/api/auth/password", json!({ "current": "correct horse", "next": "another horse" }), "127.0.0.1");
        assert!(change_password(&mut c).is_ok());
        assert_eq!(st.db.sessions_for("admin").unwrap().len(), 1, "only the one that made the change");
        // the code is right, the password it was started with is not any more
        let code = super::super::accounts::totp(secret, super::super::db::now_ms() / 1000 / 30);
        let waiting = format!("{}={token}", st.auth.pending_cookie_name());
        let mut c = from(&st, Some(&waiting), Method::POST, "/api/auth/2fa/code", json!({ "code": code }), "192.168.1.5");
        assert_eq!(two_factor_code(&mut c).err().expect("refused").status, 401);
        assert_eq!(st.db.sessions_for("admin").unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recovery_works_from_the_same_device_while_authenticator_codes_wait() {
        let (st, _, dir) = server("recovery-wait");
        let secret = st.accounts.start_totp("admin").unwrap()["secret"].as_str().unwrap().to_string();
        let first = super::super::accounts::totp(&secret, super::super::db::now_ms() / 30_000);
        let recovery = st.accounts.enable_totp("admin", &first).unwrap();
        let hash = st.auth.verify("admin", Some("correct horse")).unwrap().unwrap();
        let attempt = |client: &str, code: &str| {
            let waiting = format!("{}={}", st.auth.pending_cookie_name(), st.accounts.start_pending("admin", &hash));
            two_factor_code(&mut from(&st, Some(&waiting), Method::POST, "/api/auth/2fa/code", json!({ "code": code }), client)).map(|_| 200).unwrap_or_else(|e| e.status)
        };
        let home = "192.168.1.50";
        for client in ["192.168.1.51", home] {
            for _ in 0..5 {
                assert_eq!(attempt(client, "wrong"), 401);
            }
        }
        assert_eq!(attempt(home, "wrong"), 429);
        assert_eq!(attempt("192.168.1.52", "wrong"), 429);
        assert_eq!(attempt(home, &recovery[0]), 200);
        assert_eq!(st.accounts.recovery_left("admin").unwrap(), 9);
        assert_eq!(attempt(home, &recovery[0]), 401, "one use only");
        for _ in 0..4 {
            assert_eq!(attempt(home, &recovery[0]), 401);
        }
        assert_eq!(attempt(home, &recovery[1]), 429, "recovery guesses have their own limit");
        assert_eq!(st.accounts.recovery_left("admin").unwrap(), 9);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn many_wrong_codes_make_the_account_wait_from_every_address_and_raise_an_alert() {
        let (st, _cookie, dir) = server("wrong-codes");
        two_step(&st, "admin", true);
        let hash = st.auth.verify("admin", Some("correct horse")).unwrap().unwrap();
        // (no digits: never the right code by chance)
        let wrong = |client: &str| {
            let waiting = format!("{}={}", st.auth.pending_cookie_name(), st.accounts.start_pending("admin", &hash));
            two_factor_code(&mut from(&st, Some(&waiting), Method::POST, "/api/auth/2fa/code", json!({ "code": "wrong" }), client)).err().expect("refused").status
        };
        for i in 0..CODE_TRIES {
            assert!(st.notes.list(true, 10, None).unwrap().is_empty());
            assert_eq!(wrong(&format!("192.168.1.{}", i + 10)), 401);
        }
        let open = st.notes.list(true, 10, None).unwrap();
        assert_eq!((open.len(), open[0]["kind"].as_str()), (1, Some("security")));
        assert!(!open[0].to_string().contains("admin"), "every account sees it: {}", open[0]);
        assert_eq!(wrong("192.168.1.99"), 429);
        // one device's addresses in an IPv6 network count as one
        let sign_in = |client: &str| login(&mut from(&st, None, Method::POST, "/api/auth/login", json!({ "username": "nobody", "password": "wrong horse" }), client)).err().unwrap().status;
        for i in 1..=5 {
            assert_eq!(sign_in(&format!("fd00:1:2:3::{i}")), 401);
        }
        assert_eq!(sign_in("fd00:1:2:3::99"), 429);
        assert_eq!(sign_in("fd00:1:2:4::1"), 401);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_alert_is_dismissed_from_home_only_while_admin_changes_are() {
        let (st, cookie, dir) = server("dismiss-home");
        let dismiss = |client: &'static str| {
            let peer = Some(format!("{client}:40000").parse().unwrap());
            let req = axum::http::Request::builder()
                .method("POST")
                .uri("/api/notifications/5/dismiss")
                .header(header::HOST, "127.0.0.1:9000")
                .header("x-requested-with", "sentry-six-manager")
                .header(header::COOKIE, cookie.as_str())
                .body(axum::body::Body::from("{}"))
                .unwrap();
            super::super::server::dispatch(st.clone(), req, ConnInfo { peer, encrypted: false, device: false })
        };
        let home_only = |r: axum::http::Response<axum::body::Body>| async move {
            let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
            v["code"] == "HOME_NETWORK_ONLY"
        };
        // (core's routes alone: past the rules it is a 404 here)
        assert!(!home_only(dismiss("203.0.113.5").await).await);
        for rule in ["adminChanges", "adminPages"] {
            rules(&st, json!({ "homeOnly": { "adminChanges": rule == "adminChanges", "adminPages": rule == "adminPages" } }));
            assert!(home_only(dismiss("203.0.113.5").await).await, "{rule}");
            assert!(!home_only(dismiss("192.168.1.5").await).await, "{rule}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_logs_leave_the_can_lines_out_and_scope_can_gives_only_those() {
        let dir = std::env::temp_dir().join(format!("lean-routes-can-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let env = [("DATA_PATH", dir.to_string_lossy().into_owned()), ("TLS_MODE", "off".into())];
        let config = crate::core::Config::from_map(env.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let log = super::super::log::Logger::with("debug", 100, true, Some(dir.join("logs").join("manager.log")), 5 * 1024 * 1024);
        let st = AppState::open_with(config, log).unwrap();
        st.logger.scope("server").error("The share was not received");
        for i in 0..5 {
            st.logger.scope("can").error(format!("CAN Bridge: received {i}"));
        }
        let get = |q: &[(&str, &str)]| {
            let mut c = from(&st, None, Method::GET, "/api/logs", Value::Null, "127.0.0.1");
            c.query = q.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            c
        };
        let lines = |r: Result<Reply, HttpError>| match r {
            Ok(Reply::Json(v, _)) => v["lines"].as_array().unwrap().iter().map(|l| format!("{} {}", l["scope"].as_str().unwrap(), l["message"].as_str().unwrap())).collect::<Vec<_>>(),
            _ => panic!("not JSON"),
        };
        let can: Vec<String> = (0..5).rev().map(|i| format!("can CAN Bridge: received {i}")).collect();
        // (the limit counts what is shown)
        for level in ["all", "problems"] {
            assert_eq!(lines(logs(&mut get(&[("level", level), ("limit", "1")]))), ["server The share was not received"]);
            assert_eq!(lines(logs(&mut get(&[("level", level), ("scope", "can")]))), can, "newest first");
        }
        // a page that names the answer it has is told when nothing is new
        let answer = |known: &str| match logs(&mut get(&[("level", "all"), ("known", known)])) {
            Ok(Reply::Json(v, _)) => v,
            _ => panic!("not JSON"),
        };
        let first = answer("");
        let n = first["lines"].as_array().unwrap().len();
        assert!(n >= 1);
        let mark = first["mark"].as_str().unwrap();
        assert_eq!(answer(mark), json!({ "same": true, "mark": mark }));
        st.logger.scope("server").warn("another one");
        let next = answer(mark);
        assert_eq!((next["lines"][0]["message"].as_str(), next["lines"].as_array().unwrap().len()), (Some("another one"), n + 1), "newest first");
        assert_ne!(next["mark"], first["mark"]);
        let plain = |q: &[(&str, &str)]| match logs(&mut get(q)) {
            Ok(Reply::Json(v, _)) => v,
            _ => panic!("not JSON"),
        };
        assert!(plain(&[]).get("mark").is_none() && plain(&[("scope", "can"), ("known", "")]).get("mark").is_none());
        assert_eq!(lines(logs_search(&mut get(&[("q", "received")]))), ["server The share was not received"]);
        assert_eq!(lines(logs_search(&mut get(&[("q", "received"), ("scope", "can")]))), can);
        let mut texts = Vec::new();
        for scope in ["", "can"] {
            let Ok(Reply::Raw(r)) = logs_search(&mut get(&[("q", "received"), ("download", "1"), ("scope", scope)])) else { panic!("not a download") };
            texts.push(String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap());
        }
        // From and To as times with their zone (the browser's own day): the file is named by the days
        let now = chrono::Utc::now();
        let time = |hours: i64| (now + chrono::Duration::hours(hours)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let (before, after, long_ago) = (time(-1), time(1), time(-2));
        assert_eq!(lines(logs_search(&mut get(&[("q", "received"), ("from", before.as_str()), ("to", after.as_str())]))), ["server The share was not received"]);
        assert!(lines(logs_search(&mut get(&[("q", "received"), ("to", long_ago.as_str())]))).is_empty());
        let Ok(Reply::Raw(r)) = logs_search(&mut get(&[("from", before.as_str()), ("to", after.as_str()), ("download", "1")])) else { panic!("not a download") };
        assert_eq!(r.headers()[header::CONTENT_DISPOSITION], format!("attachment; filename=\"sentry-manager-{}-to-{}.log\"", &before[..10], &after[..10]).as_str());
        assert!(texts[0].contains("[server]") && !texts[0].contains("[can]"), "{}", texts[0]);
        assert_eq!((texts[1].lines().count(), texts[1].matches("[can]").count()), (5, 5), "{}", texts[1]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_session_that_cannot_be_read_answers_500_not_signed_out() {
        let (st, cookie, dir) = server("session");
        let me = || {
            let req = axum::http::Request::builder().uri("/api/auth/me").header(header::HOST, "127.0.0.1:9000").header(header::COOKIE, cookie.as_str()).body(axum::body::Body::empty()).unwrap();
            super::super::server::dispatch(st.clone(), req, ConnInfo { peer: None, encrypted: false, device: false })
        };
        let body = |r: axum::http::Response<axum::body::Body>| async move { serde_json::from_slice::<Value>(&r.into_body().collect().await.unwrap().to_bytes()).unwrap() };
        let ok = me().await;
        assert_eq!(ok.status(), 200);
        assert_eq!(body(ok).await["user"], "admin");
        st.db.conn().execute_batch("DROP TABLE sessions").unwrap();
        let failed = me().await;
        assert_eq!(failed.status(), 500);
        assert_eq!(body(failed).await, json!({ "error": "Internal error" }), "not a signed-out answer (user null): the sessions could not be read");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_account_whose_role_cannot_be_kept_is_not_made_at_all() {
        let (st, cookie, dir) = server("add-account");
        // (its record cannot be written, nor can an account be deleted afterwards)
        failing(&st, "no_record", "BEFORE INSERT ON settings WHEN NEW.key = 'account:watcher'");
        failing(&st, "no_delete", "BEFORE DELETE ON users");
        let mut c = from(&st, Some(&cookie), Method::POST, "/api/accounts", json!({ "username": "watcher", "password": "correct horse", "role": "viewer" }), "127.0.0.1");
        let e = add_account(&mut c).err().expect("an error answer");
        assert_eq!(e.status, 500);
        assert!(st.db.get_user("watcher").unwrap().is_none(), "no account without its role (it would be an admin)");
        assert_eq!(st.accounts.list().unwrap().len(), 1);
        st.db.conn().execute_batch("DROP TRIGGER no_record; DROP TRIGGER no_delete").unwrap();
        add_account(&mut c).unwrap();
        assert_eq!(st.accounts.role_of(Some("watcher")).unwrap().as_deref(), Some("viewer"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_removed_account_takes_its_record_with_it_or_stays_whole() {
        let (st, cookie, dir) = server("remove-account");
        add_account(&mut from(&st, Some(&cookie), Method::POST, "/api/accounts", json!({ "username": "watcher", "password": "correct horse", "role": "viewer" }), "127.0.0.1")).unwrap();
        st.auth.login(&super::super::auth::ReqView { secure: false, cookie: "", agent: "" }, "watcher", None).unwrap();
        // (the record cannot be cleared)
        failing(&st, "no_clear", "BEFORE UPDATE ON settings WHEN NEW.key = 'account:watcher'");
        let mut c = from(&st, Some(&cookie), Method::DELETE, "/api/accounts/watcher", Value::Null, "127.0.0.1");
        c.params.insert("name".into(), "watcher".into());
        assert_eq!(delete_account(&mut c).err().expect("an error answer").status, 500);
        assert!(st.db.get_user("watcher").unwrap().is_some(), "not gone without its record");
        assert_eq!(st.db.sessions_for("watcher").unwrap().len(), 1);
        assert_eq!(st.db.get("account:watcher").unwrap(), Some(json!({ "role": "viewer" })));
        st.db.conn().execute_batch("DROP TRIGGER no_clear").unwrap();
        delete_account(&mut c).unwrap();
        assert!(st.db.get_user("watcher").unwrap().is_none());
        assert_eq!(st.db.get("account:watcher").unwrap(), Some(Value::Null), "the record goes with it: an account made later of that name starts fresh");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_ban_that_cannot_be_saved_answers_500_and_holds_until_a_restart() {
        let (st, _cookie, dir) = server("ban-unsaved");
        st.access.set(&super::super::access::validate(&json!({ "bans": { "maxFailures": 3 } }), &st.access.get()).unwrap()).unwrap();
        st.db.conn().execute_batch("PRAGMA query_only = ON").unwrap();
        let wrong = || from(&st, None, Method::POST, "/api/auth/login", json!({ "username": "admin", "password": "wrong horse" }), "203.0.113.7");
        for _ in 0..2 {
            assert_eq!(login(&mut wrong()).err().unwrap().status, 401);
        }
        let e = login(&mut wrong()).err().unwrap();
        assert_eq!(e.status, 500, "not the ban answer (429) for a ban that was not saved");
        assert!(st.access.banned("203.0.113.7").is_some(), "it holds in memory");
        assert_eq!(login(&mut wrong()).err().unwrap().status, 429);
        st.db.conn().execute_batch("PRAGMA query_only = OFF").unwrap();
        let restarted = super::super::access::Access::new(st.db.clone(), None).unwrap();
        assert!(restarted.banned("203.0.113.7").is_none(), "what a restart would know");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_banned_session_that_cannot_be_signed_out_answers_500() {
        let (st, cookie, dir) = server("ban-session");
        st.access.set(&super::super::access::validate(&json!({ "bans": { "maxFailures": 3 } }), &st.access.get()).unwrap()).unwrap();
        // (the ban is saved; the session cannot be removed)
        failing(&st, "no_signout", "BEFORE DELETE ON sessions");
        let wrong = || from(&st, Some(&cookie), Method::POST, "/api/auth/confirm", json!({ "password": "wrong horse" }), "203.0.113.8");
        for _ in 0..2 {
            assert_eq!(confirm(&mut wrong()).err().unwrap().status, 401);
        }
        let e = confirm(&mut wrong()).err().unwrap();
        assert_eq!(e.status, 500, "not the ban answer while the session still works from another address");
        assert!(st.access.banned("203.0.113.8").is_some());
        assert_eq!(st.db.sessions_for("admin").unwrap().len(), 1);
        st.db.conn().execute_batch("DROP TRIGGER no_signout").unwrap();
        let restarted = super::super::access::Access::new(st.db.clone(), None).unwrap();
        assert!(restarted.banned("203.0.113.8").is_some(), "the ban itself was saved");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_session_whose_ban_could_not_be_saved_is_not_signed_out() {
        let (st, cookie, dir) = server("ban-unsaved-session");
        st.access.set(&super::super::access::validate(&json!({ "bans": { "maxFailures": 3 } }), &st.access.get()).unwrap()).unwrap();
        // (the ban cannot be saved; sessions can still be removed)
        failing(&st, "no_ban_insert", "BEFORE INSERT ON settings WHEN NEW.key = 'security:bans'");
        failing(&st, "no_ban_update", "BEFORE UPDATE ON settings WHEN NEW.key = 'security:bans'");
        let wrong = || from(&st, Some(&cookie), Method::POST, "/api/auth/confirm", json!({ "password": "wrong horse" }), "203.0.113.9");
        for _ in 0..2 {
            assert_eq!(confirm(&mut wrong()).err().unwrap().status, 401);
        }
        assert_eq!(confirm(&mut wrong()).err().unwrap().status, 500);
        assert!(st.access.banned("203.0.113.9").is_some(), "it holds in memory");
        assert_eq!(st.db.sessions_for("admin").unwrap().len(), 1, "not signed out for a ban that was not saved");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_start_whose_accounts_or_security_settings_cannot_be_read_names_them_and_stops() {
        let (st, _cookie, dir) = server("start-unreadable");
        let reopen = || {
            let env = [("DATA_PATH", dir.to_string_lossy().into_owned()), ("TLS_MODE", "off".into())];
            let config = crate::core::Config::from_map(env.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
            AppState::open_with(config, super::super::log::Logger::with("error", 100, true, None, 1)).err()
        };
        // (a view of a table that is gone: CREATE TABLE IF NOT EXISTS leaves it, and every read fails)
        st.db.conn().execute_batch("ALTER TABLE users RENAME TO users_kept; CREATE TABLE gone (x); CREATE VIEW users AS SELECT * FROM gone; DROP TABLE gone;").unwrap();
        assert_eq!(reopen().as_deref(), Some("The accounts could not be read: manager.db: no such table: main.gone"), "no setup code, no start");
        st.db.conn().execute_batch("DROP VIEW users; ALTER TABLE users_kept RENAME TO users; ALTER TABLE settings RENAME TO settings_kept; CREATE TABLE gone (x); CREATE VIEW settings AS SELECT * FROM gone; DROP TABLE gone;").unwrap();
        assert_eq!(reopen().as_deref(), Some("The security settings could not be read: manager.db: no such table: main.gone"), "no start without its bans and rules");
        let _ = std::fs::remove_dir_all(dir);
    }
}
