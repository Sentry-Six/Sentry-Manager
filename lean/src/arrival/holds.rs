//! Sentry USB's `holds` (server/sentryUsb.js interpret, inRange, holds): a
//! clip is held while the share's `.sentryusb/archive-status.json` says
//! "transferring" and the clip's name is in the transfer's first..last clip
//! range (by name, as the Pi sorts). The status file itself is read by the
//! Sentry USB link (the can/ area); this is the rule on what it holds, from
//! the parts of the file it needs, parsed as parseStatus does.
//!
//! A transfer that stopped part way (the car drove off) leaves "transferring" in the file until
//! the next archive, days later perhaps: past its give-up time it holds only a clip whose file
//! changed within SETTLE_MS.

use serde_json::Value;

/// Past the transfer's give-up time, a clip is still held this long after its file last changed.
pub const SETTLE_MS: f64 = 10.0 * 60_000.0;
/// A transfer whose status gives no give-up time is given up this long after it started.
pub const GIVE_UP_S: u64 = 24 * 3600;
/// The range's end when the Pi's last file is not a clip (an event's event.json, event.mp4 or
/// thumb.png): not known, so every clip from the first on. Sorts after every name.
pub const OPEN_END: &str = "\u{ffff}";

/// The transfer part of a parsed status (parseStatus: state, transfer).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransferStatus {
    pub transferring: bool,
    /// transfer present (an object, not an array)
    pub has_transfer: bool,
    pub first_clip: Option<String>,
    pub last_clip: Option<String>,
    /// when the Pi said it gives up, else GIVE_UP_S after it started (or wrote the file)
    pub give_up_unix: Option<u64>,
}

/// `text(v, 512)`: a string of at most 1024 UTF-16 units, control characters dropped, cut to 512.
fn text(v: Option<&Value>, max: usize) -> Option<String> {
    let s = v?.as_str()?;
    if s.encode_utf16().count() > 1024 {
        return None;
    }
    let clean: String = s.chars().filter(|c| !(('\u{0}'..='\u{1f}').contains(c) || *c == '\u{7f}')).collect();
    Some(crate::viewer::js::slice_units(&clean, max))
}

/// relpath(v): a relative path from the share root, or None.
fn relpath(v: Option<&Value>) -> Option<String> {
    let s = text(v, 512)?;
    if s.is_empty() || s.starts_with('/') || s.split('/').any(|p| p == ".." || p.is_empty()) {
        return None;
    }
    Some(s)
}

/// int(v): a non-negative safe integer
fn int(v: Option<&Value>) -> Option<u64> {
    let n = v?.as_f64()?;
    (n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n)).then_some(n as u64)
}

impl TransferStatus {
    /// From the status file's JSON; None when it is not a schema 1 status.
    pub fn parse(raw: &Value) -> Option<TransferStatus> {
        let o = raw.as_object()?;
        if o.get("schema").and_then(Value::as_f64) != Some(1.0) {
            return None;
        }
        let t = o.get("transfer").and_then(Value::as_object);
        Some(TransferStatus {
            transferring: o.get("state").and_then(Value::as_str) == Some("transferring"),
            has_transfer: t.is_some(),
            first_clip: t.and_then(|t| relpath(t.get("first_clip"))),
            last_clip: t.and_then(|t| relpath(t.get("last_clip"))),
            give_up_unix: t.and_then(|t| int(t.get("give_up_unix")).or_else(|| int(t.get("started_unix")).or_else(|| int(o.get("written_unix"))).map(|s| s + GIVE_UP_S))),
        })
    }
}

/// interpret(status).range: { first, last } clip names still arriving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range {
    pub first: String,
    pub last: String,
}

/// Whether a name starts with a Tesla stamp (2026-11-08_13-00-00).
fn stamped(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 19 && b[..19].iter().enumerate().all(|(i, c)| match i {
        4 | 7 | 13 | 16 => *c == b'-',
        10 => *c == b'_',
        _ => c.is_ascii_digit(),
    })
}

/// The names from the transfer's first to its last clip, in order. A first file that is not a
/// clip counts from its event folder's time (none: from the start), a last one to OPEN_END.
pub fn range_of(first: Option<&str>, last: Option<&str>) -> Option<(String, String)> {
    let name = |r: &str| r.rsplit('/').next().unwrap_or("").to_string();
    let first = first?;
    let f = name(first);
    if f.is_empty() {
        return None;
    }
    let from = if stamped(&f) { f } else { first.rsplit('/').nth(1).filter(|d| stamped(d)).unwrap_or("").to_string() };
    let l = last.map(name).filter(|l| !l.is_empty()).unwrap_or_else(|| name(first));
    let to = if stamped(&l) { l } else { OPEN_END.to_string() };
    Some(if super::js::js_cmp(&from, &to).is_le() { (from, to) } else { (to, from) })
}

/// interpret(status, nowMs): (transferring, overdue, range)
pub fn interpret(status: Option<&TransferStatus>, now_ms: f64) -> (bool, bool, Option<Range>) {
    let Some(s) = status else { return (false, false, None) };
    let overdue = s.transferring && s.has_transfer && s.give_up_unix.is_some_and(|g| now_ms / 1000.0 > g as f64);
    let mut range = None;
    if s.transferring && s.has_transfer {
        range = range_of(s.first_clip.as_deref(), s.last_clip.as_deref()).map(|(first, last)| Range { first, last });
    }
    (s.transferring, overdue, range)
}

/// inRange(range, name)
pub fn in_range(range: Option<&Range>, name: &str) -> bool {
    let Some(r) = range else { return false };
    !name.is_empty() && super::js::js_cmp(name, &r.first).is_ge() && super::js::js_cmp(name, &r.last).is_le()
}

/// holds(abs) for a clip of a vehicle whose status is `status`: still arriving. Once the
/// transfer is overdue, only while the file changed lately (`changed`: changed_lately, asked
/// only then). An event's own files go by their folder's time.
pub fn holds(status: Option<&TransferStatus>, now_ms: f64, abs: &str, changed: impl FnOnce() -> bool) -> bool {
    let (transferring, overdue, range) = interpret(status, now_ms);
    let name = super::js::basename(abs);
    let name = if stamped(name) { name } else { abs.rsplit('/').nth(1).filter(|d| stamped(d)).unwrap_or(name) };
    if !transferring || !in_range(range.as_ref(), name) {
        return false;
    }
    !overdue || changed()
}

/// Whether one of a file's times is within SETTLE_MS of now, either side: a share's clock can be
/// a little ahead. (One far ahead, as a car's clock can leave it, says nothing.)
pub fn lately(times_ms: &[f64], now_ms: f64) -> bool {
    times_ms.iter().any(|at| (now_ms - at).abs() < SETTLE_MS)
}

/// Whether a file changed lately: by its modification or its status change (a copy keeps the
/// car's modification time), each on its own. false: it cannot be looked at (gone).
pub fn changed_lately(abs: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::metadata(abs) else { return false };
    lately(&[crate::scanner::ms_of(m.mtime(), m.mtime_nsec()), crate::scanner::ms_of(m.ctime(), m.ctime_nsec())], crate::scanner::now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn transferring(start: u64) -> Value {
        json!({ "schema": 1, "state": "transferring", "transfer": { "started_unix": start, "files": 42, "bytes": 1.2e9,
            "first_clip": "SentryClips/2026-11-08_13-05-00/2026-11-08_13-00-00-front.mp4",
            "last_clip": "RecentClips/2026-11-08/2026-11-08_13-30-00-back.mp4",
            "expected_finish_unix": start + 600, "give_up_unix": start + 1500 } })
    }

    // test/sentryUsb.test.js 'status: the transferring range by clip name, overdue past give_up_unix'
    #[test]
    fn range_by_clip_name() {
        let start = 1_794_144_660u64; // Date.UTC(2026, 10, 8, 13, 31) / 1000
        let s = TransferStatus::parse(&transferring(start)).unwrap();
        let (t, overdue, range) = interpret(Some(&s), (start + 60) as f64 * 1000.0);
        assert!(t && !overdue);
        assert_eq!(range, Some(Range { first: "2026-11-08_13-00-00-front.mp4".into(), last: "2026-11-08_13-30-00-back.mp4".into() }));
        assert!(in_range(range.as_ref(), "2026-11-08_13-15-00-left_repeater.mp4"));
        assert!(in_range(range.as_ref(), "2026-11-08_13-30-00-back.mp4") && !in_range(range.as_ref(), "2026-11-08_13-30-00-front.mp4"));
        assert!(!in_range(range.as_ref(), "2026-11-08_12-59-00-front.mp4"));
        assert!(interpret(Some(&s), (start + 1501) as f64 * 1000.0).1);
        let holds = |s: Option<&TransferStatus>, now: f64, abs: &str| holds(s, now, abs, || panic!("a live transfer's clips are not looked at"));
        assert!(holds(Some(&s), 0.0, "/share/RecentClips/2026-11-08/2026-11-08_13-10-00-front.mp4"));
        assert!(!holds(Some(&s), 0.0, "/share/RecentClips/2026-11-08/2026-11-08_12-10-00-front.mp4"));
        let idle = TransferStatus::parse(&json!({ "schema": 1, "state": "idle" })).unwrap();
        assert!(!holds(Some(&idle), 0.0, "/share/RecentClips/2026-11-08/2026-11-08_13-10-00-front.mp4"));
        assert!(!holds(None, 0.0, "/x/2026-11-08_13-10-00-front.mp4"));
        assert_eq!(TransferStatus::parse(&json!({ "schema": 2 })), None);
        assert_eq!(TransferStatus::parse(&json!([])), None);
        let odd = TransferStatus::parse(&json!({ "schema": 1, "state": "transferring", "transfer": { "first_clip": "../../etc/passwd" } })).unwrap();
        assert_eq!(interpret(Some(&odd), 0.0).2, None);
    }

    // a car that drove off mid-transfer, the Pi's last file an event's: every later clip was
    // held, for as long as the status stayed
    #[test]
    fn a_transfer_that_was_given_up_lets_its_clips_go() {
        let start = 1_797_147_900u64;
        let raw = |last: &str| json!({ "schema": 1, "state": "transferring", "transfer": { "started_unix": start, "files": 600,
            "first_clip": "RecentClips/2026-12-12/2026-12-12_00-30-42-back.mp4", "last_clip": last, "give_up_unix": start + 1500 } });
        let later = "/share/RecentClips/2026-12-13/2026-12-13_01-10-00-front.mp4";
        let (live, over) = ((start + 60) as f64 * 1000.0, (start + 1501) as f64 * 1000.0);
        for last in ["event.json", "event.mp4", "thumb.png"] {
            let s = TransferStatus::parse(&raw(&format!("SentryClips/2026-12-12_00-41-01/{last}"))).unwrap();
            // still copying: every clip from the first on, the event's own files too
            assert!(holds(Some(&s), live, later, || false));
            assert!(holds(Some(&s), live, "/share/SentryClips/2026-12-12_00-41-01/thumb.png", || false));
            assert!(!holds(Some(&s), live, "/share/RecentClips/2026-12-12/2026-12-12_00-29-41-front.mp4", || false));
            // given up: only what changed just now
            assert!(!holds(Some(&s), over, later, || false));
            assert!(holds(Some(&s), over, later, || true));
        }
        let at = |d: f64| over + d;
        assert!(!lately(&[at(-SETTLE_MS), at(-SETTLE_MS)], over));
        assert!(lately(&[at(-86_400_000.0), at(-60_000.0)], over), "copied just now, with the car's own time");
        assert!(lately(&[at(5_000.0)], over), "the share's clock a little ahead");
        assert!(!lately(&[at(3.0 * 3_600_000.0)], over), "a time far ahead");
        assert!(lately(&[at(3.0 * 3_600_000.0), at(-5_000.0)], over), "copied just now, the car's clock far ahead");
        let f = std::env::temp_dir().join(format!("sentry-held-{}", std::process::id()));
        std::fs::write(&f, b"x").unwrap();
        assert!(changed_lately(&f.to_string_lossy()));
        std::fs::remove_file(&f).unwrap();
        assert!(!changed_lately(&f.to_string_lossy()));
        // a real last clip ends the range
        let s = TransferStatus::parse(&raw("SentryClips/2026-12-12_00-41-01/2026-12-12_00-40-44-back.mp4")).unwrap();
        assert!(!holds(Some(&s), live, later, || false));
        // no give-up time: a day after it started
        let s = TransferStatus::parse(&json!({ "schema": 1, "state": "transferring", "transfer": { "started_unix": start, "first_clip": "RecentClips/2026-12-12/2026-12-12_00-30-42-back.mp4", "last_clip": "SentryClips/2026-12-12_00-41-01/event.json" } })).unwrap();
        let day = (start + GIVE_UP_S) as f64 * 1000.0;
        assert!(holds(Some(&s), day, later, || false) && !holds(Some(&s), day + 1000.0, later, || false));
        // an event's file first: from its folder's time
        assert_eq!(range_of(Some("SentryClips/2026-12-12_00-41-01/event.json"), Some("SentryClips/2026-12-13_01-00-00/2026-12-13_00-59-00-back.mp4")), Some(("2026-12-12_00-41-01".into(), "2026-12-13_00-59-00-back.mp4".into())));
    }
}
