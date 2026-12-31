//! Sign-in with a local account and a cookie session (server/auth.js).
//! Passwords are scrypt (N 16384, r 8, p 1, 64 bytes) with a 32-character hex
//! salt, stored as hex: the hashes the Node server made verify here and the
//! other way round. The cookie holds a random token; its SHA-256 is stored.
//! Over HTTPS the cookie is `__Host-sm_session_<letters>` (Secure), else `sm_session_<letters>`:
//! browsers share cookies between the ports of one address, so each server has letters of its
//! own (kept in manager.db) and two on one address no longer sign each other out. A cookie from
//! before that (the name without letters) still signs in until it ends.

use super::db::{now_ms, Db, DbError};
use super::log::Scope;
use base64::Engine;
use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

pub const COOKIE: &str = "sm_session";
pub const SECURE_COOKIE: &str = "__Host-sm_session";
pub const SESSION_MS: i64 = 30 * 24 * 3600 * 1000;
pub const CONFIRM_MS: i64 = 10 * 60 * 1000;
/// manager.db: the letters in this server's cookie names
pub const COOKIE_KEY: &str = "cookieName";

pub fn sha256_hex(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).expect("random");
    b
}

pub fn base64url(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// crypto.timingSafeEqual for two byte strings (unequal lengths are simply unequal here).
pub fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// scrypt as auth.js hashPassword: the salt is the hex text itself (its UTF-8 bytes).
pub fn hash_password(password: &str, salt: &str) -> String {
    let params = scrypt::Params::new(14, 8, 1, 64).expect("scrypt params");
    let mut out = [0u8; 64];
    scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut out).expect("scrypt");
    hex(&out)
}

pub fn new_salt() -> String {
    hex(&random_bytes(16))
}

/// The length JavaScript gives a string (UTF-16 units).
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// auth.js parseCookies: the first of a repeated name wins; a value that does not decode stays as it is.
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

/// The one-time setup code: 15 characters without look-alikes, XXXXX-XXXXX-XXXXX.
pub fn setup_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let chars: String = random_bytes(15).iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect();
    format!("{}-{}-{}", &chars[..5], &chars[5..10], &chars[10..])
}

/// An error with a status, as Node's `Object.assign(new Error(msg), { status })`.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub message: String,
}

pub fn refuse(status: u16, message: &str) -> Refusal {
    Refusal { status, message: message.to_string() }
}

/// The database failing: a 500 (Node: the error better-sqlite3 throws), answered "Internal error".
impl From<DbError> for Refusal {
    fn from(e: DbError) -> Refusal {
        Refusal { status: 500, message: e.to_string() }
    }
}

fn valid_token(t: &str) -> bool {
    (20..=100).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_username(u: &str) -> bool {
    (1..=64).contains(&u.len()) && u.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'-'))
}

/// (salt, hash) for a password of this account; refused for a bad name or password.
fn salted(username: &str, password: &str) -> Result<(String, String), Refusal> {
    if !valid_username(username) {
        return Err(refuse(400, "User names may use letters, numbers and . _ @ -"));
    }
    if js_len(password) < 8 {
        return Err(refuse(400, "Use a password of at least 8 characters."));
    }
    if js_len(password) > 1024 {
        return Err(refuse(400, "That password is too long."));
    }
    let salt = new_salt();
    let hash = hash_password(password, &salt);
    Ok((salt, hash))
}

#[derive(Debug, Clone, Copy)]
struct Failure {
    count: u32,
    until: i64,
}

#[derive(Default)]
struct Checking {
    keys: HashSet<String>,
    running: usize,
}

/// What this server's cookie names end with ("_" and its letters, made once). "" (the names as
/// before) when they cannot be read or kept.
/// (Letters only: the reports' scrubbing knows a session cookie by its name.)
fn cookie_suffix(db: &Db, log: &Scope) -> String {
    let kept = match db.get(COOKIE_KEY) {
        Ok(v) => v,
        Err(e) => {
            log.warn(format!("The sign-in cookie's name could not be read: {e}"));
            return String::new();
        }
    };
    if let Some(s) = kept.as_ref().and_then(|v| v.as_str()).filter(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_lowercase())) {
        return format!("_{s}");
    }
    let made: String = random_bytes(8).iter().map(|b| (b'a' + b % 26) as char).collect();
    match db.set(COOKIE_KEY, &serde_json::json!(made)) {
        Ok(()) => format!("_{made}"),
        Err(e) => {
            log.warn(format!("The sign-in cookie's name could not be kept: {e}"));
            String::new()
        }
    }
}

pub struct Auth {
    db: std::sync::Arc<Db>,
    cookie_suffix: String,
    log: Scope,
    setup_file: Option<PathBuf>,
    /// key -> failures (insertion order kept: newest last)
    failures: Mutex<IndexMap<String, Failure>>,
    /// session hash -> confirmed until
    confirmed: Mutex<HashMap<String, i64>>,
    code: Mutex<Option<String>>,
    checking: Mutex<Checking>,
}

/// A request as auth.js sees it: whether it came over HTTPS, its cookies and user agent.
pub struct ReqView<'a> {
    pub secure: bool,
    pub cookie: &'a str,
    pub agent: &'a str,
}

impl Auth {
    pub fn new(db: std::sync::Arc<Db>, log: Scope, setup_file: Option<PathBuf>) -> Auth {
        Auth {
            cookie_suffix: cookie_suffix(&db, &log),
            db,
            log,
            setup_file,
            failures: Mutex::new(IndexMap::new()),
            confirmed: Mutex::new(HashMap::new()),
            code: Mutex::new(None),
            checking: Mutex::new(Checking::default()),
        }
    }

    /// First start: the account from UI_USERNAME / UI_PASSWORD, or a setup code in the log.
    /// An error when the accounts cannot be read (no setup code is made for an unreadable list).
    pub fn bootstrap(&self, ui_username: Option<&str>, ui_password: Option<&str>) -> Result<(), DbError> {
        if self.db.user_count()? == 0 {
            if let Some(pw) = ui_password.filter(|p| !p.is_empty()) {
                let name = ui_username.filter(|u| !u.is_empty()).unwrap_or("admin");
                match self.set_password(name, pw) {
                    Ok(()) => self.log.info(format!("Created account \"{name}\" from UI_PASSWORD")),
                    Err(e) => self.log.error(e.message),
                }
            }
        }
        if self.needs_setup()? {
            let code = setup_code();
            self.log.warn(format!("No account yet. To create it, open the web UI and enter the setup code {code}"));
            if let Some(f) = &self.setup_file {
                let write = || -> std::io::Result<()> {
                    use std::io::Write;
                    use std::os::unix::fs::OpenOptionsExt;
                    if let Some(d) = f.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    let mut h = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(f)?;
                    h.write_all(format!("{code}\n").as_bytes())
                };
                if let Err(e) = write() {
                    self.log.warn(format!("Could not write {}: {e}", f.display()));
                }
            }
            *self.code.lock().unwrap() = Some(code);
        }
        Ok(())
    }

    pub fn needs_setup(&self) -> Result<bool, DbError> {
        Ok(self.db.user_count()? == 0)
    }

    /// The setup code in force (tests, the log).
    pub fn current_code(&self) -> Option<String> {
        self.code.lock().unwrap().clone()
    }

    /// Create the first account; needs the setup code from the log.
    pub fn setup(&self, username: &str, password: &str, code: &str) -> Result<(), Refusal> {
        if !self.needs_setup()? {
            return Err(refuse(409, "An account already exists."));
        }
        let given: String = code.trim().to_uppercase().chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).collect();
        let want: String = self.code.lock().unwrap().clone().unwrap_or_default().replace('-', "");
        if want.is_empty() || given.len() != want.len() || !same(given.as_bytes(), want.as_bytes()) {
            return Err(refuse(403, "That setup code is not right. It is printed in the container log (docker logs sentry-manager)."));
        }
        self.set_password(username, password)?;
        *self.code.lock().unwrap() = None;
        if let Some(f) = &self.setup_file {
            let _ = std::fs::remove_file(f);
        }
        Ok(())
    }

    pub fn set_password(&self, username: &str, password: &str) -> Result<(), Refusal> {
        let (salt, hash) = salted(username, password)?;
        self.db.put_user(username, &salt, &hash)?;
        Ok(())
    }

    /// A new password for the account whose password was checked against `checked` (Auth::verify);
    /// every session of it ends. Returns the new hash (for login_with). Refused when the account
    /// was removed or its password changed since that check: never the account made again.
    pub fn change_password(&self, username: &str, checked: &str, password: &str) -> Result<String, Refusal> {
        let (salt, hash) = salted(username, password)?;
        if !self.db.change_password(username, checked, &salt, &hash)? {
            return Err(refuse(401, "This account was changed meanwhile. Sign in again."));
        }
        Ok(hash)
    }

    /// A new account with the settings that go with it (its record): kept together or not at all.
    pub fn add_user(&self, username: &str, password: &str, settings: &[(&str, &serde_json::Value)]) -> Result<(), Refusal> {
        let (salt, hash) = salted(username, password)?;
        self.db.put_user_with(username, &salt, &hash, settings)?;
        Ok(())
    }

    /// The account a typed name means: that very name first, else the one account that differs
    /// only by case (phones capitalise the first letter). Blanks around it do not count. From
    /// here on only the stored name may be used: the account's role and two-step sign-in are
    /// kept under it. (The whole list is read either way, so timing tells nothing.)
    pub fn account_name(&self, typed: &str) -> Result<Option<String>, DbError> {
        let name = typed.trim();
        let mut like: Vec<String> = self.db.list_users()?.into_iter().map(|(u, _)| u).filter(|u| u.eq_ignore_ascii_case(name)).collect();
        if like.iter().any(|u| u == name) {
            return Ok(Some(name.to_string()));
        }
        Ok(if like.len() == 1 { like.pop() } else { None })
    }

    /// Whether this is the password (see verify).
    pub fn check(&self, username: &str, password: Option<&str>) -> Result<bool, DbError> {
        Ok(self.verify(username, password)?.is_some())
    }

    /// The stored hash this password was found right for, or None (a password of None: not a
    /// string, as a JSON body may send). What follows the check (login_with, change_password)
    /// takes the hash: it does nothing once the account or its password changed.
    /// Hashes anyway so timing does not reveal whether the user exists. An error when the
    /// account cannot be read (not a wrong password: it must not count toward a ban).
    pub fn verify(&self, username: &str, password: Option<&str>) -> Result<Option<String>, DbError> {
        let Some(password) = password else { return Ok(None) };
        if js_len(password) > 1024 {
            return Ok(None);
        }
        let user = self.db.get_user(username)?;
        let salt = user.as_ref().map(|u| u.salt.clone()).unwrap_or_else(|| "x".repeat(32));
        let hash = hash_password(password, &salt);
        Ok(match user {
            Some(u) => match (unhex(&hash), unhex(&u.hash)) {
                (Some(a), Some(b)) if same(&a, &b) => Some(u.hash),
                _ => None,
            },
            None => None,
        })
    }

    /// Seconds still locked out for this key (0: not).
    pub fn throttled(&self, key: &str) -> i64 {
        let f = self.failures.lock().unwrap();
        match f.get(key) {
            Some(x) if x.until > now_ms() => ((x.until - now_ms()) as f64 / 1000.0).ceil() as i64,
            _ => 0,
        }
    }

    pub fn note_failure(&self, key: &str) {
        let mut map = self.failures.lock().unwrap();
        let mut f = map.shift_remove(key).unwrap_or(Failure { count: 0, until: 0 });
        f.count += 1;
        if f.count >= 5 {
            let secs = (15.0 * 60.0f64).min(2f64.powi(f.count as i32 - 5) * 30.0);
            f.until = now_ms() + (secs * 1000.0) as i64;
        }
        map.insert(key.to_string(), f);
        if map.len() > 10000 {
            // what is no longer locked goes first
            let now = now_ms();
            let mut i = 0;
            while i < map.len() && map.len() > 9000 {
                if map[i].until <= now {
                    map.shift_remove_index(i);
                } else {
                    i += 1;
                }
            }
            while map.len() > 10000 {
                map.shift_remove_index(0);
            }
        }
    }

    pub fn note_success(&self, key: &str) {
        self.failures.lock().unwrap().shift_remove(key);
    }

    /// One password check for these throttle keys; one already running for
    /// any of them, or two at all, turns this one away (429).
    pub fn attempt<T>(&self, keys: &[String], check: impl FnOnce() -> T) -> Result<T, Refusal> {
        {
            let mut c = self.checking.lock().unwrap();
            if keys.iter().any(|k| c.keys.contains(k)) || c.running >= 2 {
                return Err(refuse(429, "Another sign-in is being checked. Try again in a moment."));
            }
            for k in keys {
                c.keys.insert(k.clone());
            }
            c.running += 1;
        }
        struct Done<'a>(&'a Mutex<Checking>, &'a [String]);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                let mut c = self.0.lock().unwrap();
                c.running -= 1;
                for k in self.1 {
                    c.keys.remove(k);
                }
            }
        }
        let _done = Done(&self.checking, keys);
        Ok(check())
    }

    pub fn cookie_name(&self, secure: bool) -> String {
        format!("{}{}", if secure { SECURE_COOKIE } else { COOKIE }, self.cookie_suffix)
    }

    /// The cookie of a sign-in that waits for its two-step code.
    pub fn pending_cookie_name(&self) -> String {
        format!("sm_pending{}", self.cookie_suffix)
    }

    pub fn cookie_attrs(&self, secure: bool, max_age: i64) -> String {
        format!("HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{}", if secure { "; Secure" } else { "" })
    }

    /// The session token of this request (over HTTPS only the __Host- cookie counts).
    pub fn token(&self, r: &ReqView) -> Option<String> {
        self.tokens(r).into_iter().next()
    }

    /// Its tokens: the one under this server's own cookie name first, then the one under the name
    /// from before (this server's, or another's on the same address: no session here).
    fn tokens(&self, r: &ReqView) -> Vec<String> {
        let cookies = parse_cookies(r.cookie);
        let old = if r.secure { SECURE_COOKIE } else { COOKIE };
        [self.cookie_name(r.secure).as_str(), old].iter().filter_map(|n| cookies.get(*n)).filter(|t| valid_token(t)).cloned().collect()
    }

    pub fn session_hash(&self, r: &ReqView) -> Option<String> {
        self.token(r).map(|t| sha256_hex(&t))
    }

    /// The signed-in user name, or None (an error when the sessions cannot be read: not signed out).
    pub fn user(&self, r: &ReqView) -> Result<Option<String>, DbError> {
        let Some(h) = self.session_hash(r) else { return Ok(None) };
        self.user_of(&h)
    }

    /// The user of a session (by its hash), or None; an error when the sessions cannot be read.
    pub fn user_of(&self, session_hash: &str) -> Result<Option<String>, DbError> {
        Ok(self.db.get_session(session_hash)?.map(|s| s.username))
    }

    /// Sign in an account as it is now (one just made): see login_with. An error when it is not there.
    pub fn login(&self, r: &ReqView, username: &str, ip: Option<&str>) -> Result<String, DbError> {
        let hash = self.db.get_user(username)?.map(|u| u.hash).unwrap_or_default();
        self.login_with(r, username, &hash, ip)?.ok_or_else(|| DbError::from(rusqlite::Error::QueryReturnedNoRows))
    }

    /// Sign in after a password check (`hash`: what Auth::verify gave): a fresh token every time.
    /// Returns the Set-Cookie value, or None when the account was removed or its password changed
    /// since; an error when the session was not kept (its cookie would sign nobody in).
    pub fn login_with(&self, r: &ReqView, username: &str, hash: &str, ip: Option<&str>) -> Result<Option<String>, DbError> {
        for old in self.tokens(r) {
            self.db.delete_session(&sha256_hex(&old))?;
        }
        let token = base64url(&random_bytes(32));
        let token_hash = sha256_hex(&token);
        let agent: String = r.agent.chars().take(300).collect();
        if !self.db.add_session_for(&token_hash, username, hash, now_ms() + SESSION_MS, Some(agent.as_str()).filter(|a| !a.is_empty()), ip)? {
            return Ok(None);
        }
        self.confirmed.lock().unwrap().insert(token_hash, now_ms() + CONFIRM_MS);
        Ok(Some(format!("{}={token}; {}", self.cookie_name(r.secure), self.cookie_attrs(r.secure, SESSION_MS / 1000))))
    }

    /// Sign out; returns the Set-Cookie value that clears the cookie (an error when the
    /// session could not be removed: it would still sign in). A cookie under the name from before
    /// stays in the browser (it may be another server's), with no session here any more.
    pub fn logout(&self, r: &ReqView) -> Result<String, DbError> {
        for t in self.tokens(r) {
            let h = sha256_hex(&t);
            self.db.delete_session(&h)?;
            self.confirmed.lock().unwrap().remove(&h);
        }
        Ok(format!("{}=; {}", self.cookie_name(r.secure), self.cookie_attrs(r.secure, 0)))
    }

    /// Confirm the password again; opens the short window for sensitive changes.
    pub fn confirm(&self, r: &ReqView, username: &str, password: Option<&str>) -> Result<bool, DbError> {
        if !self.check(username, password)? {
            return Ok(false);
        }
        if let Some(t) = self.token(r) {
            self.confirmed.lock().unwrap().insert(sha256_hex(&t), now_ms() + CONFIRM_MS);
        }
        Ok(true)
    }

    pub fn recently_confirmed(&self, r: &ReqView) -> bool {
        let Some(t) = self.token(r) else { return false };
        let h = sha256_hex(&t);
        let mut c = self.confirmed.lock().unwrap();
        if c.get(&h).copied().unwrap_or(0) > now_ms() {
            return true;
        }
        c.remove(&h);
        false
    }

    pub fn forget_confirmations(&self) {
        self.confirmed.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn auth() -> (Arc<Db>, Auth) {
        let db = Arc::new(Db::memory().unwrap());
        let log = super::super::log::Logger::with("error", 10, true, None, 1).scope("auth");
        let a = Auth::new(db.clone(), log, None);
        (db, a)
    }

    #[test]
    fn node_hash_verifies() {
        // made by server/auth.js hashPassword('correct horse', '00112233445566778899aabbccddeeff')
        let want = "3e19ebeabf15ad17c24de695284e79441c0d80c6d98b95a3c052c58a0d57b09f83b0742a5805af28a0b5bbcf673af62819b91eb830a104fb0bb42def767f52aa";
        assert_eq!(hash_password("correct horse", "00112233445566778899aabbccddeeff"), want);
    }

    #[test]
    fn cookies() {
        let c = parse_cookies("a=1; sm_session=abc%20d; a=2; bad; =x; p=%zz");
        assert_eq!(c["a"], "1");
        assert_eq!(c["sm_session"], "abc d");
        assert_eq!(c["p"], "%zz");
        // (" =x": the name is the blank before "=", trimmed, as in Node)
        assert_eq!(c[""], "x");
    }

    #[test]
    fn setup_code_shape() {
        let c = setup_code();
        assert_eq!(c.len(), 17);
        assert!(c.chars().all(|x| x == '-' || "ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(x)));
    }

    #[test]
    fn passwords_and_names() {
        let (_db, a) = auth();
        assert_eq!(a.set_password("bad name", "longenough").unwrap_err().status, 400);
        assert_eq!(a.set_password("ok", "short").unwrap_err().message, "Use a password of at least 8 characters.");
        a.set_password("ok", "correct horse").unwrap();
        assert!(a.check("ok", Some("correct horse")).unwrap());
        assert!(!a.check("ok", Some("wrong horse")).unwrap());
        assert!(!a.check("nobody", Some("correct horse")).unwrap());
        assert!(!a.check("ok", None).unwrap());
    }

    #[test]
    fn a_password_checked_before_the_account_changed_signs_nobody_in() {
        let (db, a) = auth();
        let none = ReqView { secure: false, cookie: "", agent: "" };
        a.set_password("u", "correct horse").unwrap();
        let old = a.verify("u", Some("correct horse")).unwrap().unwrap();
        assert_eq!(a.verify("u", Some("wrong horse")).unwrap(), None);
        let new = a.change_password("u", &old, "another horse").unwrap();
        // checked against the old password, then the password was changed
        assert_eq!(a.login_with(&none, "u", &old, None).unwrap(), None);
        assert_eq!(a.change_password("u", &old, "a third horse").unwrap_err().status, 401);
        assert!(a.check("u", Some("another horse")).unwrap());
        assert!(a.login_with(&none, "u", &new, None).unwrap().is_some());
        // checked, then the account was removed
        db.delete_user("u").unwrap();
        assert_eq!(a.login_with(&none, "u", &new, None).unwrap(), None);
        assert_eq!(a.change_password("u", &new, "a third horse").unwrap_err().status, 401);
        assert!(a.login(&none, "u", None).is_err());
        assert!(db.list_users().unwrap().is_empty(), "not made again");
        // a session left without its account is signed out
        db.add_session("left", "u", now_ms() + SESSION_MS, None, None).unwrap();
        assert_eq!(a.user_of("left").unwrap(), None);
    }

    #[test]
    fn a_typed_name_finds_its_account_whatever_its_case() {
        let (_db, a) = auth();
        a.set_password("kyle", "correct horse").unwrap();
        assert_eq!(a.account_name(" Kyle ").unwrap().as_deref(), Some("kyle"));
        assert_eq!(a.account_name("kyl").unwrap(), None);
        assert_eq!(a.account_name("").unwrap(), None);
        // two that differ only by case (made before this was refused): each by its exact name only
        a.set_password("Kyle", "another horse").unwrap();
        assert_eq!(a.account_name("Kyle").unwrap().as_deref(), Some("Kyle"));
        assert_eq!(a.account_name("kyle").unwrap().as_deref(), Some("kyle"));
        assert_eq!(a.account_name("KYLE").unwrap(), None);
    }

    #[test]
    fn an_unreadable_account_or_session_is_an_error_not_a_wrong_password_or_signed_out() {
        let (db, a) = auth();
        a.set_password("u", "correct horse").unwrap();
        let none = ReqView { secure: false, cookie: "", agent: "" };
        let set = a.login(&none, "u", None).unwrap();
        let cookie = set.split(';').next().unwrap().to_string();
        let r = ReqView { secure: false, cookie: &cookie, agent: "" };
        db.conn().execute_batch("PRAGMA query_only = ON").unwrap();
        // a password change that was not kept is a 500, not done
        let e = a.set_password("u", "another horse").unwrap_err();
        assert_eq!(e.status, 500);
        assert!(e.message.starts_with("manager.db: "));
        assert!(a.login(&none, "u", None).is_err(), "no cookie for a session that was not kept");
        assert!(a.logout(&r).is_err(), "not signed out while the session still signs in");
        assert_eq!(a.user(&r).unwrap().as_deref(), Some("u"));
        db.conn().execute_batch("PRAGMA query_only = OFF; DROP TABLE users; DROP TABLE sessions").unwrap();
        assert!(a.check("u", Some("correct horse")).is_err());
        assert!(a.confirm(&r, "u", Some("correct horse")).is_err());
        assert!(a.user(&r).is_err());
        assert!(a.needs_setup().is_err(), "no accounts is not the same as unreadable accounts");
        assert!(a.bootstrap(None, None).is_err());
        assert_eq!(a.current_code(), None, "no setup code for an unreadable account list");
    }

    #[test]
    fn setup_needs_the_code() {
        let (_db, a) = auth();
        a.bootstrap(None, None).unwrap();
        let code = a.current_code().unwrap();
        assert_eq!(a.setup("admin", "correct horse", "WRONG").unwrap_err().status, 403);
        a.setup("admin", "correct horse", &code.to_lowercase().replace('-', " ")).unwrap();
        assert_eq!(a.setup("x", "correct horse", &code).unwrap_err().status, 409);
    }

    #[test]
    fn throttle_doubles() {
        let (_db, a) = auth();
        for _ in 0..4 {
            a.note_failure("k");
        }
        assert_eq!(a.throttled("k"), 0);
        a.note_failure("k");
        assert_eq!(a.throttled("k"), 30);
        a.note_failure("k");
        assert_eq!(a.throttled("k"), 60);
        a.note_success("k");
        assert_eq!(a.throttled("k"), 0);
    }

    #[test]
    fn parallel_checks_turned_away() {
        let (_db, a) = auth();
        let keys = vec!["ip".to_string()];
        let inner = a.attempt(&keys, || a.attempt(&keys, || ()).unwrap_err().status).unwrap();
        assert_eq!(inner, 429);
        let two = a.attempt(&["a".into()], || a.attempt(&["b".into()], || a.attempt(&["c".into()], || ()).unwrap_err().status).unwrap()).unwrap();
        assert_eq!(two, 429);
        assert!(a.attempt(&keys, || ()).is_ok());
    }

    #[test]
    fn sessions_and_cookies() {
        let (db, a) = auth();
        a.set_password("u", "correct horse").unwrap();
        let none = ReqView { secure: true, cookie: "", agent: "test agent" };
        let set = a.login(&none, "u", Some("10.0.0.1")).unwrap();
        let name = a.cookie_name(true);
        assert!(set.starts_with(&format!("{name}=")) && name.starts_with("__Host-sm_session_"));
        assert!(set.ends_with("HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000; Secure"));
        let token = set.split(';').next().unwrap().split_once('=').unwrap().1.to_string();
        let cookie = format!("{name}={token}");
        let r = ReqView { secure: true, cookie: &cookie, agent: "" };
        assert_eq!(a.user(&r).unwrap().as_deref(), Some("u"));
        assert!(a.recently_confirmed(&r));
        // over plain HTTP the __Host- cookie does not count
        let plain = ReqView { secure: false, cookie: &cookie, agent: "" };
        assert_eq!(a.user(&plain).unwrap(), None);
        assert_eq!(db.sessions_for("u").unwrap()[0].agent.as_deref(), Some("test agent"));
        assert_eq!(a.logout(&r).unwrap(), format!("{name}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0; Secure"));
        assert_eq!(a.user(&r).unwrap(), None);
    }

    /// A browser's cookies after these Set-Cookie values, as its Cookie header.
    fn jar(sets: &[&str]) -> String {
        let mut m: IndexMap<String, String> = IndexMap::new();
        for s in sets {
            let (k, v) = s.split(';').next().unwrap().split_once('=').unwrap();
            m.insert(k.to_string(), v.to_string());
        }
        m.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
    }

    #[test]
    fn two_servers_on_one_address_keep_their_own_sign_ins() {
        let ((db, a), (_db2, b)) = (auth(), auth());
        a.set_password("u", "correct horse").unwrap();
        b.set_password("u", "correct horse").unwrap();
        assert_ne!(a.cookie_name(true), b.cookie_name(true));
        assert_ne!(a.pending_cookie_name(), b.pending_cookie_name());
        // the names stay over a restart
        let again = Auth::new(db.clone(), super::super::log::Logger::with("error", 10, true, None, 1).scope("auth"), None);
        assert_eq!(again.cookie_name(true), a.cookie_name(true));
        let view = |c: &str, f: &dyn Fn(&ReqView)| f(&ReqView { secure: true, cookie: c, agent: "" });
        let sa = a.login(&ReqView { secure: true, cookie: "", agent: "" }, "u", None).unwrap();
        let sb = b.login(&ReqView { secure: true, cookie: &jar(&[&sa]), agent: "" }, "u", None).unwrap();
        view(&jar(&[&sa, &sb]), &|r| {
            assert_eq!(a.user(r).unwrap().as_deref(), Some("u"));
            assert_eq!(b.user(r).unwrap().as_deref(), Some("u"));
            // signing out of one leaves the other
            b.logout(r).unwrap();
            assert_eq!(b.user(r).unwrap(), None);
            assert_eq!(a.user(r).unwrap().as_deref(), Some("u"));
        });
    }

    #[test]
    fn a_cookie_from_before_still_signs_in_and_signs_out() {
        let (db, a) = auth();
        a.set_password("u", "correct horse").unwrap();
        let token = base64url(&random_bytes(32));
        db.add_session(&sha256_hex(&token), "u", now_ms() + SESSION_MS, None, None).unwrap();
        let old = format!("__Host-sm_session={token}");
        let r = ReqView { secure: true, cookie: &old, agent: "" };
        assert_eq!(a.user(&r).unwrap().as_deref(), Some("u"), "nobody is signed out by the update");
        assert!(a.confirm(&r, "u", Some("correct horse")).unwrap() && a.recently_confirmed(&r));
        // signed in again: this server's own cookie counts, the session under the old name is over
        let set = a.login(&r, "u", None).unwrap();
        assert_eq!(a.user(&r).unwrap(), None);
        let both = jar(&[&old, &set]);
        let r = ReqView { secure: true, cookie: &both, agent: "" };
        assert_eq!(a.user(&r).unwrap().as_deref(), Some("u"));
        // one under each name (an older build ran in between): signing out ends both
        db.add_session(&sha256_hex(&token), "u", now_ms() + SESSION_MS, None, None).unwrap();
        a.logout(&r).unwrap();
        assert!(db.sessions_for("u").unwrap().is_empty());
        // over plain HTTP the __Host- name from before does not count either
        db.add_session(&sha256_hex(&token), "u", now_ms() + SESSION_MS, None, None).unwrap();
        assert_eq!(a.user(&ReqView { secure: false, cookie: &old, agent: "" }).unwrap(), None);
    }
}
