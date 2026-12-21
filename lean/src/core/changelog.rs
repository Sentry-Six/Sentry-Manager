//! What's new: the changelog the image carries (APP_ROOT/changelog.json, the
//! repository's changelog.json, which tools/changelog/changelog.js checks) for
//! any signed-in account, read-only, and the newest build each account has
//! seen, kept in its account record as other per-account settings are.
//!
//!   GET  /api/changelog       { current, seen, unseen: [N...], builds: [{ build, date, title, changes }] }
//!   POST /api/changelog/seen  { build: N } → { seen }
//!
//! The waiting entry (`"build": "next"`) is this build's when this build is
//! newer than every numbered entry (the Image workflow gives the run's number
//! to BUILD_INFO.json); on a copy built from source it is shown as waiting
//! (`build: null, next: true`), and on an older build it is left out.

use super::http::{Ctx, HttpError, Reply};
use serde_json::{json, Map, Value};
use std::path::Path;

/// The most the file may be (it is a few dozen KB).
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const TYPES: [&str; 4] = ["new", "improved", "fixed", "security"];

fn read(root: &Path) -> Vec<Value> {
    let file = root.join("changelog.json");
    if std::fs::metadata(&file).map(|m| m.len() > MAX_BYTES).unwrap_or(true) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(&file) else { return Vec::new() };
    parse(&text)
}

/// The entries of a changelog.json's text, as written; empty when it is not one.
fn parse(text: &str) -> Vec<Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(mut v) => match v.get_mut("builds").map(Value::take) {
            Some(Value::Array(a)) => a,
            _ => Vec::new(),
        },
        Err(_) => Vec::new(),
    }
}

/// One entry as the pages get it: only its build, date, title and the changes of a known type.
fn entry(e: &Value, build: Value, date: Value) -> Option<Value> {
    let title = e.get("title")?.as_str()?;
    let changes: Vec<Value> = e
        .get("changes")?
        .as_array()?
        .iter()
        .filter_map(|c| {
            let t = c.get("type")?.as_str().filter(|t| TYPES.contains(t))?;
            Some(json!({ "type": t, "text": c.get("text")?.as_str()? }))
        })
        .collect();
    let mut m = Map::new();
    m.insert("build".into(), build);
    m.insert("date".into(), date);
    m.insert("title".into(), json!(title));
    m.insert("changes".into(), Value::Array(changes));
    Some(Value::Object(m))
}

/// The entries, newest first, with the waiting one given this build's number when it is this build's.
pub fn builds(root: &Path, current: Option<u64>, built_at: Option<&str>) -> Vec<Value> {
    numbered(read(root), current, built_at)
}

/// What a newer build brings, from that build's changelog.json (the update check reads it at
/// the build's commit): its entries newer than `mine` up to `latest`, newest first; only
/// `latest`'s own when this build's number is not known.
pub fn coming(text: &str, mine: Option<u64>, latest: u64, created: Option<&str>) -> Vec<Value> {
    if text.len() as u64 > MAX_BYTES {
        return Vec::new();
    }
    numbered(parse(text), Some(latest), created)
        .into_iter()
        .filter(|b| b["build"].as_u64().is_some_and(|n| n <= latest && mine.map_or(n == latest, |m| n > m)))
        .collect()
}

fn numbered(raw: Vec<Value>, current: Option<u64>, built_at: Option<&str>) -> Vec<Value> {
    let newest = raw.iter().filter_map(|e| e.get("build").and_then(Value::as_u64)).max().unwrap_or(0);
    let mut out = Vec::new();
    for e in &raw {
        let b = e.get("build");
        if let Some(n) = b.and_then(Value::as_u64).filter(|n| *n > 0) {
            let date = e.get("date").and_then(Value::as_str).map_or(Value::Null, |d| json!(d));
            out.extend(entry(e, json!(n), date));
        } else if b.and_then(Value::as_str) == Some("next") {
            match current {
                Some(n) if n > newest => {
                    let day = built_at.filter(|d| d.len() >= 10 && d.is_char_boundary(10)).map_or(Value::Null, |d| json!(&d[..10]));
                    out.extend(entry(e, json!(n), day));
                }
                Some(_) => {}
                None => out.extend(entry(e, Value::Null, Value::Null).map(|mut v| {
                    v["next"] = json!(true);
                    v
                })),
            }
        }
    }
    out
}

/// The builds a page shows by itself: those newer than the last one seen; before the first, this build's.
pub fn unseen(builds: &[Value], current: Option<u64>, seen: Option<u64>) -> Vec<u64> {
    let numbered = builds.iter().filter_map(|b| b["build"].as_u64());
    match (seen.filter(|s| current.is_none_or(|n| *s <= n)), current) {
        (Some(s), _) => numbered.filter(|n| *n > s && current.is_none_or(|c| *n <= c)).collect(),
        (None, Some(c)) => numbered.filter(|n| *n == c).collect(),
        (None, None) => Vec::new(),
    }
}

fn this_build(c: &Ctx) -> (Option<u64>, Option<String>) {
    let info = crate::ops::build::read_build_info(&c.state.config.app_root);
    (info["build"].as_u64(), info["builtAt"].as_str().map(String::from))
}

/// GET /api/changelog
pub fn get(c: &mut Ctx) -> Result<Reply, HttpError> {
    let (current, built_at) = this_build(c);
    let list = builds(&c.state.config.app_root, current, built_at.as_deref());
    let seen = c.state.accounts.changelog_seen(c.user())?.filter(|s| current.is_none_or(|n| *s <= n));
    let new = unseen(&list, current, seen);
    Ok(Reply::json(json!({ "current": current, "seen": seen, "unseen": new, "builds": list })))
}

/// POST /api/changelog/seen { build }
pub fn seen(c: &mut Ctx) -> Result<Reply, HttpError> {
    let (current, built_at) = this_build(c);
    let newest = builds(&c.state.config.app_root, current, built_at.as_deref()).iter().filter_map(|b| b["build"].as_u64()).chain(current).max();
    let n = c.field("build").and_then(Value::as_u64).filter(|n| *n > 0);
    let Some(n) = n.filter(|n| newest.is_some_and(|m| *n <= m)) else { return Err(HttpError::new(400, "Say which build was seen.")) };
    let seen = c.state.accounts.set_changelog_seen(c.user(), n, current)?;
    Ok(Reply::json(json!({ "seen": seen })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lean-changelog-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("changelog.json"), text).unwrap();
        dir
    }

    const DOC: &str = r#"{ "builds": [
        { "build": "next", "title": "Waiting", "changes": [{ "type": "new", "text": "A" }, { "type": "odd", "text": "dropped" }] },
        { "build": 12, "date": "2026-01-02", "commit": "x", "title": "Twelve", "changes": [{ "type": "fixed", "text": "B" }] },
        { "build": 10, "date": "2026-01-01", "title": "Ten", "changes": [{ "type": "security", "text": "C" }] }
    ] }"#;

    #[test]
    fn the_waiting_entry_is_this_builds_only_when_it_is_newer() {
        let dir = root("next", DOC);
        let b = builds(&dir, Some(13), Some("2026-01-03T04:05:06Z"));
        assert_eq!(b[0], json!({ "build": 13, "date": "2026-01-03", "title": "Waiting", "changes": [{ "type": "new", "text": "A" }] }));
        assert_eq!(b[1], json!({ "build": 12, "date": "2026-01-02", "title": "Twelve", "changes": [{ "type": "fixed", "text": "B" }] }), "no commit");
        assert_eq!(b.len(), 3);
        assert_eq!(builds(&dir, Some(12), None).len(), 2, "an older build leaves the waiting entry out");
        let source = builds(&dir, None, None);
        assert_eq!(source[0]["build"], Value::Null);
        assert_eq!(source[0]["next"], json!(true));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_or_damaged_file_is_an_empty_list() {
        let dir = root("bad", "{ not json");
        assert!(builds(&dir, Some(1), None).is_empty());
        std::fs::remove_file(dir.join("changelog.json")).unwrap();
        assert!(builds(&dir, Some(1), None).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unseen_is_what_came_since_the_last_look() {
        let dir = root("unseen", DOC);
        let b = builds(&dir, Some(13), None);
        assert_eq!(unseen(&b, Some(13), Some(10)), vec![13, 12]);
        assert_eq!(unseen(&b, Some(13), Some(13)), Vec::<u64>::new());
        assert_eq!(unseen(&b, Some(13), None), vec![13], "before the first look: this build's changes only");
        assert_eq!(unseen(&b, Some(12), Some(10)), vec![12], "never a build newer than this one");
        assert_eq!(unseen(&b, None, None), Vec::<u64>::new());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_repositorys_changelog_reads() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let b = builds(&repo, Some(1_000_000), Some("2030-01-01T00:00:00Z"));
        assert!(b.len() > 10, "the repository's changelog.json has its builds");
        assert!(b.iter().all(|e| !e["changes"].as_array().unwrap().is_empty()));
    }
}
