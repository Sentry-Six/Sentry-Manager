//! Starred moments (index.js /api/stars): a moment marked with a note, kept
//! in the `stars` setting for every interface. An admin's star also protects
//! its recording, so policies and "Delete through this date" leave it alone;
//! an admin removing the last star of such a recording unprotects it (a star
//! removed before the others of its recording hands its files to one of them). A clip
//! can be in more than one recording (a RecentClips drive and the Sentry or
//! Saved event that copied it), so a star protects every one holding it.

use super::ctx::{Caller, Fail, Res};
use super::js;
use super::inventory::Recording;
use super::mdb::DbResult;
use crate::app::App;
use serde_json::{json, Value};

pub const MAX_STARS: usize = 2000;

/// The stars (an error when manager.db could not read them: never written over then).
fn star_list(app: &App) -> DbResult<Vec<Value>> {
    Ok(match app.core.db().get("stars")? {
        Some(Value::Array(a)) => a,
        _ => Vec::new(),
    })
}

fn save(app: &App, list: &[Value]) -> DbResult<()> {
    app.core.db().set("stars", &Value::Array(list.to_vec()))
}

/// cleanNote: control characters as spaces, trimmed, at most 200 characters.
pub fn clean_note(n: Option<&Value>) -> String {
    let s: String = js::string_or(n, "").chars().map(|c| if (c as u32) < 0x20 { ' ' } else { c }).collect();
    js::slice16(js::trim(&s), 200)
}

/// "YYYY-MM-DD_HH-MM-SS"
pub fn is_clip_key(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 19 && b.iter().enumerate().all(|(i, c)| match i {
        4 | 7 | 13 | 16 => *c == b'-',
        10 => *c == b'_',
        _ => c.is_ascii_digit(),
    })
}

/// whether one of the recording's clip files is the clip (its name starts with the key)
fn holds_clip(r: &Recording, clip: &str) -> bool {
    !clip.is_empty() && r.clip_rels().any(|rel| super::inventory::basename(rel).starts_with(clip))
}

/// The protected recordings of a vehicle that no star marks: protected by hand, or by a star that
/// was lost. Which of the two cannot be told, so the owner decides (Footage, "Protected, no star").
pub fn without_a_star<'a>(app: &App, vid: &str, list: Vec<&'a Recording>) -> DbResult<Vec<&'a Recording>> {
    let clips: std::collections::HashSet<String> =
        star_list(app)?.iter().filter(|x| x.get("vehicle").map(js::string).as_deref() == Some(vid)).filter_map(|x| x.get("clip").and_then(Value::as_str).map(String::from)).collect();
    let starred = |r: &Recording| r.clip_rels().any(|rel| super::inventory::basename(rel).get(..19).is_some_and(|key| clips.contains(key)));
    Ok(list.into_iter().filter(|r| r.protected && !starred(r)).collect())
}

/// every recording holding the clip: a RecentClips drive and an event can both have it
fn recordings_of_clip(app: &App, vid: &str, clip: &str) -> Vec<Recording> {
    app.state_of(vid).map(|s| s.recordings.iter().filter(|r| holds_clip(r, clip)).cloned().collect()).unwrap_or_default()
}

/// the recordings a star protected: `protects`, and `alsoProtects` when the clip was in more than one
fn protected_ids(star: &Value) -> Vec<String> {
    let mut ids: Vec<String> = star.get("protects").and_then(Value::as_str).map(String::from).into_iter().collect();
    ids.extend(star.get("alsoProtects").and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(String::from)));
    ids
}

/// The files a star protected, kept beside the recordings' ids: a loose recording's id changes
/// when its session's first clip does (a rotating share, a clip arriving in a gap), the
/// files it protected do not. Kept in the setting only, never in an answer.
const FILES: &str = "protectsFiles";

fn protected_files(star: &Value) -> Vec<String> {
    star.get(FILES).and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

/// A star as answered: without the files it protected.
fn shown(star: &Value) -> Value {
    let mut out = star.clone();
    if let Some(o) = out.as_object_mut() {
        o.remove(FILES);
    }
    out
}

fn set_protected_ids(star: &mut Value, ids: &[String]) {
    let Some(o) = star.as_object_mut() else { return };
    o.remove("protects");
    o.remove("alsoProtects");
    if let Some((first, more)) = ids.split_first() {
        o.insert("protects".into(), json!(first));
        if !more.is_empty() {
            o.insert("alsoProtects".into(), json!(more));
        }
    }
}

/// Protect pressed on recordings: no star owns their protection any more, so
/// removing a star later leaves what the admin protected by hand.
pub fn protected_by_hand(app: &App, vid: &str, rec_ids: &[String]) -> DbResult<()> {
    let _edit = crate::setting_edit();
    let mut list = star_list(app)?;
    let by_hand: std::collections::HashSet<String> = app
        .state_of(vid)
        .map(|s| s.recordings.iter().filter(|r| rec_ids.contains(&r.id)).flat_map(|r| r.files().map(|(f, _)| f.to_string())).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .collect();
    let mut changed = false;
    for x in list.iter_mut().filter(|x| x.get("vehicle").map(js::string).as_deref() == Some(vid)) {
        let ids = protected_ids(x);
        let left: Vec<String> = ids.iter().filter(|i| !rec_ids.contains(i)).cloned().collect();
        if left.len() != ids.len() {
            set_protected_ids(x, &left);
            changed = true;
        }
        let files = protected_files(x);
        let kept: Vec<String> = files.iter().filter(|f| !by_hand.contains(*f)).cloned().collect();
        if kept.len() != files.len() {
            if let Some(o) = x.as_object_mut() {
                o.insert(FILES.into(), json!(kept));
            }
            changed = true;
        }
    }
    if changed {
        save(app, &list)?;
    }
    Ok(())
}

fn iso_now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// GET /api/stars?vehicle=
pub fn list(app: &App, vehicle: Option<&str>) -> Res<Value> {
    let known: Vec<String> = app.vehicles.try_list()?.into_iter().map(|v| v.id).collect();
    let mut stars: Vec<Value> = star_list(app)?
        .into_iter()
        .filter(|x| {
            let v = x.get("vehicle").and_then(Value::as_str).unwrap_or("");
            known.iter().any(|k| k == v) && vehicle.map_or(true, |w| w == v)
        })
        .map(|x| shown(&x))
        .collect();
    let clip = |x: &Value| x.get("clip").map(js::string).unwrap_or_else(|| "undefined".into());
    let second = |x: &Value| js::number(x.get("second"));
    stars.sort_by(|a, b| clip(b).cmp(&clip(a)).then(second(b).partial_cmp(&second(a)).unwrap_or(std::cmp::Ordering::Equal)));
    Ok(json!({ "stars": stars }))
}

/// POST /api/stars
pub fn add(app: &App, who: &Caller, body: &Value) -> Res<Value> {
    let vid = if js::truthy(body.get("vehicle")) { js::string(&body["vehicle"]) } else { String::new() };
    let v = app.vehicles.try_get(&vid)?.ok_or_else(|| Fail::new(404, "No such vehicle."))?;
    let clip = if js::truthy(body.get("clip")) { js::string(&body["clip"]) } else { String::new() };
    let second = js::number(body.get("second")).floor();
    if !is_clip_key(&clip) || !second.is_finite() || !(0.0..=7200.0).contains(&second) {
        return Err(Fail::new(400, "Give the clip and second to star."));
    }
    if star_list(app)?.len() >= MAX_STARS {
        return Err(Fail::new(400, format!("There are {MAX_STARS} starred moments already: remove some first.")));
    }
    let mut star = json!({ "id": super::random_hex(6), "vehicle": v.id, "day": &clip[0..10], "clip": clip, "second": js::num(second), "note": clean_note(body.get("note")), "createdAt": iso_now() });
    // its recording is protected (by an admin's star: a watch-only account changes nothing kept)
    let recs = recordings_of_clip(app, &v.id, &clip);
    let fresh: Vec<&Recording> = recs.iter().filter(|r| !r.protected).collect();
    if who.admin_here && !fresh.is_empty() {
        set_protected_ids(&mut star, &fresh.iter().map(|r| r.id.clone()).collect::<Vec<_>>());
        // (protected before the star is kept: a star never stands for a protection that was not kept)
        let rels: Vec<String> = fresh.iter().flat_map(|r| r.files().map(|(f, _)| f.to_string())).collect();
        star[FILES] = json!(rels);
        super::bin::set_protected(app, &v.id, &rels, true)?;
        app.rebuild(&v.id, None);
        app.core.announce("inventory");
    }
    {
        // (the list as it is now: protecting can wait for the Recycle Bin, and another star may
        // have been saved or removed meanwhile)
        let _edit = crate::setting_edit();
        let mut list = star_list(app)?;
        list.push(star.clone());
        save(app, &list)?;
    }
    let protected = !recs.is_empty() && (fresh.is_empty() || star.get("protects").is_some());
    let mut out = json!({ "star": shown(&star), "protected": protected });
    // (why nothing was protected, so the page never promises a protection that was not made)
    if !protected {
        out["notProtected"] = json!(if recs.is_empty() {
            "its recording is not in the footage list yet"
        } else {
            "only an administrator's star protects a recording"
        });
    }
    Ok(out)
}

fn not_found() -> Fail {
    Fail::new(404, "No such starred moment.")
}

/// PATCH /api/stars/:id
pub fn edit(app: &App, id: &str, body: &Value) -> Res<Value> {
    let _edit = crate::setting_edit();
    let mut list = star_list(app)?;
    let star = list.iter_mut().find(|x| x.get("id").and_then(Value::as_str) == Some(id)).ok_or_else(not_found)?;
    star["note"] = json!(clean_note(body.get("note")));
    let out = shown(star);
    save(app, &list)?;
    Ok(json!({ "star": out }))
}

/// The files a star protected as its recordings have them now: its own list, or for a star from
/// before the files were kept, those of the protected recordings it names.
fn files_kept_by(star: &Value, recordings: &[Recording]) -> Vec<String> {
    if star.get(FILES).is_some() {
        return protected_files(star);
    }
    let ids = protected_ids(star);
    recordings.iter().filter(|r| r.protected && ids.contains(&r.id)).flat_map(|r| r.files().map(|(f, _)| f.to_string())).collect()
}

/// A star is going: of the files it protected (`files`), those of a recording another star of the
/// vehicle marks become that star's, so removing the last one still unprotects them. One that
/// protects files already is taken first (an admin's for sure).
fn hand_over(rest: &mut [Value], vid: &str, files: &[String], recordings: &[Recording]) {
    let mine: std::collections::HashSet<&str> = files.iter().map(String::as_str).collect();
    let here: std::collections::HashSet<&str> = recordings.iter().flat_map(|r| r.files().map(|(f, _)| f)).filter(|f| mine.contains(f)).collect();
    for r in recordings {
        let given: Vec<&str> = r.files().map(|(f, _)| f).filter(|f| mine.contains(f)).collect();
        if given.is_empty() {
            continue;
        }
        let marks = |x: &Value| x.get("vehicle").map(js::string).as_deref() == Some(vid) && x.get("clip").and_then(Value::as_str).is_some_and(|c| holds_clip(r, c));
        let protects = |x: &Value| x.get(FILES).is_some() || !protected_ids(x).is_empty();
        let Some(i) = rest.iter().position(|x| marks(x) && protects(x)).or_else(|| rest.iter().position(marks)) else { continue };
        let mut all = files_kept_by(&rest[i], recordings);
        // (and the same clips under a path that is away now: app.rs follow_protection)
        let names: std::collections::HashSet<&str> = given.iter().map(|f| super::inventory::basename(f)).collect();
        all.extend(files.iter().filter(|f| !here.contains(f.as_str()) && names.contains(super::inventory::basename(f))).cloned());
        all.extend(given.into_iter().map(String::from));
        all.sort();
        all.dedup();
        if let Some(o) = rest[i].as_object_mut() {
            o.insert(FILES.into(), json!(all));
        }
    }
}

/// DELETE /api/stars/:id. `unprotected`: true when a recording lost its protection with the star,
/// so the page can say so.
pub fn remove(app: &App, who: &Caller, id: &str) -> Res<Value> {
    let (star, rest) = {
        let _edit = crate::setting_edit();
        let list = star_list(app)?;
        let star = list.iter().find(|x| x.get("id").and_then(Value::as_str) == Some(id)).cloned().ok_or_else(not_found)?;
        let mut rest: Vec<Value> = list.into_iter().filter(|x| x.get("id").and_then(Value::as_str) != Some(id)).collect();
        let vid = star.get("vehicle").map(js::string).unwrap_or_default();
        if let Some(s) = app.state_of(&vid) {
            hand_over(&mut rest, &vid, &files_kept_by(&star, &s.recordings), &s.recordings);
        }
        // (the star goes first: a failure after it leaves its recording protected, never the other way)
        save(app, &rest)?;
        (star, rest)
    };
    // a recording that only this star protected is no longer kept for it (an admin's
    // doing only, like protecting: a watch-only account changes nothing kept)
    // (only the recordings this star itself protected: never one protected by hand)
    // (the files it protected: a recording re-keyed since, its first clip gone or a clip
    // arriving before it, still goes. Only a star from before the files were kept is matched
    // by the ids it protected: a recording keeping such an id may since have taken in
    // another's files, protected by hand, that are never unprotected for the star)
    let has_files = star.get(FILES).is_some();
    let ids = if has_files { Vec::new() } else { protected_ids(&star) };
    let files = protected_files(&star);
    let mut unprotected = false;
    if (!ids.is_empty() || !files.is_empty()) && who.admin_here {
        let vid = star.get("vehicle").map(js::string).unwrap_or_default();
        let others: Vec<&Value> = rest.iter().filter(|x| x.get("vehicle").map(js::string).as_deref() == Some(vid.as_str())).collect();
        let mine: Vec<&str> = others.iter().filter_map(|x| x.get("clip").and_then(Value::as_str)).collect();
        let recordings: Vec<Recording> = app.state_of(&vid).map(|s| s.recordings.to_vec()).unwrap_or_default();
        // (what another star of the vehicle still keeps stays protected)
        let mut kept: std::collections::HashSet<String> = others.iter().flat_map(|x| protected_files(x)).collect();
        kept.extend(recordings.iter().filter(|r| mine.iter().any(|c| holds_clip(r, c))).flat_map(|r| r.files().map(|(f, _)| f.to_string())));
        let mut rels: Vec<String> = files;
        rels.extend(recordings.iter().filter(|r| ids.contains(&r.id) && r.protected).flat_map(|r| r.files().map(|(f, _)| f.to_string())));
        rels.retain(|r| !kept.contains(r));
        rels.sort();
        rels.dedup();
        if !rels.is_empty() {
            super::bin::set_protected(app, &vid, &rels, false)?;
            app.rebuild(&vid, None);
            app.core.announce("inventory");
            // (only one that was protected and is not any more: not one kept by hand, by another
            // star, or by a vehicle on the same share)
            let was: std::collections::HashSet<&str> =
                recordings.iter().filter(|r| r.protected).flat_map(|r| r.files().map(|(f, _)| f)).filter(|f| rels.binary_search_by(|x| x.as_str().cmp(f)).is_ok()).collect();
            unprotected = app.state_of(&vid).is_some_and(|s| s.recordings.iter().any(|r| !r.protected && r.files().any(|(f, _)| was.contains(f))));
        }
    }
    let mut out = json!({ "ok": true });
    if unprotected {
        out["unprotected"] = json!(true);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_and_keys() {
        assert_eq!(clean_note(Some(&json!("  a\tb\n "))), "a b");
        assert_eq!(clean_note(None), "");
        assert_eq!(clean_note(Some(&json!(12))), "12");
        assert!(is_clip_key("2025-03-01_08-00-00") && !is_clip_key("2025-03-01 08-00-00"));
    }

    #[test]
    fn stars_that_cannot_be_read_are_never_written_over_and_answer_500() {
        let f = crate::footage::testing::on_core("stars");
        let who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let first = add(&f.app, &who, &json!({ "vehicle": "car", "clip": "2020-01-01_08-00-00", "second": 3 })).unwrap();
        let id = first["star"]["id"].as_str().unwrap().to_string();
        let before = f.kept("stars");
        f.db.fail_setting_reads("stars");
        assert_eq!(add(&f.app, &who, &json!({ "vehicle": "car", "clip": "2020-01-01_09-00-00", "second": 1 })).unwrap_err().status, 0);
        assert_eq!(edit(&f.app, &id, &json!({ "note": "new" })).unwrap_err().status, 0, "not \"no such starred moment\"");
        assert_eq!(remove(&f.app, &who, &id).unwrap_err().status, 0);
        assert_eq!(list(&f.app, None).unwrap_err().status, 0, "not an empty list");
        assert_eq!(f.kept("stars"), before);
    }

    #[test]
    fn protected_recordings_without_a_star_are_told_apart() {
        let f = crate::footage::testing::on_core("stars-none");
        let dir = f.dir.join("footage/car/RecentClips");
        std::fs::create_dir_all(&dir).unwrap();
        for c in ["2025-03-01_08-00-00", "2025-03-01_10-00-00", "2025-03-01_12-00-00"] {
            std::fs::write(dir.join(format!("{c}-front.mp4")), b"x").unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let who = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        add(&f.app, &who, &json!({ "vehicle": "car", "clip": "2025-03-01_08-00-00", "second": 3 })).unwrap();
        super::super::bin::set_protected(&f.app, "car", &["RecentClips/2025-03-01_10-00-00-front.mp4".to_string()], true).unwrap();
        f.app.rebuild("car", None);
        let recs = f.app.state_of("car").unwrap().recordings.clone();
        let found = without_a_star(&f.app, "car", recs.iter().collect()).unwrap();
        assert_eq!(found.iter().map(|r| r.start_key.as_deref().unwrap()).collect::<Vec<_>>(), ["2025-03-01_10-00-00"]);
        f.db.fail_setting_reads("stars");
        assert!(without_a_star(&f.app, "car", recs.iter().collect()).is_err(), "not every one of them");
    }

    fn protected_of(f: &crate::footage::testing::OnCore) -> Vec<(String, bool)> {
        let mut v: Vec<(String, bool)> = f.app.state_of("car").unwrap().recordings.iter().map(|r| (r.typ.to_string(), r.protected)).collect();
        v.sort();
        v
    }

    #[test]
    fn a_star_protects_every_recording_of_its_clip_and_only_an_admin_unprotects() {
        let f = crate::footage::testing::on_core("stars-both");
        let car = f.dir.join("footage/car");
        for rel in ["RecentClips/2025-03-01_07-59-00-front.mp4", "RecentClips/2025-03-01_08-00-00-front.mp4", "SentryClips/2025-03-01_08-09-00/2025-03-01_08-00-00-front.mp4", "SentryClips/2025-03-01_08-09-00/2025-03-01_08-01-00-front.mp4"] {
            std::fs::create_dir_all(car.join(rel).parent().unwrap()).unwrap();
            std::fs::write(car.join(rel), b"x").unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        assert_eq!(f.app.state_of("car").unwrap().recordings.len(), 2);
        let admin = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let viewer = Caller { user: Some("v".into()), client: "127.0.0.1".into(), admin_here: false, confirmed: false };
        let star = add(&f.app, &admin, &json!({ "vehicle": "car", "clip": "2025-03-01_08-00-00", "second": 3 })).unwrap();
        assert_eq!(star["protected"], json!(true));
        assert!(protected_of(&f).iter().all(|x| x.1), "the drive and the event both protected: {:?}", protected_of(&f));
        let id = star["star"]["id"].as_str().unwrap().to_string();
        // a watch-only account removes the star but not the protection
        assert_eq!(remove(&f.app, &viewer, &id).unwrap(), json!({ "ok": true }));
        assert!(protected_of(&f).iter().all(|x| x.1));

        // an admin's removal unprotects what the star protected
        let f = crate::footage::testing::on_core("stars-admin");
        let car = f.dir.join("footage/car");
        for rel in ["RecentClips/2025-03-01_08-00-00-front.mp4", "SentryClips/2025-03-01_08-09-00/2025-03-01_08-00-00-front.mp4"] {
            std::fs::create_dir_all(car.join(rel).parent().unwrap()).unwrap();
            std::fs::write(car.join(rel), b"x").unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let star = add(&f.app, &admin, &json!({ "vehicle": "car", "clip": "2025-03-01_08-00-00", "second": 3 })).unwrap();
        assert_eq!(remove(&f.app, &admin, star["star"]["id"].as_str().unwrap()).unwrap(), json!({ "ok": true, "unprotected": true }), "the page is told");
        assert!(protected_of(&f).iter().all(|x| !x.1), "{:?}", protected_of(&f));

        // protected by hand after the star: removing the star keeps it protected
        let star = add(&f.app, &admin, &json!({ "vehicle": "car", "clip": "2025-03-01_08-00-00", "second": 3 })).unwrap();
        let recent: Vec<String> = f.app.state_of("car").unwrap().recordings.iter().filter(|r| r.typ == "RecentClips").map(|r| r.id.clone()).collect();
        protected_by_hand(&f.app, "car", &recent).unwrap();
        remove(&f.app, &admin, star["star"]["id"].as_str().unwrap()).unwrap();
        let p = protected_of(&f);
        assert!(p.iter().any(|x| x.0 == "RecentClips" && x.1) && p.iter().any(|x| x.0 != "RecentClips" && !x.1), "{p:?}");
    }

    #[test]
    fn removing_a_star_unprotects_its_recording_after_the_recording_was_re_keyed() {
        let f = crate::footage::testing::on_core("stars-rekey");
        let car = f.dir.join("footage/car");
        let clip = |rel: &str| {
            std::fs::create_dir_all(car.join(rel).parent().unwrap()).unwrap();
            std::fs::write(car.join(rel), b"x").unwrap();
        };
        clip("RecentClips/2025-03-01_08-00-00-front.mp4");
        clip("RecentClips/2025-03-01_08-01-00-front.mp4");
        f.app.scan_now("car", false).unwrap();
        let admin = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let star = add(&f.app, &admin, &json!({ "vehicle": "car", "clip": "2025-03-01_08-01-00", "second": 3 })).unwrap();
        assert!(star["star"].get(FILES).is_none(), "the files are not answered");
        assert!(list(&f.app, None).unwrap()["stars"][0].get(FILES).is_none());
        let before = f.app.state_of("car").unwrap().recordings[0].id.clone();
        // an earlier clip arrives inside the session gap: the session starts earlier, its id changes
        clip("RecentClips/2025-03-01_07-59-00-front.mp4");
        f.app.scan_now("car", false).unwrap();
        let recs = f.app.state_of("car").unwrap().recordings.to_vec();
        assert_eq!(recs.len(), 1);
        assert_ne!(recs[0].id, before);
        assert!(recs[0].protected);
        remove(&f.app, &admin, star["star"]["id"].as_str().unwrap()).unwrap();
        assert!(!f.app.state_of("car").unwrap().recordings[0].protected, "the star's files are no longer protected");
        assert!(f.app.core.db().protected_set("car").unwrap().is_empty());
    }

    #[test]
    fn removing_a_star_leaves_a_recording_protected_by_hand_that_merged_into_its_recording() {
        let f = crate::footage::testing::on_core("stars-merge");
        let car = f.dir.join("footage/car");
        let clip = |rel: &str| {
            std::fs::create_dir_all(car.join(rel).parent().unwrap()).unwrap();
            std::fs::write(car.join(rel), b"x").unwrap();
        };
        clip("RecentClips/2025-03-01_08-00-00-front.mp4");
        clip("RecentClips/2025-03-01_08-03-00-front.mp4");
        f.app.scan_now("car", false).unwrap();
        let admin = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let star = add(&f.app, &admin, &json!({ "vehicle": "car", "clip": "2025-03-01_08-00-00", "second": 3 })).unwrap();
        let recs = f.app.state_of("car").unwrap().recordings.to_vec();
        assert_eq!(recs.len(), 2);
        let later: Vec<String> = recs.iter().filter(|r| !r.protected).map(|r| r.id.clone()).collect();
        let first = recs.iter().find(|r| r.protected).unwrap().id.clone();
        // the later session protected by hand, the way the protect route does it
        protected_by_hand(&f.app, "car", &later).unwrap();
        crate::footage::bin::set_protected(&f.app, "car", &["RecentClips/2025-03-01_08-03-00-front.mp4".to_string()], true).unwrap();
        // a clip in the gap merges them, under the starred session's id
        clip("RecentClips/2025-03-01_08-01-30-front.mp4");
        f.app.scan_now("car", false).unwrap();
        let recs = f.app.state_of("car").unwrap().recordings.to_vec();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].id, first);
        let out = remove(&f.app, &admin, star["star"]["id"].as_str().unwrap()).unwrap();
        assert_eq!(out, json!({ "ok": true }), "the recording is still protected, by hand");
        let p = f.app.core.db().protected_set("car").unwrap();
        assert!(p.contains("RecentClips/2025-03-01_08-03-00-front.mp4"), "kept protected by hand: {p:?}");
        assert!(!p.contains("RecentClips/2025-03-01_08-00-00-front.mp4"), "{p:?}");
    }

    #[test]
    fn the_last_star_of_a_recording_unprotects_it_whichever_went_first() {
        let admin = Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let rels = ["RecentClips/2025-03-01_08-00-00-front.mp4", "RecentClips/2025-03-01_08-01-00-front.mp4", "RecentClips/2025-03-01_08-02-00-front.mp4"];
        for (n, order) in [vec![0, 1], vec![1, 0], vec![0, 1, 2], vec![0, 2, 1], vec![2, 0, 1]].into_iter().enumerate() {
            for by_hand in [false, true] {
                let f = crate::footage::testing::on_core(&format!("stars-order-{n}-{by_hand}"));
                let car = f.dir.join("footage/car");
                std::fs::create_dir_all(car.join("RecentClips")).unwrap();
                for r in rels {
                    std::fs::write(car.join(r), b"x").unwrap();
                }
                f.app.scan_now("car", false).unwrap();
                if by_hand {
                    crate::footage::bin::set_protected(&f.app, "car", &rels.map(String::from), true).unwrap();
                    f.app.rebuild("car", None);
                }
                let ids: Vec<String> = (0..order.len())
                    .map(|i| add(&f.app, &admin, &json!({ "vehicle": "car", "clip": format!("2025-03-01_08-0{i}-00"), "second": 3 })).unwrap()["star"]["id"].as_str().unwrap().to_string())
                    .collect();
                for (done, i) in order.iter().enumerate() {
                    assert!(f.app.state_of("car").unwrap().recordings[0].protected, "{order:?}: a star is left after {done}");
                    let out = remove(&f.app, &admin, &ids[*i]).unwrap();
                    assert_eq!(out["unprotected"] == json!(true), !by_hand && done + 1 == order.len(), "{order:?}, by hand: {by_hand}: only the last star's removal");
                }
                assert_eq!(f.app.core.db().protected_set("car").unwrap().len(), if by_hand { 3 } else { 0 }, "{order:?}, by hand: {by_hand}");
            }
        }
    }

    #[test]
    fn a_star_waiting_for_the_recycle_bin_keeps_what_was_starred_and_removed_meanwhile() {
        let f = crate::footage::testing::on_core("stars-at-once");
        let admin = || Caller { user: Some("admin".into()), client: "127.0.0.1".into(), admin_here: true, confirmed: true };
        let car = f.dir.join("footage/car/RecentClips");
        std::fs::create_dir_all(&car).unwrap();
        std::fs::write(car.join("2025-03-01_08-00-00-front.mp4"), b"x").unwrap();
        f.app.scan_now("car", false).unwrap();
        let star = |clip: &str| json!({ "vehicle": "car", "clip": clip, "second": 3 });
        let id = |v: &Value| v["star"]["id"].as_str().unwrap().to_string();
        let gone = id(&add(&f.app, &admin(), &star("2020-01-01_08-00-00")).unwrap());
        let noted = id(&add(&f.app, &admin(), &star("2020-01-01_09-00-00")).unwrap());
        let lock = f.app.footage.bin_lock("car");
        let held = lock.lock().unwrap();
        let (app, body) = (f.app.clone(), star("2025-03-01_08-00-00"));
        let who = admin();
        let waiting = std::thread::spawn(move || add(&app, &who, &body).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(300));
        let other = id(&add(&f.app, &admin(), &star("2020-01-01_10-00-00")).unwrap());
        remove(&f.app, &admin(), &gone).unwrap();
        edit(&f.app, &noted, &json!({ "note": "kept" })).unwrap();
        drop(held);
        let first = id(&waiting.join().unwrap());
        let stars = list(&f.app, None).unwrap()["stars"].as_array().unwrap().clone();
        let mut have: Vec<&str> = stars.iter().filter_map(|s| s["id"].as_str()).collect();
        have.sort_unstable();
        let mut want = vec![first.as_str(), noted.as_str(), other.as_str()];
        want.sort_unstable();
        assert_eq!(have, want);
        assert_eq!(stars.iter().find(|s| s["id"] == json!(noted)).unwrap()["note"], "kept");
    }

    #[test]
    fn a_star_that_protects_nothing_says_why() {
        let f = crate::footage::testing::on_core("stars");
        let viewer = Caller { user: Some("v".into()), client: "127.0.0.1".into(), admin_here: false, confirmed: true };
        let r = add(&f.app, &viewer, &json!({ "vehicle": "car", "clip": "2020-01-01_08-00-00", "second": 3 })).unwrap();
        assert_eq!(r["protected"], json!(false));
        assert!(r["notProtected"].as_str().is_some_and(|t| !t.is_empty()));
    }
}
