//! The viewer area on core: `viewer::ctx::Ctx` on core's state (manager.db
//! settings, the hub, the audit log naming who asked, ops' notifications for
//! the archive gaps, the CAN area's keys, the footage area's vehicles and
//! scans); its routes through core's router.

use super::{as_who, body_bytes, current, Server, Who};
use crate::core::{Ctx as CoreCtx, HttpError, Reply};
use crate::inventory::Recording;
use crate::viewer::ctx::{Ctx, Files, VehicleRef};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

pub struct CoreViewer {
    srv: Weak<Server>,
    state: Arc<crate::core::AppState>,
    /// the clips conversions have in hand, and when they were asked for
    in_hand: Mutex<Option<(Instant, HashSet<PathBuf>)>>,
}

/// How long the clips in hand are taken from the last answer: finding them goes through every
/// clip of the running jobs, and a clip is not replaced until it was encoded and checked.
const IN_HAND_FOR: Duration = Duration::from_secs(2);

impl CoreViewer {
    fn srv(&self) -> Option<Arc<Server>> {
        self.srv.upgrade()
    }
}

impl Ctx for CoreViewer {
    fn data_dir(&self) -> PathBuf {
        self.state.config.data.clone()
    }
    fn app_root(&self) -> PathBuf {
        self.state.config.app_root.clone()
    }
    fn vehicles(&self) -> Vec<VehicleRef> {
        let Some(s) = self.srv() else { return Vec::new() };
        s.app().vehicles.list().into_iter().map(|v| VehicleRef { id: v.id, name: v.name, timezone: v.timezone, root: v.root }).collect()
    }
    fn vehicle(&self, id: &str) -> Option<VehicleRef> {
        let v = self.srv()?.app().vehicle(id)?;
        Some(VehicleRef { id: v.id, name: v.name, timezone: v.timezone, root: v.root })
    }
    fn share_healthy(&self, id: &str) -> bool {
        self.srv().is_none_or(|s| s.app().vehicles.share(id).is_none_or(|sh| sh.is_healthy()))
    }
    fn studio_root(&self, id: &str) -> Option<PathBuf> {
        let s = self.srv()?;
        let app = s.app();
        app.vehicle(id).map(|v| app.studio_root(&v))
    }
    fn files(&self, id: &str) -> Option<Files> {
        let s = self.srv()?;
        let st = s.app().state_of(id).filter(|st| st.scanned)?;
        st.scanned_at?;
        Some(st.file_list.clone())
    }
    fn recordings(&self, id: &str) -> Option<Arc<Vec<Recording>>> {
        self.srv()?.app().state_of(id).filter(|s| s.scanned).map(|s| s.recordings)
    }
    fn scanning(&self, id: &str) -> bool {
        self.srv().is_some_and(|s| s.app().state_of(id).is_some_and(|s| s.scanning))
    }
    fn scan_stamp(&self, id: &str) -> Option<f64> {
        self.srv()?.app().state_of(id).filter(|s| s.scanned).and_then(|s| s.scanned_at)
    }
    fn setting(&self, key: &str) -> Result<Option<Value>, String> {
        self.state.setting(key).map_err(|e| e.to_string())
    }
    fn set_setting(&self, key: &str, value: Value) -> Result<(), String> {
        self.state.set_setting(key, &value).map_err(|e| e.to_string())
    }
    fn announce(&self, topic: &str) {
        self.state.announce(topic);
    }
    fn audit(&self, line: &str) {
        self.state.audit.info(line);
    }
    fn log_error(&self, line: &str) {
        self.state.log.error(line);
    }
    fn busy(&self) -> bool {
        // index.js speedIndexBusy: a conversion runs (the benchmark is not ported)
        self.srv().and_then(|s| s.converter().map(|c| c.running())).unwrap_or(false)
    }
    fn in_hand(&self, root: &Path, rel: &str) -> bool {
        let Some(s) = self.srv() else { return false };
        let Some(conv) = s.converter() else { return false };
        let mut kept = self.in_hand.lock().unwrap();
        if kept.as_ref().is_none_or(|(at, _)| at.elapsed() >= IN_HAND_FOR) {
            *kept = Some((Instant::now(), conv.busy_paths().into_iter().map(PathBuf::from).collect()));
        }
        let Some((_, clips)) = kept.as_ref().filter(|(_, c)| !c.is_empty()) else { return false };
        // (a job names its clips below its own folder: as the car's folder is set, or the real one)
        clips.contains(&root.join(rel)) || std::fs::canonicalize(root).is_ok_and(|r| clips.contains(&r.join(rel)))
    }
    fn refuse_admin(&self, _headers: &axum::http::HeaderMap) -> Option<(u16, String)> {
        // (core refused a watch-only account, or an admin away from home where that is the
        // rule, before the route ran: accounts.js viewerMay, access.js)
        None
    }
    fn watch_only(&self) -> bool {
        // (as the pages show it: an admin away from home counts as watch-only where admin pages are
        // for the home network only; one who cannot be told gets the footage alone)
        let Some(who) = current() else { return true };
        let Some(user) = who.user else { return true };
        !self.state.role_for(&who.client, &user).is_ok_and(|r| r.as_deref() == Some("admin"))
    }
    fn who(&self) -> String {
        current().map(|w| w.by()).unwrap_or_else(|| "someone from ?".into())
    }
    fn extra_roots(&self) -> Vec<PathBuf> {
        self.state.config.extra_roots.iter().map(PathBuf::from).collect()
    }
    fn can_keys(&self, id: &str) -> Vec<String> {
        self.srv().and_then(|s| s.can().map(|c| c.keys_for(id))).unwrap_or_default()
    }
    fn has_can(&self, id: &str) -> Result<Option<crate::viewer::ctx::CanCovers>, String> {
        let Some(s) = self.srv() else { return Ok(None) };
        let (Some(can), Some(v)) = (s.can().cloned(), s.app().vehicle(id)) else { return Ok(None) };
        let t = can.can_test(&super::footage::car_of(s.app(), &v))?;
        Ok(Some(Box::new(move |rels: &mut dyn Iterator<Item = &str>, start: Option<&str>| t.covers(rels, start))))
    }
    fn sentry_usb_pi(&self, id: &str) -> Option<crate::viewer::archive_gap::Pi> {
        // index.js sentryUsbFor: the range Sentry USB is still copying (sentryUsb.now)
        let can = self.srv()?.can().cloned()?;
        let n = can.usb.now(id);
        let (first, last) = n.range.filter(|_| n.transferring)?;
        let stamp = crate::viewer::archive_gap::stamp_sec;
        Some(crate::viewer::archive_gap::Pi { overdue: n.overdue, first_s: stamp(&first).unwrap_or(f64::NAN), last_s: stamp(&last) })
    }
    fn snapshots(&self, id: &str) -> Option<crate::viewer::archive_gap::Snaps> {
        // sentryUsb.snapshots(vid): snapshotInfo of the last status
        let can = self.srv()?.can().cloned()?;
        let st = can.usb.get(id)?;
        let snaps = st.snapshots.as_ref()?;
        let interval = st.snapshot_interval_s.unwrap_or(crate::can::sentry_usb::DEFAULT_INTERVAL_S);
        let gaps = crate::can::sentry_usb::snapshot_gaps(snaps, interval).into_iter().map(|g| (g.from_unix as f64, g.to_unix as f64, g.seconds as f64, g.lost_to_unix.map(|x| x as f64))).collect();
        Some(crate::viewer::archive_gap::Snaps { interval_s: interval as f64, gaps })
    }
    fn car_files(&self, id: &str) -> Option<crate::viewer::archive_gap::CarFilesIn> {
        // sentryUsb.carFiles(vid): the list, the file's time, and when the Pi last archived
        let can = self.srv()?.can().cloned()?;
        let cf = can.usb.car_files(id)?;
        let archived = crate::can::sentry_usb::archived_since(can.usb.get(id).as_ref()).map(|x| x as f64);
        Some(crate::viewer::archive_gap::CarFilesIn { list: cf.list.clone(), error: cf.error.clone(), file_unix: (cf.mtime / 1000.0).floor(), archived_unix: archived })
    }
    fn binned(&self, id: &str) -> Result<Option<Vec<String>>, String> {
        let items = self.state.db.bin_items(Some(id)).map_err(|e| e.to_string())?;
        Ok(Some(items.into_iter().flat_map(|b| b.files.as_array().cloned().unwrap_or_default()).filter_map(|f| f["rel"].as_str().map(String::from)).collect()))
    }
    fn deleted_clips(&self, id: &str) -> Result<Option<Vec<String>>, String> {
        let Some(s) = self.srv() else { return Ok(None) };
        Ok(Some(crate::footage::deleted_clips::list(s.app().core.db(), id, crate::footage::js::now()).map_err(|e| e.to_string())?))
    }
    fn encoded(&self, id: &str) -> HashSet<String> {
        let Some(s) = self.srv() else { return HashSet::new() };
        s.app().state_of(id).map(|st| st.codecs.iter().filter(|(_, c)| matches!(c, Some("h265") | Some("av1"))).map(|(r, _)| r.to_string()).collect()).unwrap_or_default()
    }
    fn open_notes(&self, id: &str, kind: &str) -> Result<Vec<String>, String> {
        let Some(ops) = self.srv().and_then(|s| s.ops().cloned()) else { return Ok(Vec::new()) };
        let list = ops.notes.list(true, Some(id)).map_err(|e| e.to_string())?;
        Ok(list.into_iter().filter(|n| n["kind"].as_str() == Some(kind)).filter_map(|n| n["dedupeKey"].as_str().map(String::from)).collect())
    }
    fn raise_note(&self, note: &Value) -> Result<bool, String> {
        let Some(ops) = self.srv().and_then(|s| s.ops().cloned()) else { return Ok(false) };
        let s = |k: &str| note.get(k).and_then(Value::as_str).map(String::from);
        let n = crate::ops::store::Note {
            kind: s("kind").unwrap_or_default(),
            level: s("level").unwrap_or_else(|| "warning".into()),
            vehicle_id: s("vehicleId"),
            title: s("title").unwrap_or_default(),
            message: s("message"),
            dedupe_key: s("dedupeKey"),
        };
        Ok(ops.notes.raise(&n).map_err(|e| e.to_string())?.is_some())
    }
    fn resolve_note(&self, dedupe_key: &str) -> Result<(), String> {
        match self.srv().and_then(|s| s.ops().cloned()) {
            Some(ops) => ops.notes.resolve(dedupe_key).map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }
    fn ffmpeg(&self) -> String {
        self.state.config.ffmpeg.clone()
    }
    fn ffprobe(&self) -> Option<String> {
        Some(self.state.config.ffprobe.clone())
    }
}

pub fn make(srv: &Arc<Server>) -> Arc<crate::viewer::Viewer> {
    crate::viewer::Viewer::start(Arc::new(CoreViewer { srv: Arc::downgrade(srv), state: srv.state.clone(), in_hand: Mutex::new(None) }))
}

/// A viewer route for core's router.
pub fn answer(srv: &Arc<Server>, c: &mut CoreCtx) -> Result<Reply, HttpError> {
    if c.path == "/api/studio/trashFolder" {
        return trash_folder(srv, c);
    }
    let Some(viewer) = srv.viewer().cloned() else { return Err(HttpError::not_found()) };
    let body = body_bytes(c);
    let req = crate::viewer::routes::Req { method: &c.method, path: &c.path, query: &c.query, headers: &c.headers, body: &body };
    match as_who(Who::of(c), || viewer.route(&req)) {
        Some(res) => super::raw(res, c),
        None => Err(HttpError::not_found()),
    }
}

/// /api/scrub (answered by hand, after core's checks).
pub fn scrub(srv: &Arc<Server>, c: &CoreCtx) -> crate::core::http::Res {
    let Some(viewer) = srv.viewer().cloned() else { return crate::core::http::error_json(404, "Not found", None, "") };
    let req = crate::viewer::routes::Req { method: &c.method, path: "/api/scrub", query: &c.query, headers: &c.headers, body: &[] };
    as_who(Who::of(c), || viewer.route(&req)).unwrap_or_else(|| crate::core::http::error_json(404, "Not found", None, ""))
}

/// POST /api/studio/trashFolder (index.js): Studio's "delete folder" (the trash icon on an
/// event) moves the recordings in that folder to the Recycle Bin, through the footage area,
/// in Node's order: the path confined to `allowed` (the vehicles' folders and the output
/// folders, the deny list, never the bin), the vehicle it is in, a scan when there is none
/// yet, the recordings in that folder or below, then the bin's own checks (the share
/// writable, protected, in a conversion's hands). `day` in the body keeps it to that day's
/// recordings: the car writes RecentClips flat, every day in one folder (see `to_trash`).
pub fn trash_folder(srv: &Arc<Server>, c: &mut CoreCtx) -> Result<Reply, HttpError> {
    let Some(viewer) = srv.viewer().cloned() else { return Err(HttpError::not_found()) };
    let body = c.body.clone().unwrap_or(Value::Null);
    let guard = crate::viewer::studio::allowed(viewer.ctx.as_ref());
    let real = crate::viewer::studio::confined(&guard, &body).map_err(|(s, m)| HttpError::new(s, m))?;
    let day = wanted_day(&body).map_err(|m| HttpError::new(400, m))?;
    let app = srv.app().clone();
    // vehicleForReal: the share's real folder first, then the one it is named by
    let found = crate::footage::vehicles::vehicle_in(app.vehicles.list(), &real);
    let Some((v, root)) = found else { return Err(HttpError::new(403, "Not inside a vehicle share.")) };
    // (as the footage area's errors reach core)
    let fail = super::footage::http_error;
    if !app.state_of(&v.id).is_some_and(|s| s.scanned) {
        app.scan_now(&v.id, false).map_err(fail)?;
    }
    let rel = real.strip_prefix(&root).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
    let found = app.state_of(&v.id).map_or_else(|| Ok(Vec::new()), |s| to_trash(&s.recordings, &rel, day.as_deref()));
    let ids = match found {
        Ok(ids) if ids.is_empty() => return Ok(Reply::json(serde_json::json!({ "success": false, "error": "Nothing to move to the Recycle Bin in that folder." }))),
        Ok(ids) => ids,
        Err(why) => return Ok(Reply::json(serde_json::json!({ "success": false, "error": why }))),
    };
    // (told also when it failed: one that stopped on the way moved some already)
    let out = crate::footage::bin::trash(&app, &v.id, &ids, "manual");
    srv.state.announce("inventory");
    srv.state.announce("bin");
    let out = out.map_err(fail)?;
    let mut result = out.json();
    let summary = format!("{} moved, {} skipped, {} partial. {} {}",out.moved.len(),out.skipped.len(),out.partial.len(),
        crate::footage::bin::skip_why(&out.skipped),out.partial.iter().map(|p| format!("{} (bin item {})",p["message"],p["itemId"])).collect::<Vec<_>>().join(". "));
    result["summary"] = serde_json::json!(summary.trim());
    result["success"] = serde_json::json!(!out.moved.is_empty() && out.skipped.is_empty() && out.partial.is_empty() && out.stopped.is_none());
    if result["success"] != true { result["error"] = result["summary"].clone(); }
    Ok(Reply::json(result))
}

/// The body's `day`: none when it is left out. Anything else that is not a day is refused,
/// never read as "every day".
fn wanted_day(body: &Value) -> Result<Option<String>, &'static str> {
    match body.get("day") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(d)) if d.len() == 10 && d.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() }) => Ok(Some(d.clone())),
        Some(_) => Err("That is not a day."),
    }
}

/// The recordings a delete of the folder `rel` moves: those in it or below it. With a day,
/// only the ones wholly of that day, so a drive that runs past midnight stays. Without one,
/// a folder that holds RecentClips of several days is refused: the trash icon is one day's,
/// and a page from before the day was sent would move them all.
fn to_trash(recordings: &[Recording], rel: &str, day: Option<&str>) -> Result<Vec<String>, &'static str> {
    let below = format!("{rel}/");
    let inside: Vec<&Recording> = recordings.iter().filter(|x| x.folder == rel || x.folder.starts_with(&below)).collect();
    let Some(day) = day else {
        // (a folder inside RecentClips is one day's own)
        let in_recent = rel.rsplit('/').skip(1).any(|p| p.eq_ignore_ascii_case("RecentClips"));
        let days: HashSet<&str> = inside.iter().filter(|x| x.typ == "RecentClips").flat_map(|x| [x.day.as_str(), x.last_day.as_str()]).collect();
        if !in_recent && days.len() > 1 {
            return Err("That folder holds RecentClips of more than one day. Reload the page and delete the day again.");
        }
        return Ok(inside.iter().map(|x| x.id.clone()).collect());
    };
    let of_day: Vec<String> = inside.iter().filter(|x| x.day == day && x.last_day == day).map(|x| x.id.clone()).collect();
    if of_day.is_empty() && inside.iter().any(|x| x.day == day || x.last_day == day) {
        return Err("The only recording of that day runs past midnight into another day. Delete it on the Footage page.");
    }
    Ok(of_day)
}

#[cfg(test)]
mod tests {
    use super::{to_trash, wanted_day};
    use crate::inventory::{build_recordings, Recording};
    use crate::scanner::{FileEntry, FileList};
    use serde_json::json;

    fn recordings(rels: &[&str]) -> Vec<Recording> {
        let files: Vec<FileEntry> = rels
            .iter()
            .map(|rel| {
                let c = crate::footage::classify(rel).unwrap();
                FileEntry { identity: None, rel: (*rel).into(), size: 1, mtime_ms: 0.0, ctime_ms: 0.0, birthtime_ms: 0.0, kind: c.kind, typ: c.typ, day: "2025-03-01".into(), camera: c.camera, event_id: c.event_id }
            })
            .collect();
        build_recordings(&std::sync::Arc::new(FileList::from(files)), "car")
    }

    /// the start of each recording with one of these ids, oldest first
    fn starts(recs: &[Recording], ids: &[String]) -> Vec<String> {
        let mut v: Vec<String> = recs.iter().filter(|r| ids.contains(&r.id)).filter_map(|r| r.start_key.clone()).collect();
        v.sort();
        v
    }

    #[test]
    fn a_day_of_a_flat_recent_clips_takes_only_that_day() {
        let recs = recordings(&[
            "TeslaCam/RecentClips/2025-03-01_08-00-00-front.mp4",
            "TeslaCam/RecentClips/2025-03-01_12-00-00-front.mp4",
            "TeslaCam/RecentClips/2025-03-01_23-59-00-front.mp4",
            "TeslaCam/RecentClips/2025-03-02_00-00-00-front.mp4",
            "TeslaCam/RecentClips/2025-03-02_09-00-00-front.mp4",
            "TeslaCam/SavedClips/2025-03-01_08-05-00/2025-03-01_08-00-00-front.mp4",
        ]);
        let flat = "TeslaCam/RecentClips";
        let one = to_trash(&recs, flat, Some("2025-03-01")).unwrap();
        assert_eq!(starts(&recs, &one), ["2025-03-01_08-00-00", "2025-03-01_12-00-00"], "not the drive past midnight, the next day or the event");
        let two = to_trash(&recs, flat, Some("2025-03-02")).unwrap();
        assert_eq!(starts(&recs, &two), ["2025-03-02_09-00-00"]);
        assert!(to_trash(&recs, flat, Some("2025-03-05")).unwrap().is_empty());
        // a page that sends no day moves nothing, nor does the folder above
        assert!(to_trash(&recs, flat, None).is_err());
        assert!(to_trash(&recs, "TeslaCam", None).is_err());
        // an event's folder needs no day
        assert_eq!(to_trash(&recs, "TeslaCam/SavedClips/2025-03-01_08-05-00", None).unwrap().len(), 1);
    }

    #[test]
    fn a_folder_of_one_day_works_without_the_day() {
        let recs = recordings(&["TeslaCam/RecentClips/2025-03-01/2025-03-01_08-00-00-front.mp4", "TeslaCam/RecentClips/2025-03-02/2025-03-02_08-00-00-front.mp4"]);
        let ids = to_trash(&recs, "TeslaCam/RecentClips/2025-03-01", None).unwrap();
        assert_eq!(starts(&recs, &ids), ["2025-03-01_08-00-00"]);
        let one_day = recordings(&["TeslaCam/RecentClips/2025-03-01_08-00-00-front.mp4"]);
        assert_eq!(to_trash(&one_day, "TeslaCam/RecentClips", None).unwrap().len(), 1);
    }

    #[test]
    fn a_day_with_only_a_drive_past_midnight_says_so() {
        let recs = recordings(&["TeslaCam/RecentClips/2025-03-01_23-59-00-front.mp4", "TeslaCam/RecentClips/2025-03-02_00-00-00-front.mp4"]);
        assert!(to_trash(&recs, "TeslaCam/RecentClips", Some("2025-03-01")).unwrap_err().contains("past midnight"));
    }

    #[test]
    fn a_day_that_is_none_is_refused_not_ignored() {
        assert_eq!(wanted_day(&json!({ "path": "/x" })), Ok(None));
        assert_eq!(wanted_day(&json!({ "day": null })), Ok(None));
        assert_eq!(wanted_day(&json!({ "day": "2025-03-01" })), Ok(Some("2025-03-01".into())));
        for bad in [json!("Unknown"), json!(""), json!("2025/03/01"), json!(5)] {
            assert!(wanted_day(&json!({ "day": bad })).is_err());
        }
    }
}
