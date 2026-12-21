//! Outbound HTTPS, the two places the server asks anything outside: the
//! image registry (updates) and the developers' report receiver (opt-in
//! reports). Behind a trait so tests never reach the network.

use std::io::Read;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct HttpReq {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: u64,
    pub follow_redirects: bool,
    /// answers longer than this are refused (the error says so)
    pub max_body: usize,
    pub too_much: String,
}

#[derive(Clone, Debug, Default)]
pub struct HttpRes {
    pub status: u16,
    /// names in lower case
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRes {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

pub trait Transport: Send + Sync {
    fn request(&self, r: &HttpReq) -> Result<HttpRes, String>;
}

/// The client side of HTTPS for outgoing requests: the Mozilla roots, and the
/// post-quantum key exchange first (crate::core::tls::crypto_provider).
pub fn client_tls() -> std::sync::Arc<rustls::ClientConfig> {
    static C: std::sync::OnceLock<std::sync::Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let c = rustls::ClientConfig::builder_with_provider(crate::core::tls::crypto_provider())
            .with_safe_default_protocol_versions()
            .expect("TLS 1.2 and 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth();
        std::sync::Arc::new(c)
    })
    .clone()
}

/// The real one: HTTPS with the certificate checks of the Mozilla roots
/// (webpki), as Node's bundled ones; plain http only where the caller allows it.
pub struct Https;

impl Transport for Https {
    fn request(&self, r: &HttpReq) -> Result<HttpRes, String> {
        // (no proxy from the environment: Node's https and fetch use none either)
        let agent = ureq::AgentBuilder::new().tls_config(client_tls()).timeout(Duration::from_millis(r.timeout_ms)).redirects(if r.follow_redirects { 5 } else { 0 }).build();
        let mut req = agent.request(&r.method, &r.url);
        for (k, v) in &r.headers {
            req = req.set(k, v);
        }
        let res = match &r.body {
            Some(body) => req.send_bytes(body),
            None => req.call(),
        };
        let res = match res {
            Ok(res) => res,
            Err(ureq::Error::Status(_, res)) => res,
            Err(ureq::Error::Transport(t)) => {
                return Err(match t.kind() {
                    ureq::ErrorKind::Io if t.to_string().contains("timed out") => "The receiver did not answer in time.".into(),
                    _ => t.to_string(),
                })
            }
        };
        let status = res.status();
        let headers = res.headers_names().into_iter().filter_map(|n| res.header(&n).map(|v| (n.to_ascii_lowercase(), v.to_string()))).collect();
        let mut body = Vec::new();
        res.into_reader().take(r.max_body as u64 + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
        if body.len() > r.max_body {
            return Err(r.too_much.clone());
        }
        Ok(HttpRes { status, headers, body })
    }
}

/// application/x-www-form-urlencoded, as URLSearchParams writes a value.
pub fn form_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
