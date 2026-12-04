//! The `keepRecent` config field: shrink only footage older than `days`
//! days, counted on the calendar of `zone`.

use serde_json::Value;

pub const DAYS_MIN: i64 = 1;
pub const DAYS_MAX: i64 = 365;

/// True only for `{"days": int 1..=365, "zone": <IANA name>}` and nothing else.
pub fn valid(v: &Value) -> bool {
    let Some(m) = v.as_object() else { return false };
    m.len() == 2
        && m.get("days").and_then(Value::as_i64).is_some_and(|d| (DAYS_MIN..=DAYS_MAX).contains(&d))
        && m.get("zone").and_then(Value::as_str).is_some_and(crate::footage::tz::valid)
}

/// UTC ms of the local midnight that starts the oldest kept day: "last N days" is today plus the
/// N-1 calendar days before it, counted in `zone`.
pub fn cutoff_ms(days: i64, zone: &str, now_ms: i64) -> i64 {
    let today = crate::footage::tz::day_in_zone(now_ms as f64, zone);
    let n = |a: usize, z: usize| today[a..z].parse::<u32>().unwrap_or(1);
    let first = chrono::NaiveDate::from_ymd_opt(n(0, 4) as i32, n(5, 7), n(8, 10))
        .map(|d| d - chrono::Duration::days(days.max(1) - 1));
    use chrono::Datelike;
    first.map_or(f64::NAN, |d| crate::footage::tz::zoned_to_utc(d.year(), d.month(), d.day(), 0, 0, 0, zone)) as i64
}

pub(super) struct Window<'a> {
    zone: &'a str,
    cutoff: f64,
}

impl<'a> Window<'a> {
    pub fn from_config(config: &'a Value, now: i64) -> Option<Self> {
        let k = config.get("keepRecent").filter(|k| valid(k))?;
        let zone = k["zone"].as_str()?;
        Some(Self { zone, cutoff: cutoff_ms(k["days"].as_i64()?, zone, now) as f64 })
    }

    pub fn protects_stamp(&self, stamp: Option<&str>) -> bool {
        let t = stamp.map_or(f64::NAN, |s| crate::viewer::recording_place::utc_of(s, self.zone));
        t.is_nan() || t >= self.cutoff
    }

    pub fn protects_folder(&self, folder: Option<&str>) -> bool {
        folder.and_then(folder_day).is_none_or(|day| self.protects_stamp(Some(&format!("{day}_00-00-00"))))
    }
}

/// Clips use their individual capture times, including in an event spanning
/// midnight. Sidecars use the event/day. An unknown capture date stays protected.
pub fn is_young(config: &Value, d: &Value, now_ms: i64) -> bool {
    let Some(window) = Window::from_config(config, now_ms) else { return false };
    if d["kind"] == "asset" {
        let folder = d["eventId"].as_str().or_else(|| {
            let (dirs, _) = d["relativePath"].as_str()?.rsplit_once('/')?;
            let mut parts = dirs.split('/');
            if parts.by_ref().any(|p| super::scanner::canonical_group(p).is_some()) { parts.next() }
            else { dirs.split('/').next() }
        });
        window.protects_folder(folder)
    } else { window.protects_stamp(d["timestampKey"].as_str()) }
}

pub(super) fn folder_day(name: &str) -> Option<&str> {
    let day = name.get(..10)?;
    if name.len() != 10 && name.as_bytes().get(10) != Some(&b'_') { return None; }
    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    Some(day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn valid_accepts_days_and_zone() {
        assert!(valid(&json!({ "days": 30, "zone": "America/New_York" })));
        assert!(valid(&json!({ "days": 1, "zone": "UTC" })));
        assert!(valid(&json!({ "days": 365, "zone": "UTC" })));
    }

    #[test]
    fn valid_rejects_bad_shapes() {
        for bad in [
            json!({ "days": 0, "zone": "UTC" }),
            json!({ "days": 366, "zone": "UTC" }),
            json!({ "days": 30 }),
            json!({ "days": 30, "zone": "Mars/Base" }),
            json!({ "days": 30, "zone": "UTC", "x": 1 }),
            json!({ "days": "30", "zone": "UTC" }),
            json!({ "days": 30.5, "zone": "UTC" }),
            json!({ "days": 30, "zone": 5 }),
            json!("UTC"),
            Value::Null,
        ] {
            assert!(!valid(&bad), "{bad}");
        }
    }

    fn ms(y: i32, mo: u32, d: u32, h: u32) -> i64 {
        chrono::NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(h, 0, 0).unwrap().and_utc().timestamp() * 1000
    }

    #[test]
    fn cutoff_is_local_midnight() {
        let now = ms(2026, 11, 21, 15);
        assert_eq!(cutoff_ms(1, "America/New_York", now), ms(2026, 11, 21, 5));
        assert_eq!(cutoff_ms(30, "America/New_York", now), ms(2026, 10, 23, 4));
        // 7 days back from Nov 3 reaches Oct 28 (EDT, UTC-4); 2 days back from Nov 2 is Nov 1 (the change day, midnight still EDT)
        assert_eq!(cutoff_ms(7, "America/New_York", ms(2026, 11, 3, 15)), ms(2026, 10, 28, 4));
        assert_eq!(cutoff_ms(2, "America/New_York", ms(2026, 11, 2, 15)), ms(2026, 11, 1, 4));
        assert_eq!(cutoff_ms(2, "America/New_York", ms(2026, 11, 3, 15)), ms(2026, 11, 2, 5));
    }

    #[test]
    fn folder_scope_sidecars_follow_the_event_or_recent_day_at_the_local_cutoff() {
        let c = json!({"keepRecent":{"days":30,"zone":"America/New_York"}});
        let now = ms(2026, 12, 3, 12); // November 4 is the first protected day.
        for (item, young) in [
            (json!({"eventId":"2026-11-04_00-00-00","relativePath":"SentryClips/2026-11-04_00-00-00/event.json"}), true),
            (json!({"eventId":"2026-11-03_23-59-59","relativePath":"SavedClips/2026-11-03_23-59-59/thumb.png"}), false),
            (json!({"relativePath":"RecentClips/2026-11-04/thumb.png"}), true),
            (json!({"relativePath":"RecentClips/2026-11-03/thumb.png"}), false),
            (json!({"relativePath":"SentryClips/undated/event.json"}), true),
        ] {
            let mut asset = item;
            asset["kind"] = json!("asset");
            assert_eq!(is_young(&c, &asset, now), young, "{asset}");
            assert!(!is_young(&json!({}), &asset, now));
        }
    }
}
