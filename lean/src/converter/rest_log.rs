//! One log line each time a conversion goes to rest or goes on, with its folder, its short id and
//! why; at the start one for each that stays paused; and one per different failure of its resume.
//! Never the same line at every tick: what was said of each job is kept here (the service's
//! `rests`, which automatic conversion uses too).

use super::say;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

#[derive(Default)]
struct Entry {
    /// "The automatic conversion of <folder> (job <short id>)"
    name: String,
    /// the newest revision looked at: an older snapshot delivered late says nothing
    revision: i64,
    /// its pause was said
    resting: bool,
    /// it rests because its share is away: only the return of that ends it
    away: bool,
    /// its interruption is being put right: nothing is said until that has ended
    held: bool,
    /// why it is being paused or resumed (none: by someone)
    pausing: Option<&'static str>,
    resuming: Option<&'static str>,
    /// the codes its resume failed with, said already
    failed: Vec<String>,
}

#[derive(Default)]
pub struct RestLog {
    jobs: Mutex<HashMap<String, Entry>>,
}

/// "job-1b2c3d4e-..." > "1b2c3d4e"
fn short(id: &str) -> String {
    id.strip_prefix("job-").unwrap_or(id).chars().take(8).collect()
}

fn name_of(id: &str, config: &Value) -> String {
    let kind = if config["autoConvert"] == true { "automatic conversion" } else { "conversion" };
    format!("The {kind} of {} (job {})", config["sourceRoot"].as_str().unwrap_or("an unknown folder"), short(id))
}

/// Why a job is at rest (Auto::pause_reason's reasons) in words.
fn rest_words(why: &str, code: Option<&str>) -> String {
    match why {
        "owner" => "someone paused it".into(),
        "window" => "outside its hours".into(),
        "off-peak" => "power is not off-peak now".into(),
        "devices" => "none of its devices is available".into(),
        "vehicle" => "another vehicle comes first on its devices".into(),
        "benchmark" => "a benchmark runs".into(),
        "resume-failed" => format!("it could not be resumed ({}); it is tried again", code.unwrap_or("OPERATION_FAILED")),
        "interrupted" => "it was stopped while a clip was being saved, and needs Resume".into(),
        "recovering" => "it was interrupted and is not put right yet".into(),
        "share" => "the vehicle's share does not answer".into(),
        "folders" => "no write access to some of its folders; it goes on once their permissions are right".into(),
        "auto-off" => "automatic conversion is off for its vehicle, so it needs Resume".into(),
        "unknown" => "reason unknown, the record of the pauses was damaged; it needs Resume".into(),
        _ => "reason unknown".into(),
    }
}

/// Why a job goes on, in words.
fn on_words(why: &str) -> &'static str {
    match why {
        "hours" => "its hours began",
        "off-peak" => "power is off-peak again",
        "devices" => "its devices are back",
        "share" => "the vehicle's share is back",
        "folders" => "its folders can be written in again",
        "auto-off" => "automatic conversion is off for its vehicle, so it ends with the devices it has",
        "none" => "there was no reason on record for it to wait",
        "restart" => "recovered after a restart",
        _ => "someone resumed it",
    }
}

fn say_goes_on(name: &str, why: &str) {
    let line = format!("[CONVERTER] {name} goes on: {}", on_words(why));
    if why == "share" {
        say::info_each("share-back", line);
    } else {
        say::info(line);
    }
}

impl RestLog {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Change a job's entry (made, with its name, when there is none).
    fn with<T>(&self, id: &str, config: &Value, f: impl FnOnce(&mut Entry) -> T) -> T {
        let mut jobs = self.lock();
        let e = jobs.entry(id.to_string()).or_default();
        if e.name.is_empty() && config.is_object() {
            e.name = name_of(id, config);
        }
        f(e)
    }

    /// Why this server pauses the job now, until it is at rest (None: someone does, or not any more).
    pub fn pausing(&self, id: &str, why: Option<&'static str>) {
        // (nothing is kept of an id no job has)
        if why.is_some() || self.lock().contains_key(id) {
            self.with(id, &Value::Null, |e| e.pausing = why);
        }
    }

    /// Why this server resumes the job now (None: not any more).
    pub fn resuming(&self, id: &str, why: Option<&'static str>) {
        self.with(id, &Value::Null, |e| e.resuming = why);
    }

    /// A job as it is now (its snapshot): said when that ends or begins a pause. A share that is
    /// away is said by the service, which knows whether it really was. `reason`: pause_reason's answer.
    pub fn moved(&self, job: &Value, reason: impl FnOnce() -> Option<Value>) {
        let (Some(id), Some(state)) = (job["id"].as_str(), job["state"].as_str()) else { return };
        let revision = job["revision"].as_i64().unwrap_or(0);
        enum What {
            Rests(Option<&'static str>),
            GoesOn(&'static str),
        }
        let (name, what) = {
            let mut jobs = self.lock();
            let e = jobs.entry(id.to_string()).or_default();
            if revision < e.revision {
                return;
            }
            e.revision = revision;
            if e.name.is_empty() {
                e.name = name_of(id, &job["config"]);
            }
            if e.held || state == "paused_network" {
                return;
            }
            e.away = false;
            let what = if state == "paused" {
                if std::mem::replace(&mut e.resting, true) {
                    return;
                }
                // (what went wrong counts before the pause asked for)
                What::Rests(e.pausing.take().filter(|_| !super::jobstore::normalize::truthy(&job["recovery"])))
            } else {
                if !std::mem::take(&mut e.resting) {
                    return;
                }
                e.failed.clear();
                let why = e.resuming.take().unwrap_or("owner");
                if ["completed", "failed", "cancelled"].contains(&state) {
                    return;
                }
                What::GoesOn(why)
            };
            (e.name.clone(), what)
        };
        match what {
            What::Rests(Some(why)) => say::info(format!("[CONVERTER] {name} paused: {}", rest_words(why, None))),
            What::Rests(None) => {
                let r = reason().unwrap_or(Value::Null);
                say::info(format!("[CONVERTER] {name} paused: {}", rest_words(r["why"].as_str().unwrap_or(""), r["code"].as_str())));
            }
            What::GoesOn(why) => say_goes_on(&name, why),
        }
    }

    /// A job that stays paused over a start (`reason`: { why, since, code }).
    pub fn stays(&self, id: &str, config: &Value, reason: &Value) {
        let name = self.with(id, config, |e| {
            if e.held {
                return None;
            }
            e.away = reason["why"] == "share";
            (!std::mem::replace(&mut e.resting, true)).then(|| e.name.clone())
        });
        let Some(name) = name else { return };
        let since = reason["since"].as_i64().filter(|at| *at > 0).and_then(chrono::DateTime::from_timestamp_millis).map(|d| d.format(" since %Y-%m-%d %H:%M UTC").to_string()).unwrap_or_default();
        say::info(format!("[CONVERTER] {name} is still paused{since}: {}", rest_words(reason["why"].as_str().unwrap_or(""), reason["code"].as_str())));
    }

    /// The job's share does not answer. `since`: it was away before the start already.
    pub fn share_away(&self, id: &str, config: &Value, since: Option<i64>) {
        let name = self.with(id, config, |e| {
            (e.held, e.away) = (false, true);
            (!std::mem::replace(&mut e.resting, true)).then(|| e.name.clone())
        });
        let Some(name) = name else { return };
        match since.and_then(chrono::DateTime::from_timestamp_millis) {
            Some(at) => say::info(format!("[CONVERTER] {name} is still paused since {}: {}", at.format("%Y-%m-%d %H:%M UTC"), rest_words("share", None))),
            None => say::info_each("share-away", format!("[CONVERTER] {name} paused: {}", rest_words("share", None))),
        }
    }

    /// The job goes on; nothing is said of one whose pause was not, or that still waits for its
    /// share (its hours began, or someone resumed it, while that is away).
    pub fn goes_on(&self, id: &str, why: &'static str) {
        let name = self.lock().get_mut(id).and_then(|e| {
            (e.pausing, e.resuming) = (None, None);
            e.failed.clear();
            if e.away && why != "share" {
                return None;
            }
            e.away = false;
            std::mem::take(&mut e.resting).then(|| e.name.clone())
        });
        if let Some(name) = name {
            say_goes_on(&name, why);
        }
    }

    /// The job's interruption is being put right.
    pub fn hold(&self, id: &str, config: &Value) {
        self.with(id, config, |e| e.held = true);
    }

    /// hold() is over: the job goes on (None: nothing to say).
    pub fn recovered(&self, id: &str, why: Option<&'static str>) {
        let name = self.with(id, &Value::Null, |e| {
            let held = std::mem::take(&mut e.held);
            if why.is_none() {
                return None;
            }
            e.away = false;
            let rested = std::mem::take(&mut e.resting);
            (held || rested).then(|| e.name.clone())
        });
        if let (Some(name), Some(why)) = (name, why) {
            say_goes_on(&name, why);
        }
    }

    /// hold() is over: the job could not be put right, and waits for someone.
    pub fn not_recovered(&self, id: &str, code: &str) {
        let name = self.with(id, &Value::Null, |e| {
            (e.held, e.resting, e.away) = (false, true, false);
            e.name.clone()
        });
        say::warn(format!("[CONVERTER] {name} was interrupted and could not be put right ({code}); it waits for Resume, Cancel or Discard"));
    }

    /// Its resume failed; said once for each code until it goes on.
    pub fn resume_failed(&self, id: &str, config: &Value, code: &str) {
        let name = self.with(id, config, |e| {
            e.resuming = None;
            if e.failed.iter().any(|c| c == code) {
                return None;
            }
            e.failed.push(code.to_string());
            Some(if e.name.is_empty() { format!("The conversion (job {})", short(id)) } else { e.name.clone() })
        });
        if let Some(name) = name {
            say::warn(format!("[CONVERTER] {name} could not be resumed ({code}); it is tried again"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The lines said of one folder so far.
    fn said(root: &str) -> Vec<String> {
        crate::converter::service::LOGGED.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|l| l.contains(root)).map(|l| l.replace(root, "R").replace("[CONVERTER] ", "")).collect()
    }
    fn job(root: &str, state: &str, revision: i64) -> Value {
        json!({ "id": "job-12345678-aaaa", "state": state, "revision": revision, "config": { "sourceRoot": root, "autoConvert": true } })
    }
    const J: &str = "job-12345678-aaaa";

    #[test]
    fn each_pause_and_each_going_on_is_one_line_with_its_reason() {
        let (log, root) = (RestLog::default(), "/rest-log/a");
        let see = |state: &str, revision: i64| log.moved(&job(root, state, revision), || Some(json!({ "why": "owner" })));
        see("encoding", 1);
        // asked for now, at rest only once the clips in hand are done
        log.pausing(J, Some("window"));
        see("verifying", 2);
        see("paused", 3);
        see("paused", 3);
        see("encoding", 2);
        log.resuming(J, Some("hours"));
        see("waiting", 4);
        log.goes_on(J, "hours");
        see("encoding", 5);
        // by someone
        see("paused", 6);
        see("waiting", 7);
        // the app's pause ended before the job was at rest
        log.pausing(J, Some("devices"));
        log.goes_on(J, "devices");
        see("paused", 8);
        // cancelled while paused: it does not go on
        see("cancelled", 9);
        let name = "The automatic conversion of R (job 12345678)";
        assert_eq!(said(root), [
            format!("{name} paused: outside its hours"),
            format!("{name} goes on: its hours began"),
            format!("{name} paused: someone paused it"),
            format!("{name} goes on: someone resumed it"),
            format!("{name} paused: someone paused it"),
        ]);
    }

    #[test]
    fn a_share_away_and_a_recovery_are_said_once() {
        let (log, root) = (RestLog::default(), "/rest-log/b");
        let config = json!({ "sourceRoot": root });
        let see = |state: &str, revision: i64| log.moved(&json!({ "id": "job-b", "state": state, "revision": revision, "config": config }), || None);
        // a look at the share that answers at once is no pause
        see("paused_network", 1);
        see("encoding", 2);
        see("paused_network", 3);
        log.share_away("job-b", &config, None);
        log.resuming("job-b", Some("share"));
        see("encoding", 4);
        log.goes_on("job-b", "share");
        // a restart: nothing is said until the interruption is put right
        log.hold("job-b", &config);
        log.stays("job-b", &config, &json!({ "why": "recovering" }));
        see("paused", 5);
        see("waiting", 6);
        log.recovered("job-b", Some("restart"));
        log.recovered("job-b", Some("restart"));
        // and one that cannot be
        log.hold("job-b", &config);
        log.not_recovered("job-b", "SOURCE_CHANGED");
        see("paused", 7);
        let name = "The conversion of R (job b)";
        assert_eq!(said(root), [
            format!("{name} paused: the vehicle's share does not answer"),
            format!("{name} goes on: the vehicle's share is back"),
            format!("{name} goes on: recovered after a restart"),
            format!("{name} was interrupted and could not be put right (SOURCE_CHANGED); it waits for Resume, Cancel or Discard"),
        ]);
    }

    #[test]
    fn a_job_whose_share_is_away_goes_on_only_once_that_is_back() {
        let (log, root) = (RestLog::default(), "/rest-log/d");
        let config = json!({ "sourceRoot": root });
        let see = |state: &str, revision: i64| log.moved(&json!({ "id": "job-d", "state": state, "revision": revision, "config": config }), || None);
        see("paused_network", 1);
        log.share_away("job-d", &config, None);
        // its hours end and begin, and someone presses Pause and Resume, while it is away
        log.pausing("job-d", Some("window"));
        log.resuming("job-d", Some("hours"));
        log.goes_on("job-d", "hours");
        log.goes_on("job-d", "owner");
        log.resuming("job-d", Some("share"));
        see("encoding", 2);
        log.goes_on("job-d", "share");
        // the next pause is an ordinary one again
        log.pausing("job-d", Some("window"));
        see("paused", 3);
        log.goes_on("job-d", "hours");
        // away since before the start
        log.stays("job-d", &config, &json!({ "why": "share" }));
        log.goes_on("job-d", "owner");
        log.goes_on("job-d", "share");
        let name = "The conversion of R (job d)";
        assert_eq!(said(root), [
            format!("{name} paused: the vehicle's share does not answer"),
            format!("{name} goes on: the vehicle's share is back"),
            format!("{name} paused: outside its hours"),
            format!("{name} goes on: its hours began"),
            format!("{name} is still paused: the vehicle's share does not answer"),
            format!("{name} goes on: the vehicle's share is back"),
        ]);
    }

    #[test]
    fn what_stays_paused_and_each_different_failure_are_said_once() {
        let (log, root) = (RestLog::default(), "/rest-log/c");
        let config = json!({ "sourceRoot": root });
        for _ in 0..3 {
            log.stays("job-c", &config, &json!({ "why": "interrupted", "since": 1_790_000_000_000i64 }));
            log.resume_failed("job-c", &config, "ENOSPC");
        }
        log.resume_failed("job-c", &config, "EIO");
        log.resume_failed("job-c", &config, "ENOSPC");
        let name = "The conversion of R (job c)";
        assert_eq!(said(root), [
            format!("{name} is still paused since 2026-09-21 14:13 UTC: it was stopped while a clip was being saved, and needs Resume"),
            format!("{name} could not be resumed (ENOSPC); it is tried again"),
            format!("{name} could not be resumed (EIO); it is tried again"),
        ]);
    }
}
