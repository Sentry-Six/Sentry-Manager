//! The helper servers on core: `NodesCtx` on core's state (manager.db's
//! `nodes` and `nodeWorker` settings, audit and logs, core's TLS and its
//! certificate authority, ops' node power, this server's own power and GPUs,
//! the footage area's vehicles, the converter's planner as the worker's
//! runtime); `/api/nodes*` through core's router, `/node/v1/*` as core's raw
//! path on its HTTPS port with the certificate this connection was served with.

use super::Server;
use crate::converter::planner::Planner;
use crate::converter::process::BoundedRunner;
use crate::core::http::{RawReq, Res};
use crate::core::{Ctx as CoreCtx, HttpError, Reply};
use crate::nodes::ctx::{Level, NodesCtx, Vehicle, WorkerRuntime};
use crate::nodes::routes::NodesApi;
use crate::nodes::worker::{ReplyBody, WorkerReply, WorkerRequest};
use axum::body::Body;
use futures_util::StreamExt;
use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::Semaphore;

pub struct CoreNodes {
    srv: Weak<Server>,
    state: Arc<crate::core::AppState>,
    gpus: Mutex<Option<(std::time::Instant, (Option<String>, Value))>>,
}

impl NodesCtx for CoreNodes {
    fn setting(&self, key: &str) -> Result<Option<Value>, String> {
        self.state.setting(key).map_err(|e| e.to_string())
    }
    fn set_setting(&self, key: &str, value: &Value) -> Result<(), String> {
        self.state.set_setting(key, value).map_err(|e| e.to_string())
    }
    fn audit(&self, level: Level, line: &str) {
        match level {
            Level::Info => self.state.audit.info(line),
            Level::Warn => self.state.audit.warn(line),
            Level::Error => self.state.audit.error(line),
        }
    }
    fn log(&self, level: Level, line: &str) {
        let s = self.state.logger.scope("nodes");
        match level {
            Level::Info => s.info(line),
            Level::Warn => s.warn(line),
            Level::Error => s.error(line),
        }
    }
    fn tls_available(&self) -> bool {
        self.state.tls.is_some()
    }
    fn authority_pem(&self) -> Option<String> {
        self.state.tls.as_ref()?.ca_pem().map(|b| String::from_utf8_lossy(&b).into_owned())
    }
    fn node_power(&self, node: &str, at: i64, w: Option<f64>, encoding: bool) {
        if let Some(ops) = self.srv.upgrade().and_then(|s| s.ops().cloned()) {
            ops.node_power(node, at, w, encoding);
        }
    }
    fn own_power(&self) -> Option<Value> {
        // (the main asks about every 30 s: sampling holds 45 s and the numbers stay live)
        let ops = self.srv.upgrade()?.ops()?.clone();
        Some(ops.power_for_main())
    }
    fn own_gpus(&self) -> Option<(Option<String>, Value)> {
        // index.js ownHardware: kept 10 minutes (detectGpus runs vainfo)
        let mut g = self.gpus.lock().unwrap();
        if let Some((at, v)) = g.as_ref() {
            if at.elapsed() < std::time::Duration::from_secs(600) {
                return Some(v.clone());
            }
        }
        let v = (crate::ops::diag::cpu_model(), crate::ops::gpu::detect_gpus_cached());
        *g = Some((std::time::Instant::now(), v.clone()));
        Some(v)
    }
    fn vehicles(&self) -> Vec<Vehicle> {
        let Some(s) = self.srv.upgrade() else { return Vec::new() };
        let app = s.app();
        app.vehicles.list().iter().map(|v| Vehicle { id: v.id.clone(), studio_root: Some(app.studio_root(v)) }).collect()
    }
    fn data_path(&self) -> PathBuf {
        self.state.config.data.clone()
    }
    fn ffmpeg_path(&self) -> String {
        self.state.config.ffmpeg.clone()
    }
    fn ffprobe_path(&self) -> String {
        self.state.config.ffprobe.clone()
    }
    fn node_count_set(&self, lanes: &[String], n: i64) -> Result<(), String> {
        let srv = self.srv.upgrade();
        let Some(conv) = srv.as_ref().and_then(|s| s.converter()) else { return Err("the Encoder is still starting".into()) };
        conv.runtime.set_node_count(lanes, n)
    }
    fn runtime(&self) -> Option<Arc<dyn WorkerRuntime>> {
        // the converter itself (None while it starts: the worker answers "The converter is starting.")
        let rt: Arc<dyn WorkerRuntime> = self.srv.upgrade()?.converter()?.runtime.clone();
        Some(rt)
    }
}

pub fn make(srv: &Arc<Server>) -> Arc<NodesApi> {
    let ctx: Arc<dyn NodesCtx> = Arc::new(CoreNodes { srv: Arc::downgrade(srv), state: srv.state.clone(), gpus: Mutex::new(None) });
    Arc::new(NodesApi::new(ctx, crate::nodes::routes::ApiOptions { work_dir: None, bench_dir: None, poll_ms: None, spawn: None }))
}

/// The planner of the health check's encoder test.
pub fn planner(ffmpeg: &str) -> Planner<BoundedRunner> {
    Planner::new(BoundedRunner::default(), "linux", ffmpeg)
}

/// An `/api/nodes*` route for core's router.
pub fn answer(srv: &Arc<Server>, c: &mut CoreCtx) -> Result<Reply, HttpError> {
    let Some(api) = srv.nodes() else { return Err(HttpError::not_found()) };
    let body = c.body.clone().unwrap_or(Value::Null);
    let caller = crate::ops::ctx::Caller { user: c.user.clone(), client: c.client.clone(), confirmed: c.state.auth.recently_confirmed(&c.view()), https: c.secure };
    let r = crate::nodes::routes::Request { method: c.method.as_str(), path: &c.raw_path, body: &body, caller: &caller };
    match api.handle(&r) {
        Some(reply) => Ok(Reply::Raw(crate::core::http::send_json(reply.status, &reply.body, c.accept_encoding()))),
        None => Err(HttpError::not_found()),
    }
}

/// Requests answered at once on blocking threads: those of paired mains (an upload holds its
/// thread while the clip arrives), and all others, which are only refused or pair. Apart, so
/// that strangers never take a main's place, and together well below the threads there are
/// (512), which every page needs too.
static MAINS: Semaphore = Semaphore::const_new(256);
static STRANGERS: Semaphore = Semaphore::const_new(32);
/// The most of a small request (pairing, clips at once) that is read: the worker takes 4 KB,
/// and answers 413 to more.
const SMALL_BODY: usize = 4096;
/// How long a small request's body may take.
const SMALL_BODY_TIME: Duration = Duration::from_secs(10);
/// How long the rest of a refused request's body is read before the answer (a reset otherwise).
const DRAIN: Duration = Duration::from_secs(5);

/// A request's body as it comes; it ends with an error after 2 minutes without a byte.
type Incoming = Pin<Box<dyn futures_core::Stream<Item = std::io::Result<bytes::Bytes>> + Send>>;

/// `/node/v1/*`: a main's calls, before core's host and origin checks (its own token).
pub async fn node_v1(srv: Arc<Server>, q: RawReq) -> Res {
    let Some(api) = srv.nodes().cloned() else { return not_found() };
    // the DER of the certificate this connection was served with (what the main pinned): a file, read on the blocking thread
    let served = move || srv.state.tls.as_ref().and_then(|t| t.load().ok()).and_then(|m| crate::core::tls::pem_ders(&m.cert).into_iter().next());
    answer_v1(api, q.req, q.client, q.conn.encrypted, served, &MAINS, &STRANGERS).await
}

fn not_found() -> Res {
    crate::core::http::error_json(404, "Not found", None, "")
}

/// Whether this is the token of a paired main (the worker checks it again; this only says whose
/// place the request takes and whether its body is worth reading).
fn is_main(api: &NodesApi, token: &str) -> bool {
    let Ok(s) = api.worker.settings() else { return false };
    let hash = crate::core::auth::sha256_hex(token);
    s.enabled && s.mains.iter().any(|m| m["tokenHash"].as_str().is_some_and(|h| crate::core::auth::same(h.as_bytes(), hash.as_bytes())))
}

/// A small body, a little past SMALL_BODY at most (the worker then says it is too large).
async fn read_small(body: &mut Incoming) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(part) = body.next().await {
        out.extend_from_slice(&part?);
        if out.len() > SMALL_BODY {
            break;
        }
    }
    Ok(out)
}

/// Reads and drops what is left of a body, DRAIN at most, on no thread of its own.
async fn drain(body: &mut Incoming) {
    let _ = tokio::time::timeout(DRAIN, async { while let Some(Ok(_)) = body.next().await {} }).await;
}

fn ask<'a>(api: &NodesApi, method: &'a str, path: &'a str, headers: &'a [(String, String)], address: &'a str, served_cert: Option<&'a [u8]>, body: &'a mut (dyn Read + Send + 'a)) -> Option<WorkerReply> {
    api.node_v1(true, &mut WorkerRequest { method, path, headers, address, served_cert, body })
}

async fn answer_v1(api: Arc<NodesApi>, req: axum::http::Request<Body>, address: String, https: bool, served: impl FnOnce() -> Option<Vec<u8>> + Send + 'static, mains: &'static Semaphore, strangers: &'static Semaphore) -> Res {
    let (parts, body) = req.into_parts();
    // (a client that waits for "100 Continue" has sent no body: nothing to read before a refusal)
    let waits = crate::core::body::expects_continue(&parts.headers);
    let mut body: Incoming = Box::pin(crate::core::body::idle_bounded(body).fuse());
    if !https || !api.ctx.tls_available() {
        if !waits {
            drain(&mut body).await;
        }
        return not_found();
    }
    let method = parts.method.as_str().to_string();
    let path = parts.uri.path().to_string();
    let headers: Vec<(String, String)> = parts.headers.iter().map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
    let token = parts.headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).filter(|t| t.len() == 43).map(String::from);
    let main = match token {
        Some(t) => {
            let api = api.clone();
            tokio::task::spawn_blocking(move || is_main(&api, &t)).await.unwrap_or(false)
        }
        None => false,
    };
    // only these have a body the worker may read; a small one is read here, before a thread is
    // taken, and only a paired main's clip is read on the thread
    let pair = method == "POST" && path == "/node/v1/pair";
    let small = pair || (main && method == "POST" && path == "/node/v1/slots");
    let clip = main && method == "POST" && path == "/node/v1/jobs";
    let mut held = Vec::new();
    if small {
        held = match tokio::time::timeout(SMALL_BODY_TIME, read_small(&mut body)).await {
            Ok(Ok(b)) => b,
            Ok(Err(_)) => return crate::core::http::error_json(400, "The request did not arrive whole.", None, ""),
            Err(_) => return crate::core::body::timed_out(""),
        };
    }
    let Ok(place) = (if main { mains } else { strangers }).try_acquire() else {
        if small || !waits {
            drain(&mut body).await;
        }
        let mut r = crate::core::http::error_json(503, "This server is busy; try again in a few seconds.", None, "");
        r.headers_mut().insert(axum::http::header::RETRY_AFTER, axum::http::HeaderValue::from_static("5"));
        return r;
    };
    let work = tokio::task::spawn_blocking(move || {
        let _place = place;
        if clip {
            let mut reader = tokio_util::io::SyncIoBridge::new(tokio_util::io::StreamReader::new(body));
            let reply = ask(&api, &method, &path, &headers, &address, None, &mut reader);
            (reply, reader.into_inner().into_inner())
        } else {
            let cert = if pair { served() } else { None };
            let mut reader: &[u8] = &held;
            let reply = ask(&api, &method, &path, &headers, &address, cert.as_deref(), &mut reader);
            (reply, body)
        }
    });
    let Ok((Some(mut reply), mut body)) = work.await else { return not_found() };
    // what the worker left of a refused upload is read before the answer, the thread given back
    if clip || small || !waits {
        drain(&mut body).await;
    }
    let mut b = axum::http::Response::builder().status(reply.status);
    for (k, v) in &reply.headers {
        b = b.header(k.as_str(), v.as_str());
    }
    let content = std::mem::replace(&mut reply.body, ReplyBody::Close);
    // delivered() once the whole answer was taken (dropped unsent, the job it names stops)
    let done = Arc::new(Mutex::new(Some(reply)));
    let finish = move || {
        if let Some(r) = done.lock().unwrap().take() {
            r.delivered();
        }
    };
    let body = reply_body(content, finish);
    b.body(body).unwrap_or_else(|_| not_found())
}

/// The answer body for a /node/v1 reply; `finish` (the reply's delivered()) runs when its
/// last byte is handed to hyper.
fn reply_body(content: ReplyBody, finish: impl FnOnce() + Send + 'static) -> Body {
    // delivered() when the answer's last byte is handed to hyper: these answers carry a
    // Content-Length, and hyper stops polling the body once it has that many bytes, so a
    // marker chunk after the body is never reached (the answer then counted as unsent and
    // its job was stopped: the main's next GET /node/v1/jobs/<id> found "No such job.").
    // A connection gone before the last byte still drops the body unsent, as before.
    match content {
        ReplyBody::Bytes(bytes) => {
            let mut finish = Some(finish);
            let once = futures_util::stream::once(async move { Ok::<_, std::io::Error>(bytes::Bytes::from(bytes)) });
            Body::from_stream(once.inspect(move |_| {
                if let Some(f) = finish.take() {
                    f();
                }
            }))
        }
        ReplyBody::File(file, len) => {
            let r = crate::media::file_stream(tokio::io::AsyncReadExt::take(tokio::fs::File::from_std(file), len));
            let mut finish = Some(finish);
            let mut sent: u64 = 0;
            let mark = move |part: &std::io::Result<bytes::Bytes>| {
                if let Ok(b) = part {
                    sent += b.len() as u64;
                    if sent >= len {
                        if let Some(f) = finish.take() {
                            f();
                        }
                    }
                }
            };
            // (an empty file has no chunk to hand over: delivered once the stream ends)
            let mut mark = mark;
            if len == 0 {
                mark(&Ok(bytes::Bytes::new()));
            }
            Body::from_stream(r.inspect(move |p| mark(p)))
        }
        // (Node leaves such a request unanswered: the connection is ended without an answer body)
        ReplyBody::Close => Body::from_stream(futures_util::stream::once(async { Err::<bytes::Bytes, std::io::Error>(std::io::Error::other("closed")) })),
    }
}

#[cfg(test)]
mod tests {
    // The /node/v1 answers through a real hyper connection, as in production: each carries
    // a Content-Length, and the reply must count as delivered once its last byte is out
    // (it counted as unsent before, so every remote encode was stopped right after it began).
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A node of its own whose settings are kept in memory.
    struct MemNode(Mutex<HashMap<String, Value>>, PathBuf);

    impl NodesCtx for MemNode {
        fn setting(&self, key: &str) -> Result<Option<Value>, String> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn set_setting(&self, key: &str, value: &Value) -> Result<(), String> {
            self.0.lock().unwrap().insert(key.into(), value.clone());
            Ok(())
        }
        fn tls_available(&self) -> bool {
            true
        }
        fn data_path(&self) -> PathBuf {
            self.1.clone()
        }
    }

    const TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";

    /// Its worker, with node mode `on` and one main paired (TOKEN).
    fn node(name: &str, on: bool) -> (Arc<NodesApi>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("lean-node-v1-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mains = serde_json::json!([{ "id": "m1", "name": "main", "tokenHash": crate::core::auth::sha256_hex(TOKEN) }]);
        let stored = serde_json::json!({ "enabled": on, "slots": 1, "mains": mains });
        let ctx = MemNode(Mutex::new(HashMap::from([("nodeWorker".to_string(), stored)])), dir.clone());
        (Arc::new(NodesApi::new(Arc::new(ctx), crate::nodes::routes::ApiOptions { work_dir: None, bench_dir: None, poll_ms: None, spawn: None })), dir)
    }

    fn silent() -> Body {
        Body::from_stream(futures_util::stream::pending::<std::io::Result<bytes::Bytes>>())
    }

    fn call(method: &str, path: &str, token: Option<&str>, body: Body) -> axum::http::Request<Body> {
        let mut b = axum::http::Request::builder().method(method).uri(path).header("content-length", "1000");
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        b.body(body).unwrap()
    }

    #[test]
    fn refused_requests_that_send_no_body_leave_the_threads_free() {
        static MAINS: Semaphore = Semaphore::const_new(8);
        static STRANGERS: Semaphore = Semaphore::const_new(8);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(4).enable_all().build().unwrap();
        rt.block_on(async {
            let (off, dir) = node("off", false);
            let (on, dir2) = node("on", true);
            let began = std::time::Instant::now();
            let mut asked = Vec::new();
            for n in 0..12 {
                let (api, want, path) = match n % 3 {
                    0 => (off.clone(), 404, "/node/v1/jobs"),
                    1 => (on.clone(), 401, "/node/v1/jobs"),
                    _ => (on.clone(), 408, "/node/v1/pair"),
                };
                asked.push((want, tokio::spawn(answer_v1(api, call("POST", path, None, silent()), "203.0.113.5".into(), true, || None, &MAINS, &STRANGERS))));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            // a thread is free at once for everything else
            tokio::time::timeout(Duration::from_secs(1), tokio::task::spawn_blocking(|| ())).await.expect("a thread").unwrap();
            for (want, a) in asked {
                assert_eq!(a.await.unwrap().status(), want);
            }
            assert!(began.elapsed() < Duration::from_secs(20), "{:?}", began.elapsed());
            off.close();
            on.close();
            let _ = std::fs::remove_dir_all(dir);
            let _ = std::fs::remove_dir_all(dir2);
        });
    }

    #[tokio::test]
    async fn strangers_never_take_a_paired_main_s_place() {
        static MAINS: Semaphore = Semaphore::const_new(1);
        static NONE: Semaphore = Semaphore::const_new(0);
        let (api, dir) = node("lanes", true);
        let ask = |req| answer_v1(api.clone(), req, "203.0.113.6".into(), true, || None, &MAINS, &NONE);
        let r = ask(call("GET", "/node/v1/info", None, Body::empty())).await;
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers().get("retry-after").unwrap(), "5");
        assert_eq!(ask(call("GET", "/node/v1/info", Some(TOKEN), Body::empty())).await.status(), 200);
        // a paired main's small request is read whole, and its place given back each time
        assert_eq!(ask(call("POST", "/node/v1/slots", Some(TOKEN), Body::from(r#"{"slots":2}"#))).await.status(), 200);
        assert_eq!(ask(call("POST", "/node/v1/slots", Some(TOKEN), Body::from(vec![b' '; 10_000]))).await.status(), 413);
        // a clip it sends is still read by the worker, and a refused one still gets its answer
        assert_eq!(ask(call("POST", "/node/v1/jobs", Some(TOKEN), Body::from(vec![0u8; 1000]))).await.status(), 400);
        assert_eq!(MAINS.available_permits(), 1);
        api.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Serves one answer with this body and Content-Length; `read` bytes of it are read by the client.
    async fn serve_one(content: ReplyBody, len: u64, read: Option<usize>) -> bool {
        let delivered = Arc::new(AtomicBool::new(false));
        let flag = delivered.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let slot = Arc::new(Mutex::new(Some(content)));
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let svc = hyper::service::service_fn(move |_req: hyper::Request<hyper::body::Incoming>| {
                let content = slot.lock().unwrap().take().unwrap();
                let flag = flag.clone();
                async move {
                    let body = reply_body(content, move || flag.store(true, Ordering::SeqCst));
                    Ok::<_, std::convert::Infallible>(axum::http::Response::builder().status(200).header("Content-Length", len.to_string()).body(body).unwrap())
                }
            });
            let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(sock), svc).await;
        });
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        // keep-alive, as the main's client: the server must not wait for the connection to end
        c.write_all(b"POST /node/v1/jobs HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 8192];
        let head_and = |got: &Vec<u8>| got.windows(4).position(|w| w == b"\r\n\r\n").map(|i| got.len() - i - 4);
        loop {
            let want = read.map_or(len as usize, |r| r);
            if head_and(&got).is_some_and(|n| n >= want) {
                break;
            }
            let n = c.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        if read.is_some() {
            drop(c); // gone before the end of the answer
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let out = delivered.load(Ordering::SeqCst);
        server.abort();
        out
    }

    #[tokio::test]
    async fn a_json_answer_is_delivered_once_its_bytes_are_out() {
        let text = br#"{"id":"abc123"}"#.to_vec();
        let len = text.len() as u64;
        assert!(serve_one(ReplyBody::Bytes(text), len, None).await);
    }

    #[tokio::test]
    async fn an_encoded_file_is_delivered_once_its_last_byte_is_out() {
        let path = std::env::temp_dir().join(format!("node-reply-{}.bin", std::process::id()));
        std::fs::write(&path, vec![7u8; 300_000]).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        assert!(serve_one(ReplyBody::File(file, 300_000), 300_000, None).await);
        let empty = std::env::temp_dir().join(format!("node-reply-empty-{}.bin", std::process::id()));
        std::fs::write(&empty, b"").unwrap();
        assert!(serve_one(ReplyBody::File(std::fs::File::open(&empty).unwrap(), 0), 0, None).await);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(empty);
    }

    #[tokio::test]
    async fn a_file_the_main_stopped_reading_stays_unsent() {
        let path = std::env::temp_dir().join(format!("node-reply-cut-{}.bin", std::process::id()));
        // larger than the socket buffers, so the answer cannot all be handed over
        std::fs::write(&path, vec![7u8; 32 * 1024 * 1024]).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        assert!(!serve_one(ReplyBody::File(file, 32 * 1024 * 1024), 32 * 1024 * 1024, Some(64 * 1024)).await);
        let _ = std::fs::remove_file(path);
    }
}
