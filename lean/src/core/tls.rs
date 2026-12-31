//! HTTPS certificates (server/tls.js): the app is its own small, name-
//! constrained certificate authority in `DATA/tls` (ca.key/ca.crt, 10 years;
//! server.key/server.crt, 825 days, renewed 30 days before the end or when a
//! name is missing), made with the same openssl commands as Node, so the
//! files either server made are used by the other as they are. Or your own
//! certificate (TLS_CERT_FILE/TLS_KEY_FILE), or Let's Encrypt (acme.rs).

use super::acme::{AcmeConfig, AcmeManager};
use super::log::LogTo as Scope;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const LEAF_DAYS: u32 = 825;
pub const RENEW_BEFORE_MS: i64 = 30 * 24 * 3600 * 1000;
pub const LOCAL_DNS: [&str; 7] = ["localhost", "local", "lan", "home", "home.arpa", "internal", "localdomain"];
const PRIVATE_V4: [(&str, &str); 6] = [
    ("10.0.0.0", "255.0.0.0"),
    ("172.16.0.0", "255.240.0.0"),
    ("192.168.0.0", "255.255.0.0"),
    ("127.0.0.0", "255.0.0.0"),
    ("100.64.0.0", "255.192.0.0"),
    ("169.254.0.0", "255.255.0.0"),
];
const PRIVATE_V6: [(&str, &str); 3] = [
    ("fc00:0:0:0:0:0:0:0", "fe00:0:0:0:0:0:0:0"),
    ("fe80:0:0:0:0:0:0:0", "ffc0:0:0:0:0:0:0:0"),
    ("0:0:0:0:0:0:0:1", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
];

pub fn is_ip(s: &str) -> bool {
    s.parse::<IpAddr>().is_ok()
}

fn dns_ok(s: &str) -> bool {
    if s.is_empty() || s.len() > 253 {
        return false;
    }
    s.split('.').all(|l| {
        let b = l.as_bytes();
        !b.is_empty() && b.len() <= 63 && b[0].is_ascii_alphanumeric() && b[b.len() - 1].is_ascii_alphanumeric() && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
    })
}

/// One spelling per name: lower-case host names, canonical IPs.
pub fn canonical_name(n: &str) -> String {
    let h = n.trim().trim_start_matches('[').trim_end_matches(']');
    match h.parse::<IpAddr>() {
        Ok(ip) => ip.to_string(),
        Err(_) => h.to_lowercase(),
    }
}

/// Split and check a list of host names / IP addresses.
pub fn parse_hostnames(value: &str) -> Result<Vec<String>, super::auth::Refusal> {
    let mut out: Vec<String> = Vec::new();
    for raw in value.split(|c: char| c.is_whitespace() || c == ',') {
        let h = raw.trim().trim_start_matches('[').trim_end_matches(']').to_lowercase();
        if h.is_empty() {
            continue;
        }
        if is_ip(&h) || dns_ok(&h) {
            if !out.contains(&h) {
                out.push(h);
            }
        } else {
            return Err(super::auth::refuse(400, &format!("\"{raw}\" is not a host name or IP address.")));
        }
    }
    Ok(out)
}

/// TLS_HOSTNAMES at start: the names the built-in certificate can cover, and a
/// line for each one left out (one bad name must not keep the server from
/// starting; names typed in Settings are refused instead). With an own
/// certificate (`own`) a public address is normal, so it gets no line.
pub fn usable_hostnames(value: &str, own: bool) -> (Vec<String>, Vec<String>) {
    let (mut names, mut left_out): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for raw in value.split(|c: char| c.is_whitespace() || c == ',') {
        match parse_hostnames(raw) {
            Ok(list) => {
                for h in list {
                    if is_ip(&h) && !ip_permitted(&canonical_name(&h)) {
                        if !own {
                            left_out.push(format!("TLS_HOSTNAMES: {h} is a public IP address and is left out: use TLS_CERT_FILE/TLS_KEY_FILE with a real certificate for it."));
                        }
                    } else if !names.contains(&h) {
                        names.push(h);
                    }
                }
            }
            Err(e) => left_out.push(format!("TLS_HOSTNAMES: {} It is left out.", e.message)),
        }
    }
    (names, left_out)
}

pub fn ip_permitted(ip: &str) -> bool {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => {
            let n = u32::from(a);
            PRIVATE_V4.iter().any(|(b, m)| {
                let (b, m): (std::net::Ipv4Addr, std::net::Ipv4Addr) = (b.parse().unwrap(), m.parse().unwrap());
                n & u32::from(m) == u32::from(b) & u32::from(m)
            })
        }
        Ok(IpAddr::V6(_)) => {
            let lower = ip.to_lowercase();
            lower == "::1" || lower.starts_with("fc") || lower.starts_with("fd") || ["fe8", "fe9", "fea", "feb"].iter().any(|p| lower.starts_with(p))
        }
        Err(_) => false,
    }
}

pub fn dns_permitted(name: &str, extra: &[String]) -> bool {
    let n = name.to_lowercase();
    LOCAL_DNS.iter().map(|s| s.to_string()).chain(extra.iter().cloned()).any(|c| n == c || n.ends_with(&format!(".{c}")))
}

/// Files openssl wrote, on the disk before they get their names (a power cut leaves no empty key).
fn to_disk(files: &[&str]) -> Result<(), String> {
    files.iter().try_for_each(|p| std::fs::File::open(p).and_then(|f| crate::can::util::sync_file(&f))).map_err(|e| e.to_string())
}

/// Replace a small file whole: write NAME.tmp, flush it to disk, rename it
/// over NAME. A failed write (a full disk) leaves the old file as it was.
fn write_replace(file: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = PathBuf::from(format!("{}.tmp", file.display()));
    let done = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

fn openssl(args: &[&str]) -> Result<(), String> {
    // (EC keys and certificates take well under a second; a minute is the most it is waited for)
    let out = crate::ops::gpu::run("openssl", args, std::time::Duration::from_secs(60));
    if out.code == Some(0) {
        return Ok(());
    }
    if let Some(e) = &out.spawn_error {
        return Err(format!("openssl {} failed: {e}", args[0]));
    }
    if out.timed_out {
        return Err(format!("openssl {} failed: it did not finish within a minute", args[0]));
    }
    let tail: Vec<&str> = out.stderr.trim().lines().collect();
    let t = tail[tail.len().saturating_sub(3)..].join("\n");
    Err(format!("openssl {} failed: {}", args[0], if !t.is_empty() { t } else if let Some(c) = out.code { c.to_string() } else { "it could not be run".into() }))
}

/// The first certificate of a PEM text, as DER.
pub fn pem_der(pem: &str) -> Option<Vec<u8>> {
    let mut rd = std::io::BufReader::new(pem.as_bytes());
    let first = rustls_pemfile::certs(&mut rd).next()?.ok().map(|c| c.to_vec());
    first
}

pub fn pem_ders(pem: &[u8]) -> Vec<Vec<u8>> {
    let mut rd = std::io::BufReader::new(pem);
    rustls_pemfile::certs(&mut rd).filter_map(Result::ok).map(|c| c.to_vec()).collect()
}

/// X509Certificate.fingerprint256: SHA-256 of the DER, AB:CD:...
pub fn fingerprint_der(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

pub fn fingerprint(pem: &str) -> Option<String> {
    pem_der(pem).filter(|d| x509_parser::parse_x509_certificate(d).is_ok()).map(|d| fingerprint_der(&d))
}

/// OpenSSL's time text, as X509Certificate.validFrom: "Nov  5 19:18:19 2026 GMT".
fn openssl_time(t: &x509_parser::time::ASN1Time) -> (String, i64) {
    let ts = t.timestamp();
    let d = chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default();
    (d.format("%b %e %H:%M:%S %Y GMT").to_string(), ts * 1000)
}

fn dn_text(n: &x509_parser::x509::X509Name) -> String {
    let reg = x509_parser::objects::oid_registry();
    let mut parts = Vec::new();
    for rdn in n.iter() {
        for a in rdn.iter() {
            let key = x509_parser::objects::oid2abbrev(a.attr_type(), reg).map(String::from).unwrap_or_else(|_| a.attr_type().to_id_string());
            let val = a.as_str().map(String::from).unwrap_or_default();
            parts.push(format!("{key}={val}"));
        }
    }
    parts.join("\n")
}

/// The names of a certificate's subjectAltName as Node lists them (IPv6 in full, upper-case).
fn san_names(c: &x509_parser::certificate::X509Certificate) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(Some(san)) = c.subject_alternative_name() {
        for g in &san.value.general_names {
            match g {
                x509_parser::extensions::GeneralName::DNSName(d) => out.push(d.to_string()),
                x509_parser::extensions::GeneralName::IPAddress(b) => {
                    if b.len() == 4 {
                        out.push(format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]));
                    } else if b.len() == 16 {
                        out.push((0..8).map(|i| format!("{:X}", u16::from_be_bytes([b[2 * i], b[2 * i + 1]]))).collect::<Vec<_>>().join(":"));
                    }
                }
                other => out.push(format!("{other}")),
            }
        }
    }
    out
}

/// tls.js certInfo: { fingerprint, validFrom, validTo, expiresAt, subject, issuer, names }, or null.
pub fn cert_info(pem: &str) -> Value {
    let Some(der) = pem_der(pem) else { return Value::Null };
    let Ok((_, c)) = x509_parser::parse_x509_certificate(&der) else { return Value::Null };
    let (from, _) = openssl_time(&c.validity().not_before);
    let (to, to_ms) = openssl_time(&c.validity().not_after);
    json!({ "fingerprint": fingerprint_der(&der), "validFrom": from, "validTo": to, "expiresAt": to_ms,
        "subject": dn_text(c.subject()), "issuer": dn_text(c.issuer()), "names": san_names(&c) })
}

/// `cert_info` with the key's kind ("ML-DSA-65", "ECDSA P-384", …) as `key`.
fn keyed_info(pem: &str) -> Value {
    let mut info = cert_info(pem);
    let key = pem_der(pem).and_then(|der| x509_parser::parse_x509_certificate(&der).ok().map(|(_, c)| key_kind(&c)));
    if let (Value::Object(o), Some(k)) = (&mut info, key) {
        o.insert("key".into(), k);
    }
    info
}

/// The certificate's key, as Settings names it: "ECDSA P-256", "ECDSA P-384", "ML-DSA-65", … (null for others).
fn key_kind(c: &x509_parser::certificate::X509Certificate) -> Value {
    let alg = &c.public_key().algorithm;
    let name = match alg.algorithm.to_id_string().as_str() {
        "1.2.840.10045.2.1" => match alg.parameters.as_ref().and_then(|p| p.as_oid().ok()).map(|o| o.to_id_string()).as_deref() {
            Some("1.2.840.10045.3.1.7") => "ECDSA P-256",
            Some("1.3.132.0.34") => "ECDSA P-384",
            Some("1.3.132.0.35") => "ECDSA P-521",
            _ => "ECDSA",
        },
        "1.2.840.113549.1.1.1" => "RSA",
        "1.3.101.112" => "Ed25519",
        "2.16.840.1.101.3.4.3.17" => "ML-DSA-44",
        "2.16.840.1.101.3.4.3.18" => "ML-DSA-65",
        "2.16.840.1.101.3.4.3.19" => "ML-DSA-87",
        _ => return Value::Null,
    };
    Value::String(name.into())
}

fn hostname() -> String {
    let mut buf = [0u8; 256];
    if unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } != 0 {
        return String::new();
    }
    let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// The key and certificate chain to serve (PEM).
#[derive(Clone)]
pub struct Material {
    pub key: Vec<u8>,
    pub cert: Vec<u8>,
    pub own: bool,
    pub acme: bool,
    /// The post-quantum key and certificate (PEM) of the local CA's ML-DSA
    /// twin, served instead to clients that can check it (see `server_config`)
    pub pq: Option<(Vec<u8>, Vec<u8>)>,
}

/// The post-quantum certificates' algorithm: ML-DSA-65 (FIPS 204, NIST
/// level 3), the middle set, which Chrome 150+ accepts from a private CA.
pub const PQ_ALG: &str = "ML-DSA-65";
/// The TLS signature scheme a client lists when it can check `PQ_ALG`.
pub const PQ_SCHEME: rustls::SignatureScheme = rustls::SignatureScheme::ML_DSA_65;

/// One certificate authority and the server certificate it signs: the
/// classic ECDSA P-256 pair every device accepts, or its post-quantum twin.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Classic,
    PostQuantum,
}

pub struct TlsManager {
    pub dir: PathBuf,
    log: Option<Scope>,
    pub extra_hostnames: Vec<String>,
    own_cert: Option<(PathBuf, PathBuf)>,
    /// the own certificate was read and in use at least once
    own_read: AtomicBool,
    /// the own certificate could not be used: the built-in one stands in for it
    own_failed: AtomicBool,
    pub acme: Option<Arc<AcmeManager>>,
    last_served: Mutex<Option<String>>,
}

/// The largest file read as your own certificate or key.
const OWN_MAX: u64 = 1024 * 1024;

/// Your own certificate or key file. A link is followed (certbot's are links), but not into the
/// TLS folder `tls` or the supervisor's own beside it, which only root may read: the app, which
/// may own the folder with your files, could point one there and be handed what it finds.
fn read_own_file(p: &Path, tls: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let bad = |e: String| format!("{}: {e}", p.display());
    // (a pipe is not waited for)
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(p).map_err(|e| bad(e.to_string()))?;
    let st = f.metadata().map_err(|e| bad(e.to_string()))?;
    if !st.is_file() || st.len() > OWN_MAX {
        return Err(bad("not a small regular file".into()));
    }
    // (where the open file really is, so nothing can be swapped in between)
    if let Ok(at) = std::fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd())) {
        let roots = [tls.to_path_buf(), tls.parent().unwrap_or(tls).join(".supervisor")];
        for root in roots {
            let real = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
            if at.starts_with(&real) && !p.starts_with(&root) && !p.starts_with(&real) {
                return Err(bad("it leads into a folder of the server's own keys".into()));
            }
        }
    }
    let mut out = Vec::new();
    f.take(OWN_MAX).read_to_end(&mut out).map_err(|e| bad(e.to_string()))?;
    Ok(out)
}

/// The public half (SPKI) of a private key.
fn public_of(key_pem: &[u8]) -> Option<Vec<u8>> {
    let key = rustls_pemfile::private_key(&mut std::io::BufReader::new(key_pem)).ok()??;
    let signer = crypto_provider().key_provider.load_private_key(key).ok()?;
    let spki = signer.public_key()?;
    let bytes: &[u8] = spki.as_ref();
    Some(bytes.to_vec())
}

/// Whether a private key is that of a built-in certificate authority in `tls`.
fn is_ca_key(key_pem: &[u8], tls: &Path) -> bool {
    let Some(mine) = public_of(key_pem) else { return false };
    ["ca.crt", "pq-ca.crt"].iter().any(|name| {
        let Some(der) = std::fs::read(tls.join(name)).ok().and_then(|pem| pem_ders(&pem).into_iter().next()) else { return false };
        let same = x509_parser::parse_x509_certificate(&der).is_ok_and(|(_, c)| c.public_key().raw == mine.as_slice());
        same
    })
}

/// Your own key and certificate, checked to load and to belong together, and not to be the
/// built-in certificate authority's: its key never leaves the TLS folder `tls`.
fn read_own(cert: &Path, key: &Path, tls: &Path) -> Result<Material, String> {
    let m = Material { key: read_own_file(key, tls)?, cert: read_own_file(cert, tls)?, own: true, acme: false, pq: None };
    server_config(&m, true).map_err(|e| format!("{}: {e}", cert.display()))?;
    if is_ca_key(&m.key, tls) {
        return Err(format!("{}: this is the key of the built-in certificate authority, which is not given out", key.display()));
    }
    Ok(m)
}

struct Files {
    ca_key: PathBuf,
    ca_crt: PathBuf,
    key: PathBuf,
    crt: PathBuf,
    names: PathBuf,
    /// the extra DNS names the CA's name constraints permit
    ca_names: PathBuf,
}

impl TlsManager {
    pub fn new(dir: PathBuf, log: Option<Scope>, hostnames: Vec<String>, cert_file: Option<String>, key_file: Option<String>, acme: Option<AcmeConfig>) -> TlsManager {
        let own_cert = match (cert_file, key_file) {
            (Some(c), Some(k)) => Some((PathBuf::from(c), PathBuf::from(k))),
            _ => None,
        };
        if acme.is_some() && own_cert.is_some() {
            if let Some(l) = &log {
                l.warn("TLS_CERT_FILE/TLS_KEY_FILE are set, so TLS_ACME_DOMAIN is ignored.");
            }
        }
        // (all of the data folder but the TLS folder is the app's)
        if let (Some((c, k)), Some(l), Some(data)) = (&own_cert, &log, dir.parent()) {
            if [c, k].into_iter().any(|p| p.starts_with(data) && !p.starts_with(&dir)) {
                l.warn("Your own certificate (TLS_CERT_FILE/TLS_KEY_FILE) is in the data folder, where the web app can change it. It is used all the same; a folder of its own, mounted read-only, is safer (docs/security.md).");
            }
        }
        let acme = acme.filter(|_| own_cert.is_none()).map(|a| Arc::new(AcmeManager::new(a, dir.clone(), log.clone())));
        TlsManager { dir, log, extra_hostnames: hostnames, own_cert, own_read: AtomicBool::new(false), own_failed: AtomicBool::new(false), acme, last_served: Mutex::new(None) }
    }

    /// The own certificate, unless the built-in one stands in for it.
    fn own(&self) -> Option<&(PathBuf, PathBuf)> {
        self.own_cert.as_ref().filter(|_| !self.own_failed.load(Ordering::SeqCst))
    }

    fn files(&self) -> Files {
        self.files_of(Kind::Classic)
    }

    /// The classic files, or the post-quantum twins beside them (pq-ca.key, pq-ca.crt, pq-server.key, …).
    fn files_of(&self, kind: Kind) -> Files {
        let p = if kind == Kind::PostQuantum { "pq-" } else { "" };
        Files {
            ca_key: self.dir.join(format!("{p}ca.key")),
            ca_crt: self.dir.join(format!("{p}ca.crt")),
            key: self.dir.join(format!("{p}server.key")),
            crt: self.dir.join(format!("{p}server.crt")),
            names: self.dir.join("hostnames.json"),
            ca_names: self.dir.join(format!("{p}ca-names.json")),
        }
    }

    pub fn stored_hostnames(&self) -> Vec<String> {
        let Ok(text) = std::fs::read_to_string(self.files().names) else { return Vec::new() };
        let Ok(Value::Array(list)) = serde_json::from_str::<Value>(&text) else { return Vec::new() };
        let joined = list.iter().map(|v| super::accounts::js_string(Some(v))).collect::<Vec<_>>().join(",");
        parse_hostnames(&joined).unwrap_or_default()
    }

    /// Every name the server certificate covers.
    pub fn hostnames(&self) -> Vec<String> {
        let mut names: Vec<String> = vec!["localhost".into(), "127.0.0.1".into(), "::1".into()];
        names.extend(self.extra_hostnames.iter().cloned());
        if let Some(a) = &self.acme {
            names.extend(a.config.domains.iter().cloned());
        }
        names.extend(self.stored_hostnames());
        let mut out: Vec<String> = Vec::new();
        for n in names.iter().map(|n| canonical_name(n)) {
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }

    fn info(&self, m: &str) {
        if let Some(l) = &self.log {
            l.info(m);
        }
    }

    /// Make sure CA and server certificate exist and fit.
    pub fn ensure(&self) -> Result<Material, String> {
        if let Some((cert, key)) = &self.own_cert {
            match read_own(cert, key, &self.dir) {
                Ok(m) => {
                    self.own_read.store(true, Ordering::SeqCst);
                    if self.own_failed.swap(false, Ordering::SeqCst) {
                        self.info("Your own certificate (TLS_CERT_FILE) can be used now and replaces the built-in one.");
                    }
                    return Ok(m);
                }
                // (it was in use before: the caller goes on with the copy it has)
                Err(e) if self.own_read.load(Ordering::SeqCst) => return Err(e),
                Err(e) => {
                    self.own_failed.store(true, Ordering::SeqCst);
                    self.warn(&format!("Your own certificate (TLS_CERT_FILE/TLS_KEY_FILE) could not be used, so the built-in one is served for now. It is tried again at the next start and once a day. The reason: {e}"));
                }
            }
        }
        if let Some(a) = &self.acme {
            if let Some(issued) = a.current() {
                let mut last = self.last_served.lock().unwrap();
                if last.as_deref() != Some(issued.fingerprint.as_str()) {
                    self.info(&format!("HTTPS certificate: Let's Encrypt for {}, fingerprint (SHA-256) {}", a.config.domains.join(", "), issued.fingerprint));
                }
                *last = Some(issued.fingerprint.clone());
                return Ok(Material { key: issued.key, cert: issued.cert, own: false, acme: true, pq: None });
            }
        }
        let f = self.files();
        std::fs::DirBuilder::new().recursive(true).create(&self.dir).map_err(|e| e.to_string())?;
        let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
        self.ensure_kind(Kind::Classic)?;
        let ca_pem = std::fs::read_to_string(&f.ca_crt).map_err(|e| e.to_string())?;
        self.info(&format!(
            "HTTPS certificate fingerprint (SHA-256), as browsers show it: {}",
            fingerprint(&std::fs::read_to_string(&f.crt).unwrap_or_default()).unwrap_or_else(|| "null".into())
        ));
        self.info(&format!("HTTPS certificate authority fingerprint (SHA-256): {}", fingerprint(&ca_pem).unwrap_or_else(|| "null".into())));
        // the post-quantum twin: never in the way of HTTPS itself (an openssl
        // without ML-DSA, a failed write): without it every client gets the classic one
        // (with Let's Encrypt configured, the local certificates only bridge the wait: no twin)
        if self.acme.is_some() {
            return Ok(Material { key: std::fs::read(&f.key).map_err(|e| e.to_string())?, cert: std::fs::read(&f.crt).map_err(|e| e.to_string())?, own: false, acme: false, pq: None });
        }
        let pq = match self.ensure_kind(Kind::PostQuantum) {
            Ok(()) => {
                let p = self.files_of(Kind::PostQuantum);
                let read = || -> Result<(Vec<u8>, Vec<u8>), String> { Ok((std::fs::read(&p.key).map_err(|e| e.to_string())?, std::fs::read(&p.crt).map_err(|e| e.to_string())?)) };
                match read() {
                    Ok(kc) => {
                        let fp = |path: &Path| fingerprint(&std::fs::read_to_string(path).unwrap_or_default()).unwrap_or_else(|| "null".into());
                        self.info(&format!("Post-quantum ({PQ_ALG}) certificate fingerprint (SHA-256): {}", fp(&p.crt)));
                        self.info(&format!("Post-quantum ({PQ_ALG}) certificate authority fingerprint (SHA-256): {}", fp(&p.ca_crt)));
                        Some(kc)
                    }
                    Err(e) => {
                        self.warn(&format!("The post-quantum certificate could not be read, so every device gets the classic one: {e}"));
                        None
                    }
                }
            }
            Err(e) => {
                self.warn(&format!("The post-quantum certificate could not be made, so every device gets the classic one: {e}"));
                None
            }
        };
        Ok(Material { key: std::fs::read(&f.key).map_err(|e| e.to_string())?, cert: std::fs::read(&f.crt).map_err(|e| e.to_string())?, own: false, acme: false, pq })
    }

    fn warn(&self, m: &str) {
        if let Some(l) = &self.log {
            l.warn(m);
        }
    }

    /// One kind's CA (made when missing or when it cannot vouch for every name)
    /// and server certificate (issued again when missing, near its end, short
    /// of a name, or not signed by that CA).
    fn ensure_kind(&self, kind: Kind) -> Result<(), String> {
        let f = self.files_of(kind);
        if !f.ca_key.exists() || !f.ca_crt.exists() || !self.ca_covers_kind(kind, &self.hostnames()) {
            self.create_ca_kind(kind)?;
        }
        let leaf = cert_info(&std::fs::read_to_string(&f.crt).unwrap_or_default());
        let want = self.hostnames();
        let stale = leaf.is_null()
            || leaf["expiresAt"].as_i64().unwrap_or(0) - super::db::now_ms() < RENEW_BEFORE_MS
            || {
                let have: Vec<String> = leaf["names"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(canonical_name).collect()).unwrap_or_default();
                want.iter().any(|n| !have.contains(n))
            }
            || !self.signed_by_kind(kind)
            || !f.key.exists();
        if stale {
            self.issue_leaf_kind(kind, &want)?;
        }
        Ok(())
    }

    fn ca_permitted_dns(&self, kind: Kind) -> Option<Vec<String>> {
        let text = std::fs::read_to_string(self.files_of(kind).ca_names).ok()?;
        match serde_json::from_str::<Value>(&text).ok()? {
            Value::Array(a) => Some(a.iter().map(|v| super::accounts::js_string(Some(v))).collect()),
            _ => Some(Vec::new()),
        }
    }

    pub fn ca_covers(&self, names: &[String]) -> bool {
        self.ca_covers_kind(Kind::Classic, names)
    }

    fn ca_covers_kind(&self, kind: Kind, names: &[String]) -> bool {
        let Some(extra) = self.ca_permitted_dns(kind) else { return false };
        names.iter().all(|n| if is_ip(n) { ip_permitted(n) } else { dns_permitted(n, &extra) })
    }

    pub fn signed_by_ca(&self) -> bool {
        self.signed_by_kind(Kind::Classic)
    }

    /// The server certificate names this kind's CA as its issuer and was
    /// signed by it: the signature checked for ECDSA; for ML-DSA (which
    /// x509-parser cannot check) the issuer's key identifier must be the CA's
    /// own, which openssl writes from the CA's public key.
    fn signed_by_kind(&self, kind: Kind) -> bool {
        let f = self.files_of(kind);
        let (Ok(ca), Ok(leaf)) = (std::fs::read_to_string(&f.ca_crt), std::fs::read_to_string(&f.crt)) else { return false };
        let (Some(ca), Some(leaf)) = (pem_der(&ca), pem_der(&leaf)) else { return false };
        let (Ok((_, ca)), Ok((_, leaf))) = (x509_parser::parse_x509_certificate(&ca), x509_parser::parse_x509_certificate(&leaf)) else { return false };
        if leaf.issuer().as_raw() != ca.subject().as_raw() {
            return false;
        }
        match kind {
            Kind::Classic => leaf.verify_signature(Some(ca.public_key())).is_ok(),
            Kind::PostQuantum => {
                use x509_parser::extensions::ParsedExtension;
                let ski = ca.extensions().iter().find_map(|e| match e.parsed_extension() {
                    ParsedExtension::SubjectKeyIdentifier(k) => Some(k.0.to_vec()),
                    _ => None,
                });
                let aki = leaf.extensions().iter().find_map(|e| match e.parsed_extension() {
                    ParsedExtension::AuthorityKeyIdentifier(a) => a.key_identifier.as_ref().map(|k| k.0.to_vec()),
                    _ => None,
                });
                ski.is_some() && ski == aki
            }
        }
    }

    /// openssl's key options for a kind: classic ECDSA P-384 (CNSA 1.0, as
    /// Chrome asks of CA keys from 2027), or ML-DSA.
    fn keygen(kind: Kind) -> Vec<&'static str> {
        match kind {
            Kind::Classic => vec!["-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-384"],
            Kind::PostQuantum => vec!["-algorithm", PQ_ALG],
        }
    }

    /// The digest openssl signs with (ML-DSA signs the whole message: none).
    fn digest(kind: Kind) -> Option<&'static str> {
        match kind {
            Kind::Classic => Some("-sha384"),
            Kind::PostQuantum => None,
        }
    }

    fn create_ca_kind(&self, kind: Kind) -> Result<(), String> {
        let names = self.hostnames();
        for ip in names.iter().filter(|n| is_ip(n)) {
            if !ip_permitted(ip) {
                return Err(format!("{ip} is a public IP address; use TLS_CERT_FILE/TLS_KEY_FILE with a real certificate for it."));
            }
        }
        let mut extra_dns: Vec<String> = Vec::new();
        for n in names.iter().filter(|n| !is_ip(n) && !dns_permitted(n, &[])) {
            let l = n.to_lowercase();
            if !extra_dns.contains(&l) {
                extra_dns.push(l);
            }
        }
        let constraints = LOCAL_DNS
            .iter()
            .map(|d| d.to_string())
            .chain(extra_dns.iter().cloned())
            .map(|d| format!("permitted;DNS:{d}"))
            .chain(PRIVATE_V4.iter().map(|(b, m)| format!("permitted;IP:{b}/{m}")))
            .chain(PRIVATE_V6.iter().map(|(b, m)| format!("permitted;IP:{b}/{m}")))
            .collect::<Vec<_>>()
            .join(",");
        let id = super::auth::hex(&super::auth::random_bytes(4));
        let f = self.files_of(kind);
        let tmp_key = format!("{}.tmp", f.ca_key.display());
        let tmp_crt = format!("{}.tmp", f.ca_crt.display());
        let mut gen = vec!["genpkey"];
        gen.extend(Self::keygen(kind));
        gen.extend(["-out", tmp_key.as_str()]);
        openssl(&gen)?;
        std::fs::set_permissions(&tmp_key, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        let subj = match kind {
            Kind::Classic => format!("/O=Sentry Manager/CN=Sentry Manager local CA {id}"),
            Kind::PostQuantum => format!("/O=Sentry Manager/CN=Sentry Manager post-quantum CA {id}"),
        };
        let nc = format!("nameConstraints=critical,{constraints}");
        let mut req = vec!["req", "-x509", "-new", "-key", tmp_key.as_str()];
        req.extend(Self::digest(kind));
        req.extend([
            "-days", "3650", "-subj", &subj, "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0", "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-addext", &nc, "-out", &tmp_crt,
        ]);
        openssl(&req)?;
        to_disk(&[&tmp_key, &tmp_crt])?;
        std::fs::rename(&tmp_key, &f.ca_key).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp_crt, &f.ca_crt).map_err(|e| e.to_string())?;
        write_replace(&f.ca_names, serde_json::to_string(&extra_dns).unwrap().as_bytes()).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&f.crt);
        match kind {
            Kind::Classic => self.warn("Created a new HTTPS certificate authority. Install /data/tls/ca.crt on your devices (Settings > Security) to trust the page."),
            Kind::PostQuantum => self.warn(&format!(
                "Created a new post-quantum ({PQ_ALG}) certificate authority. Install /data/tls/pq-ca.crt on your devices too (Settings > Security) before turning the post-quantum certificate on."
            )),
        }
        Ok(())
    }

    fn issue_leaf_kind(&self, kind: Kind, names: &[String]) -> Result<(), String> {
        let f = self.files_of(kind);
        let p = if kind == Kind::PostQuantum { "pq-" } else { "" };
        let san = names.iter().map(|n| if is_ip(n) { format!("IP:{n}") } else { format!("DNS:{n}") }).collect::<Vec<_>>().join(",");
        let ext = self.dir.join(format!("{p}server.ext"));
        std::fs::write(&ext, ["basicConstraints=critical,CA:FALSE", "keyUsage=critical,digitalSignature", "extendedKeyUsage=serverAuth", &format!("subjectAltName={san}")].join("\n"))
            .map_err(|e| e.to_string())?;
        let tmp_key = format!("{}.tmp", f.key.display());
        let tmp_crt = format!("{}.tmp", f.crt.display());
        let csr = self.dir.join(format!("{p}server.csr"));
        let (csr_s, ext_s) = (csr.display().to_string(), ext.display().to_string());
        let mut gen = vec!["genpkey"];
        gen.extend(Self::keygen(kind));
        gen.extend(["-out", tmp_key.as_str()]);
        openssl(&gen)?;
        std::fs::set_permissions(&tmp_key, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        let cn = names.iter().find(|n| !is_ip(n)).cloned().unwrap_or_else(|| "localhost".into());
        let subj = format!("/O=Sentry Manager/CN={cn}");
        openssl(&["req", "-new", "-key", &tmp_key, "-subj", &subj, "-out", &csr_s])?;
        let serial = format!("0x{}", super::auth::hex(&super::auth::random_bytes(16)));
        let days = LEAF_DAYS.to_string();
        let (ca_crt, ca_key) = (f.ca_crt.display().to_string(), f.ca_key.display().to_string());
        let mut x = vec!["x509", "-req", "-in", csr_s.as_str(), "-CA", &ca_crt, "-CAkey", &ca_key, "-set_serial", &serial, "-days", &days];
        x.extend(Self::digest(kind));
        x.extend(["-extfile", ext_s.as_str(), "-out", tmp_crt.as_str()]);
        openssl(&x)?;
        to_disk(&[&tmp_key, &tmp_crt])?;
        std::fs::rename(&tmp_key, &f.key).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp_crt, &f.crt).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&csr);
        let _ = std::fs::remove_file(&ext);
        match kind {
            Kind::Classic => self.info(&format!("Issued the HTTPS certificate for {}", names.join(", "))),
            Kind::PostQuantum => self.info(&format!("Issued the post-quantum ({PQ_ALG}) HTTPS certificate for {}", names.join(", "))),
        }
        Ok(())
    }

    /// Change the extra names (from the UI); returns the material and whether the CA had to be replaced.
    pub fn set_hostnames(&self, list: &[String]) -> Result<(Material, bool), super::http::HttpError> {
        use super::http::HttpError;
        let names = parse_hostnames(&list.join(",")).map_err(HttpError::from)?;
        if names.len() > 20 {
            return Err(HttpError::new(400, "At most 20 names."));
        }
        for ip in names.iter().filter(|n| is_ip(n)) {
            if !ip_permitted(ip) {
                return Err(HttpError::new(400, format!("{ip} is a public IP address. Use your own certificate (TLS_CERT_FILE) for public addresses.")));
            }
        }
        let f = self.files();
        // either CA: a device with the post-quantum one installed needs the new one as much
        let cas = || [Kind::Classic, Kind::PostQuantum].map(|k| fingerprint(&std::fs::read_to_string(self.files_of(k).ca_crt).unwrap_or_default()));
        let before = cas();
        write_replace(&f.names, serde_json::to_string(&names).unwrap().as_bytes()).map_err(|e| HttpError::internal(e.to_string()))?;
        let out = self.ensure().map_err(HttpError::internal)?;
        let after = cas();
        // (a post-quantum CA made for the first time replaces nothing)
        let replaced = before[0] != after[0] || (before[1].is_some() && before[1] != after[1]);
        Ok((out, replaced))
    }

    pub fn challenge(&self, token: &str) -> Option<String> {
        self.acme.as_ref().and_then(|a| a.challenge(token))
    }

    pub fn status(&self) -> Result<Value, String> {
        let read = |p: &Path| std::fs::read_to_string(p).map(|t| cert_info(&t)).unwrap_or(Value::Null);
        if let Some((cert, _)) = self.own() {
            let c = cert_info(&String::from_utf8_lossy(&read_own_file(cert, &self.dir)?));
            let names = if c.is_null() { json!([]) } else { c["names"].clone() };
            return Ok(json!({ "mode": "own", "certificate": c, "ca": null, "hostnames": names }));
        }
        let f = self.files();
        if let Some(a) = &self.acme {
            let issued = a.current();
            let st = a.status();
            let day = |v: &Value| v.as_str().map(|s| s.chars().take(10).collect::<String>()).unwrap_or_else(|| "?".into());
            let names = a.config.domains.join(", ");
            let summary = if issued.is_some() {
                format!(
                    "Let's Encrypt{} for {names}, renews on {} (valid until {})",
                    if a.config.staging { " (staging, not trusted by browsers)" } else { "" },
                    day(&st["renewsAt"]),
                    day(&st["validTo"])
                )
            } else {
                let next = st["nextAttemptAt"].as_str().map(|s| format!(" Next try {} UTC.", s.replace('T', " ").chars().take(16).collect::<String>())).unwrap_or_default();
                format!(
                    "Let's Encrypt for {names}: not issued yet{}.{}{next} The self-signed certificate is served until then.",
                    if st["working"] == true { " (working on it)" } else { "" },
                    st["lastError"].as_str().map(|e| format!(" {e}")).unwrap_or_default()
                )
            };
            let certificate = match &issued {
                Some(i) => cert_info(&String::from_utf8_lossy(&i.cert)),
                None => read(&f.crt),
            };
            return Ok(json!({
                "mode": "acme", "acme": st, "summary": summary, "serving": if issued.is_some() { "acme" } else { "self-signed" },
                "certificate": certificate, "ca": read(&f.ca_crt),
                "hostnames": self.hostnames(), "editable": self.stored_hostnames(), "fromEnv": self.extra_hostnames, "containerHostname": hostname()
            }));
        }
        let ca = cert_info(&std::fs::read_to_string(&f.ca_crt).map_err(|e| format!("ENOENT: no such file or directory, open '{}': {e}", f.ca_crt.display()))?);
        let certificate = cert_info(&std::fs::read_to_string(&f.crt).map_err(|e| e.to_string())?);
        let p = self.files_of(Kind::PostQuantum);
        let pq_ca = keyed_info(&std::fs::read_to_string(&p.ca_crt).unwrap_or_default());
        let pq_cert = keyed_info(&std::fs::read_to_string(&p.crt).unwrap_or_default());
        let mut out = json!({
            "mode": "local-ca", "ca": ca, "certificate": certificate,
            "hostnames": self.hostnames(), "editable": self.stored_hostnames(), "fromEnv": self.extra_hostnames,
            "containerHostname": hostname()
        });
        // (only where there is one: without it the answer is the one it always was)
        if !pq_ca.is_null() && !pq_cert.is_null() {
            out["postQuantum"] = json!({ "algorithm": PQ_ALG, "ca": pq_ca, "certificate": pq_cert });
        }
        Ok(out)
    }

    pub fn ca_pem(&self) -> Option<Vec<u8>> {
        if self.own().is_some() {
            return None;
        }
        std::fs::read(self.files().ca_crt).ok()
    }

    /// The post-quantum CA's certificate (None with an own certificate or Let's Encrypt, or before it is made).
    pub fn pq_ca_pem(&self) -> Option<Vec<u8>> {
        if self.own().is_some() || self.acme.is_some() {
            return None;
        }
        std::fs::read(self.files_of(Kind::PostQuantum).ca_crt).ok()
    }
}

/// The app's side when the root supervisor holds the certificate authority
/// (tls.js supervisorTlsSource): the files it exported (server.key,
/// server.crt, status.json, ca.crt), Let's Encrypt's pending tokens it sends,
/// and name changes asked of it over the channel.
pub struct Supervised {
    pub dir: PathBuf,
    challenges: Mutex<std::collections::HashMap<String, String>>,
    link: std::sync::OnceLock<Arc<crate::supervisor::link::Link>>,
}

impl Supervised {
    pub fn new(dir: PathBuf) -> Supervised {
        Supervised { dir, challenges: Mutex::new(Default::default()), link: std::sync::OnceLock::new() }
    }

    pub fn set_link(&self, link: Arc<crate::supervisor::link::Link>) {
        let _ = self.link.set(link);
    }

    /// A message from the supervisor: `acme-challenge` / `acme-challenge-done`.
    pub fn on_message(&self, m: &Value) {
        let t = m["type"].as_str().unwrap_or("");
        let mut c = self.challenges.lock().unwrap();
        if t == "acme-challenge" {
            let token = super::accounts::js_string(m.get("token"));
            let ka = super::accounts::js_string(m.get("keyAuthorization"));
            if super::acme::token_ok(&token) && super::acme::key_auth_ok(&ka) && c.len() < 50 {
                c.insert(token, ka);
            }
        } else if t == "acme-challenge-done" {
            c.remove(&super::accounts::js_string(m.get("token")));
        }
    }
}

/// Where the certificate comes from: this process (standalone, tests) or the root supervisor's export.
pub enum TlsSource {
    Local(TlsManager),
    Supervised(Supervised),
}

impl TlsSource {
    pub fn load(&self) -> Result<Material, String> {
        match self {
            TlsSource::Local(m) => m.ensure(),
            TlsSource::Supervised(s) => Ok(Material {
                key: std::fs::read(s.dir.join("server.key")).map_err(|e| e.to_string())?,
                cert: std::fs::read(s.dir.join("server.crt")).map_err(|e| e.to_string())?,
                own: false,
                acme: false,
                pq: match (std::fs::read(s.dir.join("pq-server.key")), std::fs::read(s.dir.join("pq-server.crt"))) {
                    (Ok(k), Ok(c)) => Some((k, c)),
                    _ => None,
                },
            }),
        }
    }

    /// The post-quantum CA's certificate, when there is one.
    pub fn pq_ca_pem(&self) -> Option<Vec<u8>> {
        match self {
            TlsSource::Local(m) => m.pq_ca_pem(),
            TlsSource::Supervised(s) => std::fs::read(s.dir.join("pq-ca.crt")).ok(),
        }
    }

    pub fn status(&self) -> Result<Value, String> {
        match self {
            TlsSource::Local(m) => m.status(),
            TlsSource::Supervised(s) => std::fs::read_to_string(s.dir.join("status.json")).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())),
        }
    }

    pub fn ca_pem(&self) -> Option<Vec<u8>> {
        match self {
            TlsSource::Local(m) => m.ca_pem(),
            TlsSource::Supervised(s) => std::fs::read(s.dir.join("ca.crt")).ok(),
        }
    }

    pub fn challenge(&self, token: &str) -> Option<String> {
        match self {
            TlsSource::Local(m) => m.challenge(token),
            TlsSource::Supervised(s) => {
                if !super::acme::token_ok(token) {
                    return None;
                }
                s.challenges.lock().unwrap().get(token).cloned()
            }
        }
    }

    /// Change the names (blocking: call from a blocking thread).
    pub fn set_hostnames(&self, list: &[String]) -> Result<(Material, bool), super::http::HttpError> {
        use super::http::HttpError;
        match self {
            TlsSource::Local(m) => m.set_hostnames(list),
            TlsSource::Supervised(s) => {
                let Some(link) = s.link.get().cloned() else { return Err(HttpError::internal("The supervisor did not answer.")) };
                let names = list.to_vec();
                let rt = tokio::runtime::Handle::try_current().map_err(|e| HttpError::internal(e.to_string()))?;
                let r = rt.block_on(async move { link.tls_hostnames(&names).await });
                match r {
                    Ok(ca_replaced) => Ok((self.load().map_err(HttpError::internal)?, ca_replaced)),
                    Err((Some(st), msg)) => Err(HttpError::new(st, msg)),
                    Err((None, msg)) => Err(HttpError::internal(msg)),
                }
            }
        }
    }
}

/// tls.js exportForApp: what the unprivileged app may have (the server key and
/// certificate, the public CA certificate and a status summary) into `out`,
/// each a fresh temp file (never through a link) renamed into place. The CA
/// key never leaves the TLS folder. The supervisor then sets owner and modes.
pub fn export_for_app(m: &TlsManager, out: &Path) -> Result<Material, String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let material = m.ensure()?;
    // 0700 only when it is made here (fsp.mkdir's mode): a folder that exists
    // keeps its mode, such as the supervisor's 0750 that lets the app's group in
    if !out.is_dir() {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(out).map_err(|e| e.to_string())?;
    }
    let status = serde_json::to_string(&m.status()?).unwrap_or_default();
    let mut files: Vec<(&str, Vec<u8>, u32)> = vec![("server.key", material.key.clone(), 0o600), ("server.crt", material.cert.clone(), 0o644), ("status.json", status.into_bytes(), 0o644)];
    if let Some(ca) = m.ca_pem() {
        files.push(("ca.crt", ca, 0o644));
    } else {
        // (an own certificate took over from the built-in one: its CA is not offered any more)
        let _ = std::fs::remove_file(out.join("ca.crt"));
    }
    // the post-quantum twin (its CA's key stays here too); when there is none
    // (any more), none of an earlier export is left for the app to serve
    let pq_ca = m.pq_ca_pem();
    match (&material.pq, pq_ca) {
        (Some((key, cert)), Some(ca)) => {
            files.push(("pq-server.key", key.clone(), 0o600));
            files.push(("pq-server.crt", cert.clone(), 0o644));
            files.push(("pq-ca.crt", ca, 0o644));
        }
        _ => {
            for name in ["pq-server.key", "pq-server.crt", "pq-ca.crt"] {
                let _ = std::fs::remove_file(out.join(name));
            }
        }
    }
    for (name, data, mode) in files {
        let file = out.join(name);
        let tmp = out.join(format!("{name}.{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).custom_flags(libc::O_NOFOLLOW).mode(mode).open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&data).map_err(|e| e.to_string())?;
        f.set_permissions(std::fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
        crate::can::util::sync_file(&f).map_err(|e| e.to_string())?;
        drop(f);
        std::fs::rename(&tmp, &file).map_err(|e| e.to_string())?;
    }
    Ok(material)
}

/// A rustls server configuration for this key and chain (HTTP/2 and HTTP/1.1, TLS 1.2 and 1.3).
pub fn server_config(m: &Material, alpn_h2: bool) -> Result<Arc<rustls::ServerConfig>, String> {
    let certs: Vec<rustls::pki_types::CertificateDer<'static>> = pem_ders(&m.cert).into_iter().map(rustls::pki_types::CertificateDer::from).collect();
    if certs.is_empty() {
        return Err("no certificate in the PEM".into());
    }
    let provider = crate::core::tls::crypto_provider();
    let classic = certified_key(&provider, certs, &m.key)?;
    // a twin that cannot be loaded is left out: everyone gets the classic one
    let pq = m.pq.as_ref().and_then(|(key, cert)| {
        let certs: Vec<rustls::pki_types::CertificateDer<'static>> = pem_ders(cert).into_iter().map(rustls::pki_types::CertificateDer::from).collect();
        (!certs.is_empty()).then(|| certified_key(&provider, certs, key).ok()).flatten()
    });
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(PickCert { classic, pq }));
    cfg.alpn_protocols = if alpn_h2 { vec![b"h2".to_vec(), b"http/1.1".to_vec()] } else { vec![b"http/1.1".to_vec()] };
    Ok(Arc::new(cfg))
}

/// A chain and its private key (PEM), checked to belong together.
fn certified_key(provider: &rustls::crypto::CryptoProvider, certs: Vec<rustls::pki_types::CertificateDer<'static>>, key_pem: &[u8]) -> Result<Arc<rustls::sign::CertifiedKey>, String> {
    let key = rustls_pemfile::private_key(&mut std::io::BufReader::new(key_pem)).map_err(|e| e.to_string())?.ok_or("no key in the PEM")?;
    let signer = provider.key_provider.load_private_key(key).map_err(|e| e.to_string())?;
    let ck = rustls::sign::CertifiedKey::new(certs, signer);
    ck.keys_match().map_err(|e| e.to_string())?;
    Ok(Arc::new(ck))
}

/// Which certificate a client gets: the post-quantum one when it says it can
/// check ML-DSA (Chrome 150+, Firefox with it on), else the classic ECDSA one,
/// which every device accepts. (ML-DSA signs only in TLS 1.3, which every
/// client that lists it speaks.)
#[derive(Debug)]
struct PickCert {
    classic: Arc<rustls::sign::CertifiedKey>,
    pq: Option<Arc<rustls::sign::CertifiedKey>>,
}

impl rustls::server::ResolvesServerCert for PickCert {
    fn resolve(&self, hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        match &self.pq {
            Some(pq) if hello.signature_schemes().contains(&PQ_SCHEME) => Some(pq.clone()),
            _ => Some(self.classic.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_failed_replace_keeps_the_old_file() {
        let dir = std::env::temp_dir().join(format!("lean-tls-replace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hostnames.json");
        super::write_replace(&file, b"[\"nas.lan\"]").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[\"nas.lan\"]");
        // the temp name is taken by a folder: the write fails, the saved list stays
        std::fs::create_dir_all(dir.join("hostnames.json.tmp/x")).unwrap();
        assert!(super::write_replace(&file, b"[]").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[\"nas.lan\"]");
        std::fs::remove_dir_all(dir.join("hostnames.json.tmp")).unwrap();
        super::write_replace(&file, b"[]").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[]");
        assert!(!dir.join("hostnames.json.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use super::*;

    /// A full handshake in memory; the leaf certificate the client was given.
    fn handshake(server: Arc<rustls::ServerConfig>, client: Arc<rustls::ClientConfig>) -> Result<Vec<u8>, rustls::Error> {
        let mut s = rustls::ServerConnection::new(server)?;
        let mut c = rustls::ClientConnection::new(client, "localhost".try_into().unwrap())?;
        for _ in 0..20 {
            let mut buf = Vec::new();
            while c.wants_write() {
                c.write_tls(&mut buf).unwrap();
            }
            let mut rest = &buf[..];
            while !rest.is_empty() {
                s.read_tls(&mut rest).unwrap();
                s.process_new_packets()?;
            }
            let mut buf = Vec::new();
            while s.wants_write() {
                s.write_tls(&mut buf).unwrap();
            }
            let mut rest = &buf[..];
            while !rest.is_empty() {
                c.read_tls(&mut rest).unwrap();
                c.process_new_packets()?;
            }
            if !c.is_handshaking() && !s.is_handshaking() {
                break;
            }
        }
        Ok(c.peer_certificates().unwrap()[0].to_vec())
    }

    /// A client trusting `ca`; `pq`: whether it lists (and can check) ML-DSA.
    fn client(ca: &[u8], pq: bool) -> Arc<rustls::ClientConfig> {
        let mut provider = (*crypto_provider()).clone();
        if !pq {
            let keep = |s: &rustls::SignatureScheme| !matches!(s, rustls::SignatureScheme::ML_DSA_44 | rustls::SignatureScheme::ML_DSA_65 | rustls::SignatureScheme::ML_DSA_87);
            let algs = provider.signature_verification_algorithms;
            let mapping: Vec<_> = algs.mapping.iter().filter(|(s, _)| keep(s)).cloned().collect();
            provider.signature_verification_algorithms = rustls::crypto::WebPkiSupportedAlgorithms { all: algs.all, mapping: Box::leak(mapping.into_boxed_slice()) };
        }
        let mut roots = rustls::RootCertStore::empty();
        roots.add(rustls::pki_types::CertificateDer::from(ca.to_vec())).unwrap();
        Arc::new(rustls::ClientConfig::builder_with_provider(Arc::new(provider)).with_safe_default_protocol_versions().unwrap().with_root_certificates(roots).with_no_client_auth())
    }

    #[test]
    fn the_post_quantum_twin_goes_only_to_clients_that_can_check_it() {
        let dir = std::env::temp_dir().join(format!("lean-tls-pq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = TlsManager::new(dir.clone(), None, vec![], None, None, None);
        let material = m.ensure().unwrap();
        let st = m.status().unwrap();
        assert_eq!(keyed_info(&String::from_utf8(m.ca_pem().unwrap()).unwrap())["key"], "ECDSA P-384");
        assert_eq!(keyed_info(&String::from_utf8(material.cert.clone()).unwrap())["key"], "ECDSA P-384");
        assert!(st["ca"].get("key").is_none(), "the classic answer keeps its shape");
        // an openssl without ML-DSA (before 3.5, like Ubuntu 24.04's; the image has 3.5):
        // HTTPS goes on with the classic certificate alone
        let mldsa = std::process::Command::new("openssl").args(["list", "-signature-algorithms"]).output().map(|o| String::from_utf8_lossy(&o.stdout).contains(PQ_ALG)).unwrap_or(false);
        if !mldsa {
            assert!(material.pq.is_none() && st["postQuantum"].is_null() && m.pq_ca_pem().is_none());
            let classic_ca = pem_der(&String::from_utf8(m.ca_pem().unwrap()).unwrap()).unwrap();
            let classic_leaf = pem_der(&String::from_utf8(material.cert.clone()).unwrap()).unwrap();
            assert_eq!(handshake(server_config(&material, false).unwrap(), client(&classic_ca, true)).unwrap(), classic_leaf);
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        let (_, pq_cert) = material.pq.clone().expect("a post-quantum twin");
        assert_eq!(st["postQuantum"]["algorithm"], PQ_ALG);
        assert_eq!(st["postQuantum"]["ca"]["key"], "ML-DSA-65");
        assert_eq!(st["postQuantum"]["certificate"]["key"], "ML-DSA-65");
        assert!(m.signed_by_kind(Kind::PostQuantum) && m.signed_by_kind(Kind::Classic));
        let classic_ca = pem_der(&String::from_utf8(m.ca_pem().unwrap()).unwrap()).unwrap();
        let pq_ca = pem_der(&String::from_utf8(m.pq_ca_pem().unwrap()).unwrap()).unwrap();
        let classic_leaf = pem_der(&String::from_utf8(material.cert.clone()).unwrap()).unwrap();
        let pq_leaf = pem_der(&String::from_utf8(pq_cert).unwrap()).unwrap();

        let cfg = server_config(&material, false).unwrap();
        // Chrome 150+: lists ML-DSA, trusts the post-quantum CA
        assert_eq!(handshake(cfg.clone(), client(&pq_ca, true)).unwrap(), pq_leaf);
        // any other client: the classic certificate, checked against the classic CA
        assert_eq!(handshake(cfg.clone(), client(&classic_ca, false)).unwrap(), classic_leaf);
        // a client that lists ML-DSA but trusts only the classic CA gets the twin and refuses it (the warning)
        assert!(handshake(cfg, client(&classic_ca, true)).is_err());
        // turned off: everyone gets the classic one
        let off = Material { pq: None, ..material.clone() };
        assert_eq!(handshake(server_config(&off, false).unwrap(), client(&classic_ca, true)).unwrap(), classic_leaf);

        // nothing is made again while it all fits
        let again = m.ensure().unwrap();
        assert_eq!(again.cert, material.cert);
        assert_eq!(again.pq, material.pq);
        // a new name: both certificates are issued again (from the same CAs, which cover it)
        let (renamed, replaced) = m.set_hostnames(&["nas.lan".into()]).unwrap();
        assert!(!replaced);
        assert_ne!(renamed.pq, material.pq);
        assert!(m.status().unwrap()["postQuantum"]["certificate"]["names"].as_array().unwrap().iter().any(|n| n == "nas.lan"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bad_names_from_the_environment_are_left_out_not_fatal() {
        let (names, left_out) = usable_hostnames("https://nas.local, 203.0.113.5, NAS.lan nas.lan,192.168.1.4", false);
        assert_eq!(names, ["nas.lan", "192.168.1.4"]);
        assert_eq!(left_out.len(), 2, "{left_out:?}");
        assert!(left_out[0].contains("\"https://nas.local\"") && left_out[1].contains("203.0.113.5 is a public IP address"), "{left_out:?}");
        let (names, left_out) = usable_hostnames("203.0.113.5,nas.lan", true);
        assert_eq!((names, left_out.len()), (vec!["nas.lan".to_string()], 0), "with an own certificate a public address is normal");
        assert_eq!(usable_hostnames("", false), (vec![], vec![]));
        // the server opens with them
        let dir = std::env::temp_dir().join(format!("lean-tls-envnames-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let env = [("DATA_PATH", dir.to_string_lossy().into_owned()), ("TLS_HOSTNAMES", "https://nas.local,203.0.113.5,nas.lan".into())];
        let config = crate::core::Config::from_map(env.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let st = crate::core::AppState::open_with(config, crate::core::log::Logger::with("error", 100, true, None, 1)).map_err(|e| format!("did not open: {e}")).unwrap();
        match &st.tls {
            Some(TlsSource::Local(m)) => assert_eq!(m.extra_hostnames, ["nas.lan"]),
            _ => panic!("its own certificate authority"),
        }
        drop(st);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_own_certificate_that_cannot_be_read_is_stood_in_for_until_it_can() {
        let dir = std::env::temp_dir().join(format!("lean-tls-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (cert, key) = (dir.join("my.crt"), dir.join("my.key"));
        let m = TlsManager::new(dir.join("tls"), None, vec!["nas.lan".into()], Some(cert.display().to_string()), Some(key.display().to_string()), None);
        let out = dir.join("app");
        let built_in = export_for_app(&m, &out).expect("the built-in certificate stands in");
        assert!(!built_in.own);
        assert!(server_config(&built_in, true).is_ok());
        assert_eq!(m.status().unwrap()["mode"], "local-ca");
        assert!(out.join("ca.crt").exists());
        // a file that is there but no certificate is no better
        std::fs::write(&cert, b"not a certificate").unwrap();
        std::fs::write(&key, b"not a key").unwrap();
        assert!(!m.ensure().unwrap().own);
        // readable at last: it is used, and the built-in CA is not offered any more
        std::fs::write(&cert, &built_in.cert).unwrap();
        std::fs::write(&key, &built_in.key).unwrap();
        assert!(export_for_app(&m, &out).unwrap().own);
        assert_eq!(m.status().unwrap()["mode"], "own");
        assert!(m.ca_pem().is_none() && !out.join("ca.crt").exists());
        // one that was in use is never swapped for the built-in one
        std::fs::remove_file(&key).unwrap();
        assert!(export_for_app(&m, &out).is_err());
        assert_eq!(std::fs::read(out.join("server.crt")).unwrap(), built_in.cert, "the copy in use stays");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_certificate_authoritys_key_is_never_taken_for_an_own_certificate() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("lean-tls-own-ca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (tls, mine, out) = (dir.join("tls"), dir.join("my-cert"), dir.join("app"));
        std::fs::create_dir_all(&mine).unwrap();
        TlsManager::new(tls.clone(), None, vec![], None, None, None).ensure().unwrap();
        let (cert, key) = (mine.join("fullchain.pem"), mine.join("privkey.pem"));
        let (cert_s, key_s) = (cert.display().to_string(), key.display().to_string());
        let put = |c: &Path, k: &Path| {
            let _ = std::fs::remove_file(&cert);
            let _ = std::fs::remove_file(&key);
            symlink(c, &cert).unwrap();
            symlink(k, &key).unwrap();
        };
        // a new manager each time, as at a start
        let export = || export_for_app(&TlsManager::new(tls.clone(), None, vec![], Some(cert_s.clone()), Some(key_s.clone()), None), &out).unwrap();
        let ca_key = std::fs::read(tls.join("ca.key")).unwrap();
        let refused = || {
            assert!(!export().own, "the built-in certificate stands in");
            assert_ne!(std::fs::read(out.join("server.key")).unwrap(), ca_key);
        };
        // links into the TLS folder
        put(&tls.join("ca.crt"), &tls.join("ca.key"));
        refused();
        // the same key by another way, with the authority's certificate or another one made for it
        let (copy_key, copy_crt, other_crt) = (dir.join("copy.key"), dir.join("copy.crt"), dir.join("other.crt"));
        std::fs::write(&copy_key, &ca_key).unwrap();
        std::fs::copy(tls.join("ca.crt"), &copy_crt).unwrap();
        let s = |p: &Path| p.display().to_string();
        openssl(&["req", "-x509", "-new", "-key", &s(&copy_key), "-days", "30", "-subj", "/CN=nas.lan", "-out", &s(&other_crt)]).unwrap();
        put(&copy_crt, &copy_key);
        refused();
        put(&other_crt, &copy_key);
        refused();
        // a pipe is not waited for
        let pipe = dir.join("pipe");
        let c_pipe = std::ffi::CString::new(s(&pipe)).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_pipe.as_ptr(), 0o600) }, 0);
        put(&copy_crt, &pipe);
        refused();
        // links to a certificate of one's own go on working, also one signed by itself and so marked as an authority
        let (own_key, own_crt) = (dir.join("own.key"), dir.join("own.crt"));
        openssl(&["genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256", "-out", &s(&own_key)]).unwrap();
        openssl(&["req", "-x509", "-new", "-key", &s(&own_key), "-days", "30", "-subj", "/CN=nas.lan", "-addext", "subjectAltName=DNS:nas.lan", "-out", &s(&own_crt)]).unwrap();
        put(&own_crt, &own_key);
        assert!(export().own);
        assert_eq!(std::fs::read(out.join("server.key")).unwrap(), std::fs::read(&own_key).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names() {
        assert_eq!(parse_hostnames("NAS.lan, [fd00::5] 192.168.1.4 nas.lan").unwrap(), vec!["nas.lan", "fd00::5", "192.168.1.4"]);
        assert_eq!(parse_hostnames("bad_name").unwrap_err().message, "\"bad_name\" is not a host name or IP address.");
        assert_eq!(canonical_name("0:0:0:0:0:0:0:1"), "::1");
        assert_eq!(canonical_name("FD00:0:0:0:0:0:0:5"), "fd00::5");
        assert!(ip_permitted("192.168.1.4"));
        assert!(ip_permitted("100.100.0.1"));
        assert!(!ip_permitted("8.8.8.8"));
        assert!(ip_permitted("fd00::5"));
        assert!(!ip_permitted("2001:db8::1"));
        assert!(dns_permitted("nas.lan", &[]));
        assert!(!dns_permitted("example.com", &[]));
        assert!(dns_permitted("a.example.com", &["example.com".into()]));
    }
}

/// The crypto every TLS connection here uses (the HTTPS server, the node
/// links, Let's Encrypt and outgoing requests): aws-lc-rs with the
/// post-quantum hybrids preferred, X25519MLKEM768 (what current browsers
/// offer) then SECP256R1MLKEM768, so traffic recorded today stays private
/// once quantum computers can break X25519 and P-256. A client that offers
/// neither gets X25519, P-256 or P-384 as before. (Hybrids exist only in
/// TLS 1.3; the certificates stay ECDSA P-256 until browsers accept
/// post-quantum ones.)
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    use rustls::crypto::aws_lc_rs::{default_provider, kx_group};
    Arc::new(rustls::crypto::CryptoProvider {
        kx_groups: vec![kx_group::X25519MLKEM768, kx_group::SECP256R1MLKEM768, kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1],
        ..default_provider()
    })
}
