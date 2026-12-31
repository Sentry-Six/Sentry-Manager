//! The viewer area: telemetry, speeds and the speed index, scrub previews,
//! clip filmstrips, moments, places and the map, drives and driving, the
//! event map, the place tags on recordings, background work limits and the
//! Studio viewer's routes. Handlers take the small `Ctx` trait (ctx.rs) for
//! what they need of the rest of the server; `glue.rs` implements it on
//! today's `App` until core lands.
//!
//! Its caches are the Node server's, in the same files under DATA_PATH, so
//! either server reads what the other wrote: speeds/, telemetry/, scrub/,
//! clip-thumbnails/, drive-data/.

pub mod archive_gap;
pub mod clip_starts;
pub mod clock_back;
pub mod ctx;
pub mod drive_data;
pub mod drives;

pub mod js;
pub mod pace;
pub mod places;
pub mod recording_place;
pub mod routes;
pub mod scrub;
pub mod speed_entry;
pub mod speed_index;
pub mod speed_reader;
pub mod studio;
pub mod telemetry_api;
#[cfg(test)]
pub mod testkit;
pub mod work_limits;

use ctx::Ctx;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

pub struct Viewer {
    pub ctx: Arc<dyn Ctx>,
    pub resources: work_limits::Resources,
    pub limits: Arc<RwLock<work_limits::Limits>>,
    pub pace: Arc<pace::Pace>,
    pub speed_index: Arc<speed_index::SpeedIndex>,
    pub telemetry: telemetry_api::Telemetry,
    pub scrub: Arc<scrub::ScrubFrames>,
    pub prepare: Arc<scrub::ScrubPrepare>,
    pub strips: Arc<studio::ClipStrips>,
    pub drive_data: Arc<drive_data::DriveData>,
    pub spots: places::EventSpots,
    pub archive: Arc<archive_gap::ArchiveGap>,
    /// the clips the car named later than they start
    pub clip_starts: Arc<clip_starts::ClipStarts>,
    /// CAN Bridge GPS for place tags and drive ends (the CAN index's minute files)
    pub can_gps: recording_place::CanGps,
}

/// A clip converted in place (Viewer::clip_replaced).
pub struct ReplacedClip<'a> {
    pub path: &'a Path,
    /// the original as it was encoded: its size and time (stat's mtimeMs)
    pub old_size: u64,
    pub old_mtime_ms: f64,
    /// the file verified at the original's name
    pub output: crate::scanner::ClipIdentity,
    /// every frame and telemetry record verified to be the original's, at the same time: false
    /// for a clip with frames left out or a lead-in, whose seconds may hold other frames
    pub same_seconds: bool,
}

static VIEWER: OnceLock<Arc<Viewer>> = OnceLock::new();

/// The running viewer (None before `start`).
pub fn get() -> Option<&'static Arc<Viewer>> {
    VIEWER.get()
}

impl Viewer {
    /// Everything with its limits; nothing runs until `start`.
    pub fn new(ctx: Arc<dyn Ctx>) -> Arc<Viewer> {
        let data = ctx.data_dir();
        let resources = work_limits::detect_resources();
        // (limits that cannot be read at start: logged, and the automatic ones are in force and shown)
        let saved = ctx.setting("work-limits").unwrap_or_else(|e| {
            eprintln!("Background work limits: automatic, the saved ones could not be read: {e}");
            None
        });
        let limits = Arc::new(RwLock::new(work_limits::pick_limits(resources.clone(), saved.as_ref())));
        let l = limits.read().unwrap().clone();
        eprintln!(
            "Background work: {} ({:.1} GB from the {}, {} CPUs from the {})",
            work_limits::KEYS.iter().map(|k| format!("{k} {}", l.get(k))).collect::<Vec<_>>().join(", "),
            resources.memory_bytes / 1024f64.powi(3),
            resources.memory_from,
            resources.cpus,
            resources.cpus_from
        );
        let limit = |key: &'static str| {
            let l = limits.clone();
            move || l.read().unwrap().get(key)
        };
        let busy_ctx = ctx.clone();
        let pace = Arc::new(pace::Pace::new(limit("speedIndex"), move || busy_ctx.busy(), crate::scanner::now_ms, pace::SleepLag::start()));
        let reads = limit("telemetryReads");
        let full = telemetry_api::Limiter::new(move || reads() as usize);
        let telemetry = telemetry_api::Telemetry::new(data.join("telemetry"), full.clone());
        let speed_index = speed_index::SpeedIndex::new(data.join("speeds"), ctx.clone(), pace.clone(), 100, full);
        let previews = limit("scrubPreviews");
        let scrub = scrub::ScrubFrames::new(data.join("scrub"), ctx.ffmpeg(), ctx.ffprobe(), move || previews() as usize);
        scrub.know_scans(ctx.clone());
        let (p2, busy2) = (pace.clone(), ctx.clone());
        let prepare = scrub::ScrubPrepare::new(ctx.clone(), scrub.clone(), scrub::ScrubPrepare::days_from_env(), move || !busy2.busy() && !p2.strained() && !p2.viewing());
        let strips = studio::ClipStrips::new(data.join("clip-thumbnails"), ctx.ffmpeg(), ctx.ffprobe().unwrap_or_else(|| "ffprobe".into()), crate::thumbnails::server_slots());
        let drive_data = drive_data::DriveData::new(data.join("drive-data"), ctx.clone());
        let _ = std::fs::create_dir_all(data.join("converted"));
        let clip_starts = clip_starts::ClipStarts::new(ctx.clone(), speed_index.clone());
        let archive = archive_gap::ArchiveGap::new(ctx.clone(), speed_index.clone(), clip_starts.clone());
        let can_gps = recording_place::CanGps::new(data.join("can-index"));
        Arc::new(Viewer { ctx, resources, limits, pace, speed_index, telemetry, scrub, prepare, strips, drive_data, spots: places::EventSpots::default(), archive, clip_starts, can_gps })
    }

    /// Start the background work and make this the server's viewer: the pace's clock,
    /// a speed-index pass and the previews made ahead after every finished scan, and the
    /// place search's cache half a minute after start.
    pub fn start(ctx: Arc<dyn Ctx>) -> Arc<Viewer> {
        let v = Viewer::new(ctx);
        let _ = VIEWER.set(v.clone());
        v.pace.start();
        let w = v.clone();
        std::thread::Builder::new()
            .name("viewer-scans".into())
            .spawn(move || {
                let mut seen: HashMap<String, f64> = HashMap::new();
                let mut was_busy = false;
                loop {
                    // (a conversion ended: the older days' speeds waited for that, if any were left)
                    let busy = w.ctx.busy();
                    if was_busy && !busy && w.speed_index.unfinished() {
                        w.speed_index.kick();
                    }
                    was_busy = busy;
                    for veh in w.ctx.vehicles() {
                        let Some(stamp) = w.ctx.scan_stamp(&veh.id) else { continue };
                        if seen.get(&veh.id) != Some(&stamp) {
                            seen.insert(veh.id.clone(), stamp);
                            w.speed_index.scanned(&veh.id);
                            w.prepare.kick();
                            let (a, id) = (w.archive.clone(), veh.id.clone());
                            std::thread::spawn(move || a.check(&id));
                        }
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            })
            .ok();
        let w = v.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(30));
            let ids: Vec<String> = w.ctx.vehicles().into_iter().map(|v| v.id).collect();
            w.speed_index.warm(&ids, 20);
        });
        v
    }

    /// The converter saved a clip in the place of its original: what was made from the original
    /// (its timeline preview, its strip, its speeds) is kept for it, so none is read from the share
    /// again. Anything not as told leaves the clip to be read like a new one. Reads the share a
    /// little: call it off the converter's own thread.
    pub fn clip_replaced(&self, c: &ReplacedClip) {
        use std::os::unix::fs::MetadataExt;
        let Some(md) = c.output.at(c.path) else { return };
        let new_mtime = crate::scanner::ms_of(md.mtime(), md.mtime_nsec());
        let real = std::fs::canonicalize(c.path).unwrap_or_else(|_| c.path.to_path_buf());
        // (a preview is named by the clip's path: the real one for a clip opened, the vehicle's
        // folder as it is set for one prepared ahead)
        let mut paths = vec![c.path.to_path_buf(), real.clone()];
        for v in self.ctx.vehicles() {
            let root = std::fs::canonicalize(&v.root).unwrap_or_else(|_| v.root.clone());
            let Ok(rel) = real.strip_prefix(&root) else { continue };
            paths.push(v.root.join(rel));
            if c.same_seconds {
                self.speed_index.clip_replaced(&v.id, &rel.to_string_lossy(), (c.old_size, c.old_mtime_ms), (md.len(), new_mtime));
            }
        }
        paths.sort();
        paths.dedup();
        for p in &paths {
            self.scrub.carry_over(p, c.old_size, c.old_mtime_ms);
        }
        // (a strip is always named by the real path)
        if c.same_seconds {
            self.strips.carry_over(&real, c.old_size, c.old_mtime_ms);
        }
    }

    /// Footage is playing in the Viewer while this lives: background reading slows to one clip.
    pub fn watching(&self) -> pace::Watching {
        self.pace.viewer()
    }

    /// How many recording card thumbnails and clip strips are made at once, together.
    pub fn thumbnails_at_once(&self) -> usize {
        thumbnails_at_once(&self.limits, &self.pace)
    }
}

/// The `thumbnails` work limit, or one while footage plays: each is an ffmpeg run that seeks in a
/// clip, maybe on the disk the footage plays from.
fn thumbnails_at_once(limits: &RwLock<work_limits::Limits>, pace: &pace::Pace) -> usize {
    if pace.viewing() {
        1
    } else {
        limits.read().unwrap().get("thumbnails").max(1) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_converted_in_place_keeps_its_preview_and_its_speeds() {
        let car = testkit::Car::new("viewer-replaced");
        let (day, rel) = ("2026-10-01", "TeslaCam/RecentClips/2026-10-01_08-00-00-front.mp4");
        let clip = car.root.join(rel);
        testkit::drive(&clip, &[10.0, 20.0], 41.88, -87.63);
        car.scan();
        let v = Viewer::new(car.ctx.clone());
        let was = car.ctx.files.lock().unwrap()["v1"].get(rel).cloned().unwrap();
        v.speed_index.clip(Some("v1"), Some(rel), &clip, was.size, was.mtime_ms);
        let speeds = v.speed_index.day("v1", day);
        assert_eq!(speeds, vec![(rel.to_string(), serde_json::json!([10, 20]))]);
        std::fs::create_dir_all(&v.scrub.dir).unwrap();
        std::fs::write(v.scrub.cache_path_for(&clip).unwrap(), b"grid").unwrap();
        let real = std::fs::canonicalize(&clip).unwrap();
        std::fs::create_dir_all(&v.strips.dir).unwrap();
        std::fs::write(v.strips.cache_path_for(&real).unwrap(), b"strip").unwrap();
        // (another file altogether, so what is told of it can only be the original's)
        testkit::drive(&clip, &[1.0, 2.0, 3.0], 10.0, 10.0);
        let size = std::fs::metadata(&clip).unwrap().len();
        let told = |new_size: u64, same_seconds: bool| {
            let mut output = crate::scanner::ClipIdentity::of(&std::fs::metadata(&clip).unwrap());
            output.size = new_size;
            ReplacedClip { path: &clip, old_size: was.size, old_mtime_ms: was.mtime_ms, output, same_seconds }
        };
        v.clip_replaced(&told(size + 1, true));
        assert!(v.scrub.cached(&clip).is_none(), "not the file that was told of");
        assert!(!v.strips.cache_path_for(&real).unwrap().exists());
        v.clip_replaced(&told(size, true));
        assert_eq!(std::fs::read(v.scrub.cached(&clip).expect("the grid")).unwrap(), b"grid");
        assert_eq!(std::fs::read(v.strips.cache_path_for(&real).unwrap()).unwrap(), b"strip");
        assert_eq!(v.speed_index.day("v1", day), speeds, "before the next scan");
        car.scan();
        assert_eq!(v.speed_index.day("v1", day), speeds, "and after it");
    }

    #[test]
    fn a_same_length_substitute_gets_no_preview_strip_or_speeds() {
        let car = testkit::Car::new("viewer-substitute");
        let rel = "TeslaCam/RecentClips/2026-10-01_08-00-00-front.mp4";
        let clip = car.root.join(rel);
        testkit::drive(&clip, &[10.0, 20.0], 41.88, -87.63);
        car.scan();
        let v = Viewer::new(car.ctx.clone());
        let was = car.ctx.files.lock().unwrap()["v1"].get(rel).cloned().unwrap();
        v.speed_index.clip(Some("v1"), Some(rel), &clip, was.size, was.mtime_ms);
        assert_eq!(v.speed_index.day("v1", "2026-10-01").len(), 1);
        let real = std::fs::canonicalize(&clip).unwrap();
        std::fs::create_dir_all(&v.scrub.dir).unwrap();
        std::fs::create_dir_all(&v.strips.dir).unwrap();
        std::fs::write(v.scrub.cache_path_for(&clip).unwrap(), b"grid").unwrap();
        std::fs::write(v.strips.cache_path_for(&real).unwrap(), b"strip").unwrap();
        std::fs::write(&clip, b"encoded").unwrap();
        let output = crate::scanner::ClipIdentity::of(&std::fs::metadata(&clip).unwrap());
        let told = ReplacedClip { path: &clip, old_size: was.size, old_mtime_ms: was.mtime_ms, output, same_seconds: true };
        let other = car.root.join("other");
        std::fs::write(&other, b"another").unwrap();
        std::fs::File::open(&other).unwrap().set_modified(std::fs::metadata(&clip).unwrap().modified().unwrap()).unwrap();
        std::fs::rename(other, &clip).unwrap();
        v.clip_replaced(&told);
        assert!(v.scrub.cached(&clip).is_none());
        assert!(!v.strips.cache_path_for(&real).unwrap().exists());
        car.scan();
        assert!(v.speed_index.day("v1", "2026-10-01").is_empty());
    }

    #[test]
    fn a_converted_clip_whose_frames_are_not_all_the_same_is_read_again() {
        let car = testkit::Car::new("viewer-retimed");
        let (day, rel) = ("2026-10-01", "TeslaCam/RecentClips/2026-10-01_08-00-00-front.mp4");
        let clip = car.root.join(rel);
        testkit::drive(&clip, &[10.0, 20.0], 41.88, -87.63);
        car.scan();
        let v = Viewer::new(car.ctx.clone());
        let was = car.ctx.files.lock().unwrap()["v1"].get(rel).cloned().unwrap();
        v.speed_index.clip(Some("v1"), Some(rel), &clip, was.size, was.mtime_ms);
        assert_eq!(v.speed_index.day("v1", day).len(), 1);
        let real = std::fs::canonicalize(&clip).unwrap();
        std::fs::create_dir_all(&v.strips.dir).unwrap();
        std::fs::write(v.strips.cache_path_for(&real).unwrap(), b"strip").unwrap();
        testkit::drive(&clip, &[1.0, 2.0, 3.0], 10.0, 10.0);
        let output = crate::scanner::ClipIdentity::of(&std::fs::metadata(&clip).unwrap());
        v.clip_replaced(&ReplacedClip { path: &clip, old_size: was.size, old_mtime_ms: was.mtime_ms, output, same_seconds: false });
        assert!(!v.strips.cache_path_for(&real).unwrap().exists(), "other pictures, maybe: made again");
        car.scan();
        assert!(v.speed_index.day("v1", day).is_empty());
    }

    #[test]
    fn thumbnails_are_made_one_at_a_time_while_footage_plays() {
        let r = work_limits::Resources { memory_bytes: 16.0 * 1024f64.powi(3), memory_from: "test", cpus: 8.0, cpus_from: "test" };
        let limits = RwLock::new(work_limits::pick_limits(r, Some(&serde_json::json!({ "thumbnails": 3 }))));
        let pace = Arc::new(pace::Pace::fixed(|| false));
        assert_eq!(thumbnails_at_once(&limits, &pace), 3);
        let playing = pace.viewer();
        assert_eq!(thumbnails_at_once(&limits, &pace), 1);
        drop(playing);
        assert_eq!(thumbnails_at_once(&limits, &pace), 1, "and for a while after it stopped");
    }
}
