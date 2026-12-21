//! What the converter says while it runs: each message goes to the app's logger (scope
//! "converter", connected by wire/converter.rs before the converter starts), which keeps it for
//! the Logs page and prints it to the container's log; to stderr while nothing is connected
//! (tests, tools). A message is never on the container's log twice.
//!
//! The Logs page keeps the last 1000 lines, so a message that can come once per clip of a long
//! job (`info_each`, `warn_each`) reaches it EACH times per EVERY and kind, and one that is said
//! again at every look (`warn_once`) once per EVERY; the rest goes to stderr only.
//!
//! No lock is held while the logger is called.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
}

type Sink = Arc<dyn Fn(Level, &str) + Send + Sync>;

/// How many lines of one kind reach the logger in a row, and after how long they do again.
const EACH: u32 = 20;
const EVERY: Duration = Duration::from_secs(6 * 3600);
const MAX_KINDS: usize = 1000;
const PREFIX: &str = "[CONVERTER] ";

/// The kind a message is counted with.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Kind<'a> {
    /// said as often as it comes
    Every,
    /// at most EACH lines of this name
    Each(&'a str),
    /// the same line once
    Once,
}

struct Said {
    since: Instant,
    n: u32,
}

pub(crate) struct Say {
    sink: RwLock<Option<Sink>>,
    said: Mutex<BTreeMap<String, Said>>,
}

impl Say {
    pub(crate) const fn new() -> Say {
        Say { sink: RwLock::new(None), said: Mutex::new(BTreeMap::new()) }
    }

    pub(crate) fn connect(&self, f: impl Fn(Level, &str) + Send + Sync + 'static) {
        *self.sink.write().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(f));
    }

    /// The message handed to the logger; false when it is for stderr instead (nothing is
    /// connected, or the logger has had its share of this kind).
    pub(crate) fn hand_on(&self, level: Level, kind: Kind, line: &str, now: Instant) -> bool {
        let sink = self.sink.read().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(sink) = sink else { return false };
        let (key, most) = match kind {
            Kind::Every => (None, 0),
            Kind::Each(name) => (Some(name), EACH),
            Kind::Once => (Some(line), 1),
        };
        let n = key.map_or(0, |key| self.count(key, now));
        if n > most {
            return false;
        }
        sink(level, line.strip_prefix(PREFIX).unwrap_or(line));
        if n == EACH {
            sink(level, "More lines like the last one are only in the container's log for the next hours");
        }
        true
    }

    fn count(&self, key: &str, now: Instant) -> u32 {
        let mut said = self.said.lock().unwrap_or_else(|p| p.into_inner());
        if said.len() >= MAX_KINDS && !said.contains_key(key) {
            said.retain(|_, s| now.saturating_duration_since(s.since) < EVERY);
            if said.len() >= MAX_KINDS {
                // (too many different ones: for stderr only)
                return u32::MAX;
            }
        }
        let s = said.entry(key.to_string()).or_insert(Said { since: now, n: 0 });
        if now.saturating_duration_since(s.since) >= EVERY {
            *s = Said { since: now, n: 0 };
        }
        s.n = s.n.saturating_add(1);
        s.n
    }
}

static SAY: Say = Say::new();

/// Where the messages go from now on (the app's logger).
pub fn connect(f: impl Fn(Level, &str) + Send + Sync + 'static) {
    SAY.connect(f);
}

fn say(level: Level, kind: Kind, line: String) {
    if !SAY.hand_on(level, kind, &line, Instant::now()) {
        eprintln!("{line}");
    }
    #[cfg(test)]
    super::service::LOGGED.lock().unwrap_or_else(|p| p.into_inner()).push(line);
}

pub fn info(line: String) {
    say(Level::Info, Kind::Every, line);
}
/// What went wrong, or needs someone.
pub fn warn(line: String) {
    say(Level::Warn, Kind::Every, line);
}
/// A message that can come once per clip (`kind`: what it is about).
pub fn info_each(kind: &str, line: String) {
    say(Level::Info, Kind::Each(kind), line);
}
pub fn warn_each(kind: &str, line: String) {
    say(Level::Warn, Kind::Each(kind), line);
}
/// A message that comes again, word for word, each time something is looked at.
pub fn warn_once(line: String) {
    say(Level::Warn, Kind::Once, line);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept() -> (Arc<Say>, Arc<Mutex<Vec<(Level, String)>>>) {
        let (say, got) = (Arc::new(Say::new()), Arc::new(Mutex::new(vec![])));
        let g = got.clone();
        say.connect(move |level, line| g.lock().unwrap().push((level, line.to_string())));
        (say, got)
    }

    #[test]
    fn a_message_reaches_the_logger_once_with_its_level_and_without_the_prefix() {
        let now = Instant::now();
        let none = Say::new();
        assert!(!none.hand_on(Level::Warn, Kind::Every, "[CONVERTER] before", now), "nothing connected: for stderr");
        let (say, got) = kept();
        assert!(say.hand_on(Level::Warn, Kind::Every, "[CONVERTER] a clip failed", now), "taken: not for stderr too");
        assert!(say.hand_on(Level::Info, Kind::Every, "no prefix", now));
        assert_eq!(*got.lock().unwrap(), [(Level::Warn, "a clip failed".to_string()), (Level::Info, "no prefix".to_string())]);
    }

    #[test]
    fn messages_per_clip_do_not_fill_the_logs() {
        let (say, got) = kept();
        let now = Instant::now();
        let taken = (0..5000).filter(|i| say.hand_on(Level::Warn, Kind::Each("clip"), &format!("clip {i}"), now)).count();
        assert_eq!(taken, EACH as usize);
        assert_eq!(got.lock().unwrap().len(), EACH as usize + 1, "and that there are more");
        assert!(got.lock().unwrap().last().unwrap().1.starts_with("More lines like the last one"));
        assert!(say.hand_on(Level::Warn, Kind::Each("other"), "another kind", now));
        assert!(say.hand_on(Level::Warn, Kind::Each("clip"), "later", now + EVERY), "again after a while");
        // the same line at every look
        assert!(say.hand_on(Level::Warn, Kind::Once, "job x could not be read", now));
        assert!(!say.hand_on(Level::Warn, Kind::Once, "job x could not be read", now));
        assert!(say.hand_on(Level::Warn, Kind::Once, "job y could not be read", now));
        // never more kinds than can be kept
        for i in 0..2 * MAX_KINDS {
            say.hand_on(Level::Warn, Kind::Once, &format!("line {i}"), now);
        }
        assert!(say.said.lock().unwrap().len() <= MAX_KINDS);
    }

    #[test]
    fn no_lock_is_held_while_the_logger_is_called() {
        let say = Arc::new(Say::new());
        let (w, n) = (Arc::downgrade(&say), Arc::new(Mutex::new(0)));
        let m = n.clone();
        say.connect(move |_, line| {
            *m.lock().unwrap() += 1;
            if let Some(s) = w.upgrade().filter(|_| line == "first") {
                // (a listener of the logger that says something itself, and one that connects)
                s.hand_on(Level::Info, Kind::Each("k"), "second", Instant::now());
                s.connect(|_, _| {});
            }
        });
        say.hand_on(Level::Info, Kind::Each("k"), "first", Instant::now());
        assert_eq!(*n.lock().unwrap(), 2);
    }
}
