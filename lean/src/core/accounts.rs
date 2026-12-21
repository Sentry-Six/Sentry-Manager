//! Accounts beyond the first (server/accounts.js): roles (admin, or viewer:
//! watch-only), two-step sign-in (TOTP, RFC 6238, with ten one-time recovery
//! codes) and pending sign-ins. Everything is kept where Node keeps it: the
//! setting `account:<name>` holds `{ role, totp, totpSetup, recovery, recoveryV }`.

use super::auth::{random_bytes, refuse, same, sha256_hex, Refusal};
use super::db::{now_ms, Db, DbError};
use hmac::{Hmac, Mac};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const B32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const STEP: i64 = 30;
pub const ROLES: [&str; 2] = ["admin", "viewer"];

pub fn base32(buf: &[u8]) -> String {
    let (mut bits, mut value, mut out) = (0u32, 0u32, String::new());
    for b in buf {
        value = (value << 8) | *b as u32;
        bits += 8;
        while bits >= 5 {
            out.push(B32[((value >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((value << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn unbase32(text: &str) -> Vec<u8> {
    let (mut bits, mut value, mut out) = (0u32, 0u32, Vec::new());
    for c in text.to_uppercase().bytes().filter(|c| c.is_ascii_uppercase() || (b'2'..=b'7').contains(c)) {
        value = (value << 5) | B32.iter().position(|x| *x == c).unwrap_or(0) as u32;
        bits += 5;
        if bits >= 8 {
            out.push(((value >> (bits - 8)) & 255) as u8);
            bits -= 8;
        }
    }
    out
}

/// The 6-digit code of a secret for a time step.
pub fn totp(secret: &str, counter: i64) -> String {
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&unbase32(secret)).expect("hmac");
    mac.update(&(counter as u64).to_be_bytes());
    let h = mac.finalize().into_bytes();
    let o = (h[h.len() - 1] & 15) as usize;
    let n = (u32::from_be_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]) & 0x7fff_ffff) % 1_000_000;
    format!("{n:06}")
}

/// The time step a code matches (this one, or one before or after), or None.
pub fn match_totp(secret: &str, code: &str, now: i64) -> Option<i64> {
    let given: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if given.len() != 6 {
        return None;
    }
    let c = (now as f64 / 1000.0 / STEP as f64).floor() as i64;
    [0, -1, 1].into_iter().map(|d| c + d).find(|step| same(totp(secret, *step).as_bytes(), given.as_bytes()))
}

/// encodeURIComponent
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A recovery code as kept: its hex letters and digits only.
pub fn recovery_key(code: &str) -> String {
    code.to_lowercase().chars().filter(|c| c.is_ascii_hexdigit()).collect()
}

/// A JSON body field as a string, as String(x) would give it in Node (null and undefined are "").
pub fn js_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => super::http::js_number_text(n),
        Some(Value::Array(a)) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(Some(x)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

#[derive(Debug, Clone)]
struct Pending {
    username: String,
    until: i64,
    tries: u32,
}

pub struct Accounts {
    db: Arc<Db>,
    issuer: String,
    pending: Mutex<HashMap<String, Pending>>,
    /// held across each read-change-write of an account's record, so two at once (the same
    /// code or recovery code sent twice) cannot both pass or undo each other's write
    records: Mutex<()>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
}

fn meta_key(u: &str) -> String {
    format!("account:{u}")
}

/// Where an account's Viewer dashboards are kept (ui/mod.rs).
fn dash_key(u: &str) -> String {
    format!("dash:{u}")
}

/// Which notifications a watch-only account read (ops/notes.rs read_key).
fn read_key(u: &str) -> String {
    format!("notify-read:{u}")
}

/// The JSON an /api/accounts answer lists.
pub fn account_json(username: &str, created_at: i64, role: &str, two_factor: bool) -> Value {
    json!({ "username": username, "createdAt": created_at, "role": role, "twoFactor": two_factor })
}

impl Accounts {
    pub fn new(db: Arc<Db>) -> Accounts {
        Accounts::with_clock(db, Box::new(now_ms))
    }

    pub fn with_clock(db: Arc<Db>, now: Box<dyn Fn() -> i64 + Send + Sync>) -> Accounts {
        Accounts { db, issuer: "Sentry Manager".into(), pending: Mutex::new(HashMap::new()), records: Mutex::new(()), now }
    }

    /// `{ role: 'admin', ...stored }`; an error when the account's record cannot be read
    /// (never the defaults: they would make any account an admin without two-step sign-in).
    fn meta(&self, u: &str) -> Result<Map<String, Value>, DbError> {
        let mut m = Map::new();
        m.insert("role".into(), json!("admin"));
        if let Some(Value::Object(stored)) = self.db.get(&meta_key(u))? {
            for (k, v) in stored {
                m.insert(k, v);
            }
        }
        Ok(m)
    }

    fn set_meta(&self, u: &str, m: &Map<String, Value>) -> Result<(), DbError> {
        self.db.set(&meta_key(u), &Value::Object(m.clone()))
    }

    pub fn role_of(&self, username: Option<&str>) -> Result<Option<String>, DbError> {
        let Some(u) = username.filter(|u| !u.is_empty()) else { return Ok(None) };
        let r = self.meta(u)?.get("role").and_then(Value::as_str).map(String::from);
        Ok(Some(match r {
            Some(r) if ROLES.contains(&r.as_str()) => r,
            _ => "admin".into(),
        }))
    }

    pub fn is_admin(&self, username: &str) -> Result<bool, DbError> {
        Ok(self.role_of(Some(username))?.as_deref() == Some("admin"))
    }

    pub fn list(&self) -> Result<Vec<Value>, DbError> {
        let mut out = Vec::new();
        for (u, created) in self.db.list_users()? {
            out.push(account_json(&u, created, &self.role_of(Some(&u))?.unwrap_or_default(), self.two_factor_on(&u)?));
        }
        Ok(out)
    }

    fn admins(&self) -> Result<usize, DbError> {
        Ok(self.list()?.iter().filter(|u| u["role"] == "admin").count())
    }

    pub fn set_role(&self, username: &str, role: &str) -> Result<(), Refusal> {
        if !ROLES.contains(&role) {
            return Err(refuse(400, "The role is admin or viewer."));
        }
        if self.db.get_user(username)?.is_none() {
            return Err(refuse(404, "No such account."));
        }
        if role != "admin" && self.is_admin(username)? && self.admins()? <= 1 {
            return Err(refuse(409, "There must be one admin left: make another account admin first."));
        }
        let _one = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.meta(username)?;
        m.insert("role".into(), json!(role));
        self.set_meta(username, &m)?;
        Ok(())
    }

    pub fn remove(&self, username: &str) -> Result<(), Refusal> {
        if self.db.get_user(username)?.is_none() {
            return Err(refuse(404, "No such account."));
        }
        if self.is_admin(username)? && self.admins()? <= 1 {
            return Err(refuse(409, "The last admin cannot be removed."));
        }
        // (its record goes with it: a later account of that name never takes its role or two-step secret)
        self.db.delete_user_with(username, &[(&meta_key(username), &Value::Null)])?;
        // (and its Viewer dashboards and read notifications; what could not be cleared goes when
        // the name is used again)
        let _ = self.db.del(&dash_key(username));
        let _ = self.db.del(&read_key(username));
        Ok(())
    }

    /// The record a new account starts with, as (setting key, value): only its role (never one
    /// left behind by an account of that name). Refused for an unknown role.
    pub fn first_record(&self, username: &str, role: &str) -> Result<(String, Value), Refusal> {
        if !ROLES.contains(&role) {
            return Err(refuse(400, "The role is admin or viewer."));
        }
        // (what a removed account of that name left, also one removed before it went with it)
        self.db.del(&dash_key(username))?;
        self.db.del(&read_key(username))?;
        Ok((meta_key(username), json!({ "role": role })))
    }

    // ---- what's new
    /// The newest build whose changes this account has seen (What's new), None before the first.
    pub fn changelog_seen(&self, username: &str) -> Result<Option<u64>, DbError> {
        Ok(self.meta(username)?.get("changelogSeen").and_then(Value::as_u64).filter(|n| *n > 0))
    }

    /// Records that this account has seen the changes up to `build` (never goes back); the newest seen.
    pub fn set_changelog_seen(&self, username: &str, build: u64, current: Option<u64>) -> Result<u64, DbError> {
        let _one = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.meta(username)?;
        let was = m.get("changelogSeen").and_then(Value::as_u64).unwrap_or(0);
        if build <= was && current.is_none_or(|n| was <= n) {
            return Ok(was);
        }
        m.insert("changelogSeen".into(), json!(build));
        self.set_meta(username, &m)?;
        Ok(build)
    }

    // ---- two-step sign-in
    /// A new secret to scan or type (not on until confirmed with a code): { secret, uri }.
    pub fn start_totp(&self, username: &str) -> Result<Value, DbError> {
        let secret = base32(&random_bytes(20));
        let _one = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.meta(username)?;
        m.insert("totpSetup".into(), json!({ "secret": secret, "at": (self.now)() }));
        self.set_meta(username, &m)?;
        let label = encode_uri_component(&format!("{}:{username}", self.issuer));
        let uri = format!("otpauth://totp/{label}?secret={secret}&issuer={}&algorithm=SHA1&digits=6&period={STEP}", encode_uri_component(&self.issuer));
        Ok(json!({ "secret": secret, "uri": uri }))
    }

    /// Turn it on with the first code; returns the recovery codes (shown once).
    pub fn enable_totp(&self, username: &str, code: &str) -> Result<Vec<String>, Refusal> {
        let _one = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.meta(username)?;
        let setup = m.get("totpSetup").and_then(Value::as_object).cloned();
        let now = (self.now)();
        // (`now() - setup.at > 15 min`: a missing time compares as NaN, so it passes, as in Node)
        let Some(setup) = setup.filter(|s| !(now as f64 - s.get("at").and_then(Value::as_f64).unwrap_or(f64::NAN) > 15.0 * 60.0 * 1000.0)) else {
            return Err(refuse(400, "Start again: the set-up waited too long."));
        };
        let secret = setup.get("secret").and_then(Value::as_str).unwrap_or("").to_string();
        let Some(step) = match_totp(&secret, code, now) else {
            return Err(refuse(400, "That code is not right. Check the phone's clock, and use the newest code."));
        };
        let recovery: Vec<String> = (0..10)
            .map(|_| {
                let h = super::auth::hex(&random_bytes(5));
                format!("{}-{}", &h[..5], &h[5..])
            })
            .collect();
        m.shift_remove("totpSetup");
        m.insert("totp".into(), json!({ "secret": secret, "enabled": true, "last": step }));
        m.insert("recovery".into(), json!(recovery.iter().map(|c| sha256_hex(&recovery_key(c))).collect::<Vec<_>>()));
        m.insert("recoveryV".into(), json!(2));
        self.set_meta(username, &m)?;
        Ok(recovery)
    }

    pub fn disable_totp(&self, username: &str) -> Result<(), DbError> {
        let _one = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.meta(username)?;
        for k in ["totp", "totpSetup", "recovery"] {
            m.shift_remove(k);
        }
        self.set_meta(username, &m)
    }

    pub fn two_factor_on(&self, username: &str) -> Result<bool, DbError> {
        Ok(self.meta(username)?.get("totp").and_then(|t| t.get("enabled")).is_some_and(truthy))
    }

    /// A code (or a recovery code) for this account; each is used once (a code whose use
    /// could not be kept is an error, not a right code: it could be used again).
    pub fn verify_code(&self, username: &str, code: &str) -> Result<bool, DbError> {
        let _one = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.meta(username)?;
        let Some(totp) = m.get("totp").and_then(Value::as_object).cloned() else { return Ok(false) };
        if !totp.get("enabled").is_some_and(truthy) {
            return Ok(false);
        }
        let secret = totp.get("secret").and_then(Value::as_str).unwrap_or("");
        if let Some(step) = match_totp(secret, code, (self.now)()) {
            let last = totp.get("last").and_then(Value::as_f64).unwrap_or(-1.0);
            if (step as f64) <= last {
                return Ok(false);
            }
            let mut t = totp.clone();
            t.insert("last".into(), json!(step));
            m.insert("totp".into(), Value::Object(t));
            self.set_meta(username, &m)?;
            return Ok(true);
        }
        // codes kept before recoveryV 2 were hashed with the dash
        let given = recovery_key(code);
        if given.len() != 10 {
            return Ok(false);
        }
        let h = if m.get("recoveryV") == Some(&json!(2)) { sha256_hex(&given) } else { sha256_hex(&format!("{}-{}", &given[..5], &given[5..])) };
        let mut rest: Vec<Value> = m.get("recovery").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(i) = rest.iter().position(|x| x.as_str() == Some(h.as_str())) else { return Ok(false) };
        rest.remove(i);
        m.insert("recovery".into(), Value::Array(rest));
        self.set_meta(username, &m)?;
        Ok(true)
    }

    pub fn recovery_left(&self, username: &str) -> Result<usize, DbError> {
        Ok(self.meta(username)?.get("recovery").and_then(Value::as_array).map_or(0, Vec::len))
    }

    // ---- pending sign-ins (password right, code still to come)
    pub fn start_pending(&self, username: &str) -> String {
        let token = super::auth::base64url(&random_bytes(24));
        let now = (self.now)();
        let mut p = self.pending.lock().unwrap();
        p.insert(sha256_hex(&token), Pending { username: username.to_string(), until: now + 5 * 60 * 1000, tries: 0 });
        p.retain(|_, v| v.until >= now);
        token
    }

    pub fn pending_user(&self, token: Option<&str>) -> Option<String> {
        let t = token?;
        let p = self.pending.lock().unwrap();
        p.get(&sha256_hex(t)).filter(|x| x.until > (self.now)()).map(|x| x.username.clone())
    }

    /// The code for a pending sign-in: the user name when right; five wrong ones end it.
    /// The error's bool: whether the pending sign-in is over (its cookie goes). A code that
    /// could not be checked (the database failed) is a 500 refusal, not a wrong code.
    pub fn finish_pending(&self, token: Option<&str>, code: &str) -> Result<String, (Refusal, bool)> {
        let waited = || Err((refuse(401, "The sign-in waited too long: sign in again."), true));
        let Some(key) = token.map(sha256_hex) else { return waited() };
        // the try is counted before the code is checked, so requests sent at once get five
        // checks in all, not five each
        let (username, tries) = {
            let mut map = self.pending.lock().unwrap();
            let Some(x) = map.get_mut(&key).filter(|p| p.until >= (self.now)()) else { return waited() };
            if x.tries >= 5 {
                map.remove(&key);
                return Err((refuse(401, "Too many wrong codes: sign in again."), true));
            }
            x.tries += 1;
            (x.username.clone(), x.tries)
        };
        let right = match self.verify_code(&username, code) {
            Ok(r) => r,
            Err(e) => {
                // (not checked: the try is given back)
                if let Some(x) = self.pending.lock().unwrap().get_mut(&key) {
                    x.tries = x.tries.saturating_sub(1);
                }
                return Err((Refusal::from(e), false));
            }
        };
        if !right {
            if tries >= 5 {
                self.pending.lock().unwrap().remove(&key);
            }
            return Err((refuse(401, if tries >= 5 { "Too many wrong codes: sign in again." } else { "That code is not right." }), tries >= 5));
        }
        self.pending.lock().unwrap().remove(&key);
        Ok(username)
    }
}

/// JavaScript truthiness of a JSON value.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

static VIEWER_POSTS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^/api/auth/(logout|confirm|password|2fa/.*|sessions/.*|sessions-end-others)$",
        r"^/api/telemetry/speeds$",
        r"^/api/vehicles/[^/]+/exports$",
        r"^/api/exports(/[^/]+)?$",
        r"^/api/stars(/[^/]+)?$",
        r"^/api/dashboards$",
        r"^/api/notifications/[^/]+/(read|dismiss)$",
        r"^/api/notifications/read$",
        r"^/api/changelog/seen$",
        r"^/api/studio/(readDir|readFile|exists|stat|thumbnail)$",
    ]
    .iter()
    .map(|r| Regex::new(r).unwrap())
    .collect()
});

static VIEWER_HIDDEN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^/api/converter/previews",
        r"^/api/metrics",
        r"^/api/can/(settings|files|tokens|pairing|export)(/|$)",
        r"^/api/logs",
        r"^/api/support-bundle",
        r"^/api/snapshots",
        r"^/api/security",
        r"^/api/accounts",
        r"^/api/ui-packs/original\.zip",
        r"^/api/nodes",
        r"^/api/sentryusb/[^/]+/files/",
        r"^/api/sentryusb/security",
        r"^/api/reports(/|$)",
        r"^/api/settings/work-limits",
        r"^/api/mqtt",
    ]
    .iter()
    .map(|r| Regex::new(r).unwrap())
    .collect()
});

/// What a watch-only (viewer) account may do (accounts.js viewerMay); `p` is the decoded path.
pub fn viewer_may(method: &str, p: &str) -> bool {
    if method == "GET" || method == "HEAD" {
        return !VIEWER_HIDDEN.iter().any(|re| re.is_match(p));
    }
    VIEWER_POSTS.iter().any(|re| re.is_match(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    #[test]
    fn viewer_cannot_get_preview_images() {
        assert!(!viewer_may("GET", "/api/converter/previews/x/images/a.jpg"));
        assert!(!viewer_may("HEAD", "/api/converter/previews/x/images/a.jpg"));
    }

    fn accounts_at(clock: Arc<AtomicI64>) -> (Arc<Db>, Accounts) {
        let db = Arc::new(Db::memory().unwrap());
        let c = clock.clone();
        let a = Accounts::with_clock(db.clone(), Box::new(move || c.load(Ordering::SeqCst)));
        (db, a)
    }

    #[test]
    fn switching_images_rebases_a_higher_seen_build_once() {
        let (_, accounts) = accounts_at(Arc::new(AtomicI64::new(0)));
        accounts.set_changelog_seen("user", 191, Some(191)).unwrap();
        let builds = [json!({"build":52}), json!({"build":51})];
        let unseen = || super::super::changelog::unseen(&builds, Some(52), accounts.changelog_seen("user").unwrap());
        assert_eq!(unseen(), [52]);
        assert_eq!(accounts.set_changelog_seen("user", 52, Some(52)).unwrap(), 52);
        assert!(unseen().is_empty());
        assert_eq!(accounts.set_changelog_seen("user", 51, Some(52)).unwrap(), 52);
    }

    #[test]
    fn totp_as_node() {
        // values from server/accounts.js
        assert_eq!(totp("JBSWY3DPEHPK3PXP", 1), "996554");
        assert_eq!(totp("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 1), "287082");
        assert_eq!(base32(b"hello world"), "NBSWY3DPEB3W64TMMQ");
        assert_eq!(unbase32("nbsw y3dp-eb3w64tmmq"), b"hello world");
        // RFC 6238 SHA-1 test vector (59 s)
        assert_eq!(&totp(&base32(b"12345678901234567890"), 1)[..], "287082");
        assert_eq!(match_totp("JBSWY3DPEHPK3PXP", "996 554", 45_000), Some(1));
        assert_eq!(match_totp("JBSWY3DPEHPK3PXP", "996554", 95_000), None);
    }

    #[test]
    fn roles_and_last_admin() {
        let (db, a) = accounts_at(Arc::new(AtomicI64::new(0)));
        db.put_user("one", "s", "h").unwrap();
        assert_eq!(a.role_of(Some("one")).unwrap().as_deref(), Some("admin"));
        assert_eq!(a.role_of(None).unwrap(), None);
        assert_eq!(a.set_role("one", "viewer").unwrap_err().status, 409);
        assert_eq!(a.set_role("one", "boss").unwrap_err().status, 400);
        assert_eq!(a.set_role("nobody", "admin").unwrap_err().status, 404);
        db.put_user("two", "s", "h").unwrap();
        a.set_role("two", "viewer").unwrap();
        assert_eq!(a.remove("one").unwrap_err().message, "The last admin cannot be removed.");
        a.remove("two").unwrap();
        assert_eq!(db.get("account:two").unwrap(), Some(Value::Null));
        assert_eq!(a.list().unwrap().len(), 1);
    }

    #[test]
    fn a_new_account_never_gets_a_removed_one_s_dashboards() {
        let (db, a) = accounts_at(Arc::new(AtomicI64::new(0)));
        db.put_user("boss", "s", "h").unwrap();
        db.put_user("guest", "s", "h").unwrap();
        a.set_role("guest", "viewer").unwrap();
        db.set("dash:guest", &json!({ "boards": [{ "id": "b1" }] })).unwrap();
        db.set("dash:boss", &json!({ "boards": [{ "id": "b2" }] })).unwrap();
        db.set("notify-read:guest", &json!({ "1": 1 })).unwrap();
        a.remove("guest").unwrap();
        assert_eq!((db.get("dash:guest").unwrap(), db.get("notify-read:guest").unwrap()), (None, None));
        // left by an account removed before this
        db.set("dash:guest", &json!({ "boards": [{ "id": "b1" }] })).unwrap();
        db.set("notify-read:guest", &json!({ "1": 1 })).unwrap();
        assert_eq!(a.first_record("guest", "viewer").unwrap().0, "account:guest");
        assert_eq!((db.get("dash:guest").unwrap(), db.get("notify-read:guest").unwrap()), (None, None));
        assert!(db.get("dash:boss").unwrap().is_some(), "nobody else's");
    }

    #[test]
    fn an_unreadable_account_is_an_error_never_an_admin_without_two_step_sign_in() {
        let (db, a) = accounts_at(Arc::new(AtomicI64::new(1_700_000_000_000)));
        db.put_user("watcher", "s", "h").unwrap();
        db.put_user("boss", "s", "h").unwrap();
        a.set_role("watcher", "viewer").unwrap();
        db.conn().execute_batch("PRAGMA query_only = ON").unwrap();
        // a change that was not kept is a 500, and nothing changed
        let e = a.set_role("watcher", "admin").unwrap_err();
        assert_eq!(e.status, 500);
        assert_eq!(a.role_of(Some("watcher")).unwrap().as_deref(), Some("viewer"));
        assert_eq!(a.remove("watcher").unwrap_err().status, 500);
        assert!(a.start_totp("boss").is_err());
        assert!(a.disable_totp("boss").is_err());
        db.conn().execute_batch("PRAGMA query_only = OFF; DROP TABLE settings").unwrap();
        assert!(a.role_of(Some("watcher")).is_err(), "not the default admin");
        assert!(a.is_admin("watcher").is_err());
        assert!(a.two_factor_on("boss").is_err(), "not off");
        assert!(a.verify_code("boss", "123456").is_err());
        assert!(a.list().is_err());
        let token = a.start_pending("boss");
        let (e, over) = a.finish_pending(Some(&token), "123456").unwrap_err();
        assert_eq!((e.status, over), (500, false), "a code that could not be checked is not a wrong one");
    }

    #[test]
    fn two_step_codes_once_each() {
        let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
        let (db, a) = accounts_at(clock.clone());
        db.put_user("u", "s", "h").unwrap();
        let s = a.start_totp("u").unwrap();
        let secret = s["secret"].as_str().unwrap().to_string();
        assert!(s["uri"].as_str().unwrap().starts_with("otpauth://totp/Sentry%20Manager%3Au?secret="));
        let now = clock.load(Ordering::SeqCst);
        let code = totp(&secret, now / 1000 / 30);
        let recovery = a.enable_totp("u", &code).unwrap();
        assert_eq!(recovery.len(), 10);
        assert!(a.two_factor_on("u").unwrap());
        // the same code again is refused
        assert!(!a.verify_code("u", &code).unwrap());
        clock.fetch_add(30_000, Ordering::SeqCst);
        assert!(a.verify_code("u", &totp(&secret, now / 1000 / 30 + 1)).unwrap());
        assert!(a.verify_code("u", &recovery[0].replace('-', " ").to_uppercase()).unwrap());
        assert!(!a.verify_code("u", &recovery[0]).unwrap());
        assert_eq!(a.recovery_left("u").unwrap(), 9);
        let token = a.start_pending("u");
        assert_eq!(a.pending_user(Some(&token)).as_deref(), Some("u"));
        for i in 1..=5 {
            let (e, over) = a.finish_pending(Some(&token), "000000").unwrap_err();
            assert_eq!(over, i == 5);
            assert_eq!(e.message, if i == 5 { "Too many wrong codes: sign in again." } else { "That code is not right." });
        }
        assert_eq!(a.finish_pending(Some(&token), "x").unwrap_err().0.message, "The sign-in waited too long: sign in again.");
        a.disable_totp("u").unwrap();
        assert!(!a.two_factor_on("u").unwrap());
    }

    #[test]
    fn codes_sent_at_once_get_five_checks_in_all_and_a_recovery_code_works_once() {
        let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
        let (db, a) = accounts_at(clock.clone());
        db.put_user("u", "s", "h").unwrap();
        let secret = a.start_totp("u").unwrap()["secret"].as_str().unwrap().to_string();
        let recovery = a.enable_totp("u", &totp(&secret, clock.load(Ordering::SeqCst) / 1000 / 30)).unwrap();
        let token = a.start_pending("u");
        std::thread::scope(|s| {
            // every check waits (the record is busy) while 20 wrong codes arrive at once
            let busy = a.records.lock().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            for _ in 0..20 {
                let (tx, a, token) = (tx.clone(), &a, &token);
                s.spawn(move || {
                    let _ = tx.send(a.finish_pending(Some(token), "000000").unwrap_err().0.message);
                });
            }
            drop(tx);
            std::thread::sleep(std::time::Duration::from_millis(300));
            let early: Vec<String> = rx.try_iter().collect();
            assert_eq!(early.len(), 15, "only five are checked: {early:?}");
            drop(busy);
            let late: Vec<String> = rx.iter().collect();
            assert_eq!(late.len(), 5);
        });
        assert_eq!(a.pending_user(Some(&token)), None, "five wrong codes end it");
        // the same recovery code sent at once signs in once
        let wins: usize = std::thread::scope(|s| {
            let hs: Vec<_> = (0..8).map(|_| s.spawn(|| a.verify_code("u", &recovery[1]).unwrap())).collect();
            hs.into_iter().map(|h| h.join().unwrap() as usize).sum()
        });
        assert_eq!(wins, 1);
        assert_eq!(a.recovery_left("u").unwrap(), 9);
    }

    #[test]
    fn a_code_that_could_not_be_checked_gives_its_try_back() {
        let (db, a) = accounts_at(Arc::new(AtomicI64::new(1_700_000_000_000)));
        db.put_user("u", "s", "h").unwrap();
        let token = a.start_pending("u");
        db.conn().execute_batch("ALTER TABLE settings RENAME TO settings_gone").unwrap();
        for _ in 0..6 {
            assert_eq!(a.finish_pending(Some(&token), "000000").unwrap_err().0.status, 500);
        }
        assert_eq!(a.pending.lock().unwrap().get(&sha256_hex(&token)).unwrap().tries, 0);
    }

    #[test]
    fn viewer_rules() {
        assert!(viewer_may("GET", "/api/vehicles"));
        assert!(!viewer_may("GET", "/api/logs"));
        assert!(!viewer_may("GET", "/api/security/access"));
        assert!(viewer_may("POST", "/api/auth/logout"));
        assert!(viewer_may("POST", "/api/stars/abc"));
        assert!(!viewer_may("POST", "/api/jobs/clear"));
        assert!(!viewer_may("DELETE", "/api/accounts/x"));
        assert!(viewer_may("GET", "/api/can/signals"));
        assert!(!viewer_may("GET", "/api/can/settings"));
    }
}
