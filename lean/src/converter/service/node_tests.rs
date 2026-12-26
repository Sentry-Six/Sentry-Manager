//! The converter's side of the helper servers (test/nodes.test.js and
//! test/nodePriority.test.js, the job service's part): a node lane's clip is
//! encoded there, checked here (pictures unless trusted, then verified) and
//! saved here; a node that fails, sends other pictures or an encode that does
//! not verify gives the clip to this server's own GPU first; with this
//! server set to Off the clip fails instead; a node lane is sent 15 clips
//! ahead; a row set lower takes back the clips waiting in its queue.

use super::lanes::{NodeLanes, RemoteEncode};
use super::lanes_tests::{cpu, until, uhd, Harness, HarnessOptions};
use crate::nodes::main_side::{ChildEvent, EncodeRequest};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const NODE: &str = "node:abcdefabcdef";

fn node_device(slots: i64) -> Value {
    json!({ "id": NODE, "kind": "node", "name": "pc (node)", "encoders": { "h265": "hevc_nvenc", "av1": null }, "online": true, "slots": slots })
}

/// A node: each encode waits (queued) until released, then writes the target
/// (or fails: 'fail'; other pictures: 'bad').
#[derive(Default)]
struct FakeNode {
    hold: AtomicBool,
    behaviour: Mutex<String>,
    sent: Mutex<Vec<EncodeRequest>>,
    running: AtomicUsize,
    release: Arc<AtomicBool>,
    trusted: AtomicBool,
    slots: Mutex<Vec<Value>>,
    killed: AtomicUsize,
}

impl NodeLanes for Arc<FakeNode> {
    fn list(&self) -> Vec<Value> {
        vec![node_device(8)]
    }
    fn encode(&self, r: EncodeRequest) -> Result<RemoteEncode, String> {
        let (tx, rx) = mpsc::channel();
        let me = self.clone();
        let target = r.target.clone();
        self.sent.lock().unwrap().push(r);
        let gone = Arc::new(AtomicBool::new(false));
        let g2 = gone.clone();
        self.running.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            if me.hold.load(Ordering::SeqCst) {
                let _ = tx.send(ChildEvent::Stdout("queued=1\n".into()));
                while !me.release.load(Ordering::SeqCst) && !g2.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            me.running.fetch_sub(1, Ordering::SeqCst);
            if g2.load(Ordering::SeqCst) {
                // (a kill: the close carries the signal, as nodes' RemoteKill sends it)
                let _ = tx.send(ChildEvent::Close { code: None, signal: Some("SIGTERM".into()) });
                return;
            }
            let b = me.behaviour.lock().unwrap().clone();
            if b == "unreachable" || b == "lost" {
                // (as nodes' encode ends when the node does not answer)
                let line = if b == "lost" { crate::nodes::main_side::LOST_LINE } else { crate::nodes::main_side::UNREACHABLE_LINE };
                let _ = tx.send(ChildEvent::Stdout(format!("{line}\n")));
                let _ = tx.send(ChildEvent::Close { code: Some(1), signal: None });
                return;
            }
            let _ = tx.send(ChildEvent::Stdout("out_time_us=1000\nfps=50\nprogress=end\n".into()));
            if b == "fail" {
                let _ = tx.send(ChildEvent::Close { code: Some(1), signal: None });
                return;
            }
            std::fs::write(&target, if b == "bad" { "bad" } else { "node-encoded" }).unwrap();
            let _ = tx.send(ChildEvent::Close { code: Some(0), signal: None });
        });
        let me = self.clone();
        let (tx2, rx2) = (Arc::new(Mutex::new(None::<()>)), rx);
        let _ = tx2;
        Ok(RemoteEncode {
            events: rx2,
            kill: Arc::new(move |_s: &str| {
                if !gone.swap(true, Ordering::SeqCst) {
                    me.killed.fetch_add(1, Ordering::SeqCst);
                }
            }),
        })
    }
    fn trusted(&self, _d: &str) -> bool {
        self.trusted.load(Ordering::SeqCst)
    }
    fn set_slots(&self, d: &str, s: &Value) -> Result<(), String> {
        self.slots.lock().unwrap().push(json!([d, s]));
        Ok(())
    }
    fn priorities(&self) -> Value {
        json!({})
    }
}

struct Rig {
    h: Harness,
    node: Arc<FakeNode>,
    compared: Arc<Mutex<Vec<String>>>,
}

fn rig(clips: usize, mut devices: Vec<Value>, pictures_ok: bool) -> Rig {
    devices.push(super::lanes_tests::arc());
    let node = Arc::new(FakeNode::default());
    let compared = Arc::new(Mutex::new(vec![]));
    let c2 = compared.clone();
    let compare: Arc<dyn Fn(&str, &str, &Arc<AtomicBool>, Option<f64>) -> Value + Send + Sync> = Arc::new(move |_s: &str, cand: &str, _c: &Arc<AtomicBool>, _d: Option<f64>| {
        c2.lock().unwrap().push(cand.to_string());
        let bad = std::fs::read(cand).map_or(true, |b| b == b"bad");
        json!({ "ok": pictures_ok && !bad, "reason": if bad { "frames-missing" } else { "x" } })
    });
    let nodes: Arc<dyn NodeLanes> = Arc::new(node.clone());
    let h = Harness::new(HarnessOptions { clips, devices, hold: false, verify_ok: true, nodes: Some(nodes), compare: Some(compare), ..Default::default() });
    Rig { h, node, compared }
}

fn ffmpeg_on() -> bool {
    std::process::Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

fn states(job: &Value) -> Vec<String> {
    job["items"].as_array().unwrap().iter().map(|i| format!("{}:{}", i["state"].as_str().unwrap_or(""), i["resultCode"].as_str().unwrap_or(""))).collect()
}

#[test]
fn a_node_lane_encodes_there_its_pictures_are_checked_here_and_the_clip_is_saved() {
    if !ffmpeg_on() {
        return;
    }
    let r = rig(3, vec![node_device(8), uhd(), cpu()], true);
    let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }] }))).unwrap();
    let job = r.h.finish_job(&id);
    assert_eq!(job["state"], "completed");
    assert!(states(&job).iter().all(|s| s == "completed:converted"), "{:?}", states(&job));
    assert_eq!(r.node.sent.lock().unwrap().len(), 3, "every clip encoded on the node");
    assert!(r.node.sent.lock().unwrap().iter().all(|s| s.device == NODE && s.codec == "h265"));
    assert_eq!(r.compared.lock().unwrap().len(), 3, "each one's pictures checked");
    assert!(r.h.spawned().is_empty(), "nothing encoded here");
    assert!(job["items"].as_array().unwrap().iter().all(|i| i["encoder"] == "hevc_nvenc"));
    // a node marked trusted: no picture check
    r.node.trusted.store(true, Ordering::SeqCst);
    r.compared.lock().unwrap().clear();
    std::fs::remove_dir_all(r.h.dir.path().join("out")).unwrap();
    std::fs::create_dir_all(r.h.dir.path().join("out")).unwrap();
    let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }] }))).unwrap();
    assert_eq!(r.h.finish_job(&id)["state"], "completed");
    assert!(r.compared.lock().unwrap().is_empty());
}

#[test]
fn a_trusted_nodes_queue_does_not_multiply_full_verifications() {
    if !ffmpeg_on() {
        return;
    }
    let node = Arc::new(FakeNode::default());
    node.trusted.store(true, Ordering::SeqCst);
    let gate = Arc::new(Mutex::new(()));
    let wait = gate.clone();
    let (started, calls) = mpsc::channel();
    let h = Harness::new(HarnessOptions {
        clips: 8, devices: vec![node_device(1)], nodes: Some(Arc::new(node.clone())),
        verify_ok: true, on_verify: Some(Arc::new(move |request| {
            started.send(request.verify_mode).unwrap();
            let _wait = wait.lock().unwrap();
        })),
        ..Default::default()
    });
    // Hold every verification while the node returns all eight clips. Its one slot
    // allows three checks here (one plus two extra), even when pictures are trusted.
    let blocked = gate.lock().unwrap();
    let id = h.service().start(&h.config(json!({
        "lanes": [{"device": NODE, "concurrency": 1}], "verifyMode": "full"
    }))).unwrap();
    assert!(until(|| node.sent.lock().unwrap().len() == 8));
    let mut modes = Vec::new();
    while modes.len() < 8 {
        let timeout = if modes.len() < 3 { Duration::from_secs(10) } else { Duration::from_millis(500) };
        let Ok(mode) = calls.recv_timeout(timeout) else { break };
        modes.push(mode);
    }
    let at_once = modes.len();
    drop(blocked);
    let job = h.finish_job(&id);
    modes.extend(calls.try_iter());
    assert_eq!(at_once, 3);
    assert_eq!(modes, vec!["full"; 8]);
    assert_eq!(states(&job), vec!["completed:converted"; 8]);
}

/// "Use N at once" pressed after a job ended: Retry failed goes on with the new number.
#[test]
fn a_retry_uses_the_number_the_owner_set_since_the_job_ended() {
    if !ffmpeg_on() {
        return;
    }
    for (at, want) in [(1_i64, 2), (4_000_000_000_000, 4)] {
        let mut device = node_device(8);
        device["atOnce"] = json!({ "count": 4, "at": at });
        let r = rig(2, vec![device, uhd(), cpu()], true);
        *r.node.behaviour.lock().unwrap() = "fail".into();
        let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 2 }] }))).unwrap();
        let job = r.h.finish_job(&id);
        assert!(states(&job).iter().all(|s| s.starts_with("failed:")), "{:?}", states(&job));
        *r.node.behaviour.lock().unwrap() = String::new();
        r.h.service().retry_failed(&id).unwrap();
        let job = r.h.finish_job(&id);
        assert!(states(&job).iter().all(|s| s == "completed:converted"), "{:?}", states(&job));
        assert_eq!((&job["config"]["lanes"], &job["config"]["concurrency"]), (&json!([{ "device": NODE, "concurrency": want }]), &json!(want)));
        assert_eq!(r.node.slots.lock().unwrap().last(), Some(&json!([NODE, want])));
    }
}

/// A clip whose original has a zero-length frame is encoded here, its
/// zero-length frame left out by this server's encode: a node is not told
/// which pictures to leave out.
#[test]
fn a_clip_with_a_zero_length_frame_is_encoded_here_not_on_a_node() {
    if !ffmpeg_on() {
        return;
    }
    let clip = crate::converter::testutil::with_zero_length(&std::fs::read(crate::reference::dir().join("job-clip.mp4")).unwrap(), &[10]);
    let timeline = crate::converter::timeline::extract(&clip).unwrap();
    assert_eq!(timeline.undecodable.zero_length, vec![10]);
    for own_lane in [true, false] {
        let node = Arc::new(FakeNode::default());
        let nodes: Arc<dyn NodeLanes> = Arc::new(node.clone());
        let h = Harness::new(HarnessOptions { clips: 2, devices: vec![node_device(8), uhd(), cpu(), super::lanes_tests::arc()], hold: false, verify_ok: true, nodes: Some(nodes), timeline: Some(timeline.clone()), ..Default::default() });
        let lanes = if own_lane { json!([{ "device": NODE, "concurrency": 1 }, { "device": super::lanes_tests::arc()["id"], "concurrency": 1 }]) } else { json!([{ "device": NODE, "concurrency": 1 }]) };
        let id = h.service().start(&h.config(json!({ "lanes": lanes }))).unwrap();
        let job = h.finish_job(&id);
        assert!(node.sent.lock().unwrap().is_empty(), "nothing sent to the node");
        if !own_lane {
            // this server set to Off: the clip fails, nothing is encoded anywhere
            assert!(states(&job).iter().all(|s| s == "failed:node-no-encoder"), "{:?}", states(&job));
            assert!(h.spawned().is_empty());
            continue;
        }
        assert!(states(&job).iter().all(|s| s == "completed:converted"), "{:?}", states(&job));
        let spawned = h.spawned();
        assert_eq!(spawned.len(), 2, "both encoded here");
        for s in &spawned {
            assert!(s.args.windows(2).any(|w| w[0] == "-vf" && w[1] == "select=not(eq(n\\,10))"), "{:?}", s.args);
            assert!(!s.args.iter().any(|a| a == "-hwaccel_output_format"), "system-memory frames: {:?}", s.args);
        }
    }
}

#[test]
fn a_node_that_fails_or_sends_other_pictures_hands_its_clip_to_this_servers_gpu() {
    if !ffmpeg_on() {
        return;
    }
    for behaviour in ["fail", "bad"] {
        let r = rig(2, vec![node_device(8), uhd(), cpu()], true);
        *r.node.behaviour.lock().unwrap() = behaviour.into();
        let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }, { "device": super::lanes_tests::arc()["id"], "concurrency": 1 }] }))).unwrap();
        let job = r.h.finish_job(&id);
        assert!(!r.node.sent.lock().unwrap().is_empty(), "{behaviour}: the node was tried");
        assert!(states(&job).iter().all(|s| s == "completed:converted"), "{behaviour}: {:?}", states(&job));
        assert!(job["items"].as_array().unwrap().iter().all(|i| i["encoder"] == "hevc_qsv"), "{behaviour}: this server's GPU encoder, not libx265");
    }
}

#[test]
fn this_server_set_to_off_a_nodes_failed_or_mismatched_clip_fails_and_nothing_is_encoded_here() {
    if !ffmpeg_on() {
        return;
    }
    for (behaviour, code) in [("fail", "node-encode-failed"), ("bad", "node-picture-mismatch")] {
        let r = rig(1, vec![node_device(8), uhd(), cpu()], true);
        *r.node.behaviour.lock().unwrap() = behaviour.into();
        let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }] }))).unwrap();
        let job = r.h.finish_job(&id);
        assert_eq!(states(&job), vec![format!("failed:{code}")], "{behaviour}");
        assert!(r.h.spawned().is_empty(), "{behaviour}: nothing encoded here");
    }
}

#[test]
fn a_node_lane_is_sent_15_clips_ahead_and_a_lower_row_takes_the_waiting_ones_back() {
    if !ffmpeg_on() {
        return;
    }
    let r = rig(24, vec![node_device(8), uhd(), cpu()], true);
    r.node.hold.store(true, Ordering::SeqCst);
    let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 2 }] }))).unwrap();
    assert!(until(|| r.node.running.load(Ordering::SeqCst) == 17), "2 converting there and 15 sent ahead: {}", r.node.running.load(Ordering::SeqCst));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(r.node.running.load(Ordering::SeqCst), 17);
    assert_eq!(r.node.slots.lock().unwrap().first(), Some(&json!([NODE, 2])), "the node is told its number");
    assert_eq!(r.h.service().slots_of(&id), Some(2), "the clips sent ahead are not converting");
    // its row set lower: the clips waiting in its queue come back, none fails
    r.h.service().set_lanes(&id, &json!([{ "device": NODE, "concurrency": 1 }])).unwrap();
    assert!(until(|| r.node.killed.load(Ordering::SeqCst) >= 1), "taken back");
    r.node.release.store(true, Ordering::SeqCst);
    let job = r.h.finish_job(&id);
    assert_eq!(job["state"], "completed");
    assert!(states(&job).iter().all(|s| s == "completed:converted"), "{:?}", states(&job));
    assert!(job["items"].as_array().unwrap().iter().all(|i| i["attempts"].as_i64().unwrap_or(0) <= 1), "a try taken back is not counted");
}

/// "Use N at once" under Nodes while a job runs there: the job follows, and goes on with it.
#[test]
fn a_nodes_number_set_by_the_owner_is_used_by_the_job_under_way() {
    if !ffmpeg_on() {
        return;
    }
    let r = rig(24, vec![node_device(8), uhd(), cpu()], true);
    r.node.hold.store(true, Ordering::SeqCst);
    let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 2 }] }))).unwrap();
    assert!(until(|| r.node.running.load(Ordering::SeqCst) == 17));
    r.h.service().set_node_count(&[NODE.to_string()], 4);
    assert!(until(|| r.node.running.load(Ordering::SeqCst) == 19), "4 converting there and 15 sent ahead");
    let config = r.h.service().get(&id).unwrap()["config"].clone();
    assert_eq!((&config["lanes"], &config["concurrency"]), (&json!([{ "device": NODE, "concurrency": 4 }]), &json!(4)));
    assert_eq!(r.node.slots.lock().unwrap().last(), Some(&json!([NODE, 4])), "the node is told the new number, not the old one");
    r.node.release.store(true, Ordering::SeqCst);
    let job = r.h.finish_job(&id);
    assert_eq!(job["state"], "completed");
    r.h.service().set_node_count(&[NODE.to_string()], 1);
    assert_eq!(r.h.service().get(&id).unwrap()["config"]["lanes"], config["lanes"], "an ended job stays as it was");
}

/// Only nodes convert (this server set to Off): a node that cannot be reached is waited for. Every
/// clip of a large run failed in seconds before.
#[test]
fn this_server_set_to_off_the_clips_wait_for_a_node_that_cannot_be_reached() {
    if !ffmpeg_on() {
        return;
    }
    let r = rig(3, vec![node_device(8), uhd(), cpu()], true);
    *r.node.behaviour.lock().unwrap() = "unreachable".into();
    let config = r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }] }));
    let id = r.h.service().start(&config).unwrap();
    assert!(until(|| r.node.sent.lock().unwrap().len() >= 8), "tried again and again");
    let now = r.h.service().get(&id).unwrap();
    assert!(states(&now).iter().all(|s| !s.starts_with("failed")), "{:?}", states(&now));
    r.node.behaviour.lock().unwrap().clear();
    let job = r.h.finish_job(&id);
    assert!(states(&job).iter().all(|s| s == "completed:converted"), "{:?}", states(&job));
    assert!(job["items"].as_array().unwrap().iter().all(|i| i["attempts"].as_i64().unwrap_or(0) <= 1), "the wait is not an attempt");
    assert!(r.h.spawned().is_empty(), "nothing encoded here");
    // a node that answers and is then lost with the same clip again and again: the clip fails
    let r = rig(1, vec![node_device(8), uhd(), cpu()], true);
    *r.node.behaviour.lock().unwrap() = "lost".into();
    let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }] }))).unwrap();
    assert_eq!(states(&r.h.finish_job(&id)), vec!["failed:node-encode-failed"]);
    // a Cancel ends the wait
    let r = rig(1, vec![node_device(8), uhd(), cpu()], true);
    *r.node.behaviour.lock().unwrap() = "unreachable".into();
    let id = r.h.service().start(&r.h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }] }))).unwrap();
    assert!(until(|| !r.node.sent.lock().unwrap().is_empty()));
    assert_eq!(r.h.service().cancel(&id).unwrap()["state"], "cancelled");
}

/// A node offline when the job starts (or this server does) has no encoder in the device list: it is
/// looked up again, and converts once it is back.
#[test]
fn a_node_offline_at_the_start_converts_once_it_is_back() {
    if !ffmpeg_on() {
        return;
    }
    let node = Arc::new(FakeNode::default());
    node.trusted.store(true, Ordering::SeqCst);
    let nodes: Arc<dyn NodeLanes> = Arc::new(node.clone());
    let away = Arc::new(AtomicBool::new(true));
    let h = Harness::new(HarnessOptions { clips: 2, devices: vec![node_device(8), uhd(), cpu()], hold: false, verify_ok: true, nodes: Some(nodes), nodes_away: Some(away.clone()), ..Default::default() });
    let id = h.service().start(&h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }] }))).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(node.sent.lock().unwrap().is_empty());
    let now = h.service().get(&id).unwrap();
    assert!(states(&now).iter().all(|s| !s.starts_with("failed")), "{:?}", states(&now));
    away.store(false, Ordering::SeqCst);
    let job = h.finish_job(&id);
    assert!(states(&job).iter().all(|s| s == "completed:converted"), "{:?}", states(&job));
    assert_eq!(node.sent.lock().unwrap().len(), 2, "both on the node");
    assert!(h.spawned().is_empty(), "nothing encoded here");
}

/// That node is then removed on the Nodes page: its clips fail instead of waiting for ever.
#[test]
fn the_clips_waiting_for_a_node_that_is_removed_fail() {
    if !ffmpeg_on() {
        return;
    }
    let node = Arc::new(FakeNode::default());
    let nodes: Arc<dyn NodeLanes> = Arc::new(node.clone());
    let removed = Arc::new(AtomicBool::new(false));
    let h = Harness::new(HarnessOptions { clips: 3, devices: vec![node_device(8), uhd(), cpu()], hold: false, verify_ok: true, nodes: Some(nodes), nodes_away: Some(Arc::new(AtomicBool::new(true))), nodes_removed: Some(removed.clone()), ..Default::default() });
    let id = h.service().start(&h.config(json!({ "lanes": [{ "device": NODE, "concurrency": 1 }] }))).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let now = h.service().get(&id).unwrap();
    assert!(states(&now).iter().all(|s| !s.starts_with("failed")), "{:?}", states(&now));
    removed.store(true, Ordering::SeqCst);
    let job = h.finish_job(&id);
    assert!(states(&job).iter().all(|s| s == "failed:node-no-encoder"), "{:?}", states(&job));
    assert!(node.sent.lock().unwrap().is_empty() && h.spawned().is_empty());
}

/// Two nodes and this server set to Off: the clips go to the node that is there, whichever it is,
/// instead of waiting for the one that is away.
#[test]
fn a_node_that_is_there_converts_the_clips_of_one_that_is_away() {
    if !ffmpeg_on() {
        return;
    }
    const OTHER: &str = "node:bbbbbbbbbbbb";
    let mut other = node_device(8);
    other["id"] = json!(OTHER);
    let lanes = json!([{ "device": NODE, "concurrency": 1 }, { "device": OTHER, "concurrency": 1 }]);
    let all = || vec![NODE.to_string(), OTHER.to_string()];
    for (first, then) in [(vec![NODE.to_string()], OTHER), (all(), OTHER), (all(), NODE)] {
        let node = Arc::new(FakeNode::default());
        node.trusted.store(true, Ordering::SeqCst);
        let nodes: Arc<dyn NodeLanes> = Arc::new(node.clone());
        let away = Arc::new(Mutex::new(first.clone()));
        let h = Harness::new(HarnessOptions { clips: 20, devices: vec![node_device(8), other.clone(), uhd(), cpu()], hold: false, verify_ok: true, nodes: Some(nodes), away: away.clone(), ..Default::default() });
        let id = h.service().start(&h.config(json!({ "lanes": lanes }))).unwrap();
        if first.len() == 2 {
            // both away: the clips wait
            std::thread::sleep(Duration::from_millis(300));
            assert!(node.sent.lock().unwrap().is_empty());
            away.lock().unwrap().retain(|a| a != then);
        }
        let job = h.finish_job(&id);
        assert!(states(&job).iter().all(|s| s == "completed:converted"), "{:?}", states(&job));
        assert!(node.sent.lock().unwrap().iter().all(|s| s.device == then), "each on the node that is there");
        assert!(job["items"].as_array().unwrap().iter().all(|i| i["attempts"].as_i64().unwrap_or(0) <= 1), "the wait is not an attempt");
        assert!(h.spawned().is_empty(), "nothing encoded here");
    }
}
