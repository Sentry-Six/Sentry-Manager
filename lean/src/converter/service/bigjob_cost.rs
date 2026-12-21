//! What a big job costs the server, in memory and in time (run by hand:
//! `N=43680 K=2000 cargo test --release --lib -- --ignored --nocapture bigjob_cost`).
//! Prints one line per measure; the same file runs on the store before its clips were
//! kept on disk, for the comparison.
use super::*;
use std::time::Instant;

fn rss_kb() -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse().ok()).unwrap_or(0)
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn stats(name: &str, mut v: Vec<f64>) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
    let at = |q: f64| v[((v.len() as f64 - 1.0) * q).round() as usize];
    eprintln!("BIGJOB {name}: mean {mean:.3} ms, median {:.3} ms, p95 {:.3} ms, max {:.3} ms ({} runs)", at(0.5), at(0.95), at(1.0), v.len());
}

#[test]
#[ignore]
fn bigjob_cost() {
    let n: usize = std::env::var("N").ok().and_then(|s| s.parse().ok()).unwrap_or(43_680);
    let k: usize = std::env::var("K").ok().and_then(|s| s.parse().ok()).unwrap_or(2_000);
    let root = std::env::temp_dir().join(format!("lean-bigjob-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let store = JobStore::new(&root).unwrap();
    let id = {
        let m = snap_tests::job("x", n);
        let mut init = m.top.clone();
        init.insert("items".into(), Value::Array(m.items.iter().map(|i| i.value().clone()).collect()));
        init.remove("revision");
        init.remove("schemaVersion");
        store.create(&init).unwrap();
        m.id().to_string()
    };
    let size = std::fs::metadata(root.join(&id).join("job.json")).map(|m| m.len()).unwrap_or(0);
    eprintln!("BIGJOB job of {n} clips, job.json {size} bytes");
    // the job read back (as at a restart): its time, and the memory the copy holds
    let before = rss_kb();
    let t = Instant::now();
    let mut cur = store.load(&id).unwrap().unwrap();
    let load = ms(t);
    let held = rss_kb().saturating_sub(before);
    eprintln!("BIGJOB read back: {load:.1} ms; memory the job read back holds: {:.1} MB", held as f64 / 1024.0);
    // one clip changed per change (as each step of a clip's conversion does), K changes: the
    // journal is written whole again every 1000 changes, which these include
    let mut times = Vec::with_capacity(k);
    let mut rewrites = Vec::new();
    for r in 0..k {
        let it = format!("item-{:06}", 6 + 7 * (r % (n / 7 - 1)));
        let t = Instant::now();
        let items = with_item(&cur, &it, |v| merge(v, &vec![("attempts", Some(json!(1 + r % 3)))]));
        cur = store.transition(&id, Patch::new().items(items)).unwrap();
        let took = ms(t);
        if r % 1000 == 999 {
            rewrites.push(took);
        } else {
            times.push(took);
        }
    }
    stats("clip change", times);
    stats("clip change that writes the job whole", rewrites);
    let mut times = Vec::new();
    for r in 0..k.min(500) {
        let t = Instant::now();
        cur = store.transition(&id, Patch::new().set("activeItemId", if r % 2 == 0 { json!("item-000004") } else { Value::Null })).unwrap();
        times.push(ms(t));
    }
    stats("job change (its own fields)", times);
    // a live snapshot: what is taken four times a second while the job runs, with no window
    // open (Snap::of, the Activity line's counts) and with the Encoder page open (sanitize_snap)
    let reps = 200;
    let mut of = Vec::new();
    let mut tally = Vec::new();
    let mut sent = Vec::new();
    let mut summary = Vec::new();
    let mut bytes = 0;
    for _ in 0..reps {
        let t = Instant::now();
        let s = Snap::of(&cur);
        of.push(ms(t));
        let t = Instant::now();
        std::hint::black_box(s.clip_tally());
        tally.push(ms(t));
        let t = Instant::now();
        let v = crate::converter::ipc::sanitize_snap(&s).unwrap();
        sent.push(ms(t));
        bytes = serde_json::to_string(&v).unwrap().len();
        let t = Instant::now();
        std::hint::black_box(summary_of(&cur));
        summary.push(ms(t));
    }
    stats("snapshot taken (no window open)", of);
    stats("snapshot's clip counts (Activity line)", tally);
    stats("snapshot sent to an open Encoder page", sent);
    eprintln!("BIGJOB snapshot sent: {bytes} bytes");
    stats("job summary (Encoder page, Activity)", summary);
    let t = Instant::now();
    let full = public_snapshot(&cur);
    eprintln!("BIGJOB full public snapshot: {:.1} ms, {} clips", ms(t), full["items"].as_array().map_or(0, Vec::len));
    drop(full);
    eprintln!("BIGJOB memory of this test process now: {:.1} MB", rss_kb() as f64 / 1024.0);
    let _ = std::fs::remove_dir_all(&root);
}
