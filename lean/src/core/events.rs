//! Live updates (`GET /api/events`, index.js): Server-Sent Events, `hello`
//! once, then `changed` with `{ "topics": [...] }`. Topics announced within
//! 400 ms go out together, in the order they were first announced; a
//! `: ping` comment every 20 s; at most 200 open streams, 20 of one session and
//! 60 of one account (503 beyond). A stream ends at a ping once its session may
//! no longer have it (signed out, removed).

use bytes::Bytes;
use indexmap::IndexSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

pub const MAX_EVENT_CLIENTS: usize = 200;
/// Of these, the most one session (one signed-in browser) and one account may hold open, so
/// that nobody takes them all from the others.
pub const MAX_PER_SESSION: usize = 20;
pub const MAX_PER_ACCOUNT: usize = 60;
pub const BATCH_MS: u64 = 400;
pub const PING_MS: u64 = 20_000;
/// Frames a stream may have waiting; a client that stops reading is dropped beyond this (its
/// page reconnects and starts again from hello) rather than its frames piling up.
pub const MAX_QUEUED_FRAMES: usize = 64;

/// Whose stream it is: the session (its hash) and the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub session: String,
    pub user: String,
}

/// Whether `new` may open one more stream beside those open now.
pub fn has_room<'a>(open: impl Iterator<Item = &'a Owner>, new: &Owner) -> bool {
    let (mut session, mut account) = (0, 0);
    for o in open {
        session += usize::from(o.session == new.session);
        account += usize::from(o.user == new.user);
    }
    session < MAX_PER_SESSION && account < MAX_PER_ACCOUNT
}

/// Whether a stream's session may still have it (it reads the database: called on a blocking thread).
pub type StillOn = Arc<dyn Fn() -> bool + Send + Sync>;

struct Client {
    id: u64,
    tx: mpsc::Sender<Bytes>,
    /// None: this server's own listener (Home Assistant)
    owner: Option<Owner>,
}

#[derive(Default)]
struct Inner {
    clients: Vec<Client>,
    next: u64,
    pending: IndexSet<String>,
    timer: bool,
}

#[derive(Default)]
pub struct Hub {
    inner: Mutex<Inner>,
}

/// One open stream; it leaves the hub when dropped (the browser went away).
pub struct Subscription {
    hub: Arc<Hub>,
    id: u64,
    pub rx: mpsc::Receiver<Bytes>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.hub.inner.lock().unwrap().clients.retain(|c| c.id != self.id);
    }
}

pub fn changed_frame(topics: &[String]) -> String {
    format!("event: changed\ndata: {}\n\n", serde_json::json!({ "topics": topics }))
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        Arc::new(Hub::default())
    }

    pub fn clients(&self) -> usize {
        self.inner.lock().unwrap().clients.len()
    }

    /// A new stream of this server's own, or None when 200 are open already.
    pub fn subscribe(self: &Arc<Self>) -> Option<Subscription> {
        self.open(None)
    }

    /// A new stream for a page, or None when 200 are open already or its session or account
    /// holds its share.
    pub fn subscribe_for(self: &Arc<Self>, owner: Owner) -> Option<Subscription> {
        self.open(Some(owner))
    }

    fn open(self: &Arc<Self>, owner: Option<Owner>) -> Option<Subscription> {
        let mut i = self.inner.lock().unwrap();
        if i.clients.len() >= MAX_EVENT_CLIENTS {
            return None;
        }
        if owner.as_ref().is_some_and(|o| !has_room(i.clients.iter().filter_map(|c| c.owner.as_ref()), o)) {
            return None;
        }
        let (tx, rx) = mpsc::channel(MAX_QUEUED_FRAMES);
        i.next += 1;
        let id = i.next;
        i.clients.push(Client { id, tx, owner });
        Some(Subscription { hub: self.clone(), id, rx })
    }

    /// Something changed: every open page hears of it within 400 ms (with whatever else changed meanwhile).
    pub fn announce(self: &Arc<Self>, topic: &str) {
        let mut i = self.inner.lock().unwrap();
        i.pending.insert(topic.to_string());
        if i.timer {
            return;
        }
        i.timer = true;
        drop(i);
        let hub = self.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn(async move {
                    tokio::time::sleep(Duration::from_millis(BATCH_MS)).await;
                    hub.flush();
                });
            }
            Err(_) => {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(BATCH_MS));
                    hub.flush();
                });
            }
        }
    }

    fn flush(&self) {
        let mut i = self.inner.lock().unwrap();
        i.timer = false;
        let topics: Vec<String> = i.pending.drain(..).collect();
        if topics.is_empty() {
            return;
        }
        let frame = Bytes::from(changed_frame(&topics));
        // a full queue (the client stopped reading) ends that stream, as a closed one does
        i.clients.retain(|c| c.tx.try_send(frame.clone()).is_ok());
    }

    /// Server shutting down: every stream ends.
    pub fn close_all(&self) {
        self.inner.lock().unwrap().clients.clear();
    }
}

/// The body of an /api/events answer: hello, the changes, a ping every 20 s. Each ping first
/// asks `still` (when there is one), and the stream ends once that says no.
pub fn stream_body(sub: Subscription, still: Option<StillOn>) -> axum::body::Body {
    let hello = futures_util::stream::once(async { Ok::<Bytes, std::io::Error>(Bytes::from_static(b"event: hello\ndata: {}\n\n")) });
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_millis(PING_MS), Duration::from_millis(PING_MS));
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let rest = futures_util::stream::unfold((sub, ping, still), |(mut sub, mut ping, still)| async move {
        tokio::select! {
            m = sub.rx.recv() => m.map(|b| (Ok(b), (sub, ping, still))),
            _ = ping.tick() => {
                let on = match still.clone() {
                    Some(f) => tokio::task::spawn_blocking(move || f()).await.unwrap_or(true),
                    None => true,
                };
                on.then(|| (Ok(Bytes::from_static(b": ping\n\n")), (sub, ping, still)))
            }
        }
    });
    axum::body::Body::from_stream(futures_util::StreamExt::chain(hello, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn memory_bound_slow_change_client_does_not_retain_job_history() {
        let hub = Hub::new();
        let _slow = hub.subscribe().unwrap();
        let mut fast = hub.subscribe().unwrap();
        for _ in 0..128 {
            hub.announce("inventory");
            hub.flush();
            assert_eq!(&fast.rx.try_recv().unwrap()[..], b"event: changed\ndata: {\"topics\":[\"inventory\"]}\n\n");
        }
        assert_eq!(hub.clients(), 1, "the slow client must be disconnected; the draining client stays connected");
    }

    #[tokio::test(start_paused = true)]
    async fn batches_within_400ms() {
        let hub = Hub::new();
        let mut a = hub.subscribe().unwrap();
        hub.announce("jobs");
        hub.announce("vehicles");
        hub.announce("jobs");
        assert!(a.rx.try_recv().is_err());
        tokio::time::sleep(Duration::from_millis(401)).await;
        let got = a.rx.recv().await.unwrap();
        assert_eq!(&got[..], b"event: changed\ndata: {\"topics\":[\"jobs\",\"vehicles\"]}\n\n");
        hub.announce("bin");
        tokio::time::sleep(Duration::from_millis(401)).await;
        assert_eq!(&a.rx.recv().await.unwrap()[..], b"event: changed\ndata: {\"topics\":[\"bin\"]}\n\n");
        drop(a);
        assert_eq!(hub.clients(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_stops_reading_is_dropped_not_queued_for() {
        let hub = Hub::new();
        let mut stalled = hub.subscribe().unwrap();
        let mut reading = hub.subscribe().unwrap();
        for n in 0..MAX_QUEUED_FRAMES + 1 {
            hub.announce(&format!("t{n}"));
            tokio::time::sleep(Duration::from_millis(401)).await;
            assert!(reading.rx.recv().await.is_some());
        }
        assert_eq!(hub.clients(), 1, "the stalled stream left the hub");
        let mut queued = 0;
        while stalled.rx.recv().await.is_some() {
            queued += 1;
        }
        assert_eq!(queued, MAX_QUEUED_FRAMES, "what was queued arrives, then the stream ends");
    }

    #[test]
    fn at_most_200() {
        let hub = Hub::new();
        let subs: Vec<_> = (0..MAX_EVENT_CLIENTS).map(|_| hub.subscribe().unwrap()).collect();
        assert!(hub.subscribe().is_none());
        drop(subs);
        assert!(hub.subscribe().is_some());
    }

    fn owner(session: &str, user: &str) -> Owner {
        Owner { session: session.into(), user: user.into() }
    }

    #[test]
    fn one_session_or_account_cannot_take_every_stream() {
        let hub = Hub::new();
        let mut a: Vec<_> = (0..MAX_PER_SESSION).map(|_| hub.subscribe_for(owner("a", "guest")).unwrap()).collect();
        assert!(hub.subscribe_for(owner("a", "guest")).is_none(), "the session's share");
        assert!(hub.subscribe_for(owner("z", "boss")).is_some(), "another account's");
        a.pop();
        a.push(hub.subscribe_for(owner("a", "guest")).expect("a closed one makes room"));
        // more sessions of the same account, up to the account's share
        for n in 0..MAX_PER_ACCOUNT - MAX_PER_SESSION {
            a.push(hub.subscribe_for(owner(&format!("b{}", n / MAX_PER_SESSION), "guest")).unwrap());
        }
        assert!(hub.subscribe_for(owner("c", "guest")).is_none(), "the account's share");
        assert!(hub.subscribe_for(owner("z", "boss")).is_some());
        assert!(hub.subscribe().is_some(), "this server's own");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_ends_at_a_ping_once_its_session_is_over() {
        use http_body_util::BodyExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        let hub = Hub::new();
        let on = Arc::new(AtomicBool::new(true));
        let f = on.clone();
        let mut body = stream_body(hub.subscribe_for(owner("a", "guest")).unwrap(), Some(Arc::new(move || f.load(Ordering::SeqCst))));
        let hello = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert!(hello.starts_with(b"event: hello"));
        for _ in 0..5 {
            assert_eq!(&body.frame().await.unwrap().unwrap().into_data().unwrap()[..], b": ping\n\n");
        }
        on.store(false, Ordering::SeqCst);
        assert!(body.frame().await.is_none(), "ended");
        assert_eq!(hub.clients(), 0);
    }
}
