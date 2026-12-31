//! What the converter needs from core, until core lands (PORT_PLAN.md:
//! "<area>/ctx.rs"). The integrator implements this on core's AppState and
//! hands it to `ipc::Bridge::new` and `runtime::Converter::open`.

use std::path::PathBuf;

/// A clip converted in place, with what its original was as it was encoded.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplacedClip {
    pub path: String,
    pub old_size: u64,
    /// stat's mtimeMs
    pub old_mtime_ms: f64,
    pub output: crate::scanner::ClipIdentity,
    /// every frame and telemetry record is in the second it was in (Verdict::same_seconds)
    pub same_seconds: bool,
    /// and every frame within a millisecond of its time in the original (Verdict::same_frame_times)
    pub same_frame_times: bool,
}

pub trait ConverterCtx: Send + Sync {
    /// The data folder (`DATA_PATH`): the job store is `<data>/converter-jobs`.
    fn data_path(&self) -> PathBuf;
    /// The converter's own local temp folder (Node: converterHost tempDir).
    fn temp_path(&self) -> PathBuf;
    fn ffmpeg_path(&self) -> String {
        "ffmpeg".into()
    }
    fn ffprobe_path(&self) -> String {
        "ffprobe".into()
    }
    /// The footage guard (server/safePath.js createRealGuard, as
    /// converterBridge's resolvePath): the real path of an allowed folder
    /// (a vehicle's share or an output folder), or None. `must_exist` is
    /// false only for a destination, which may not exist yet.
    fn resolve_path(&self, path: &str, must_exist: bool) -> Option<String>;
    /// Sentry USB (docs/sentry-usb.md): record the original's checksum on the
    /// share before it is replaced in place; an Err keeps the original.
    fn before_replace_original(&self, _source: &str, _source_root: &str, _sha256: &str, _size: u64) -> Result<(), String> {
        Ok(())
    }
    /// Whether a vehicle's folder is read-only for this server: its originals cannot be replaced.
    fn source_read_only(&self, _source_root: &str) -> bool {
        false
    }
    /// A clip was converted (thumbnails and previews refresh it).
    fn clip_converted(&self, _output_path: &str) {}
    /// A clip was converted in place: what was made from the original (its preview, its speeds)
    /// can be kept for it. Called on the job's thread, so it must not wait for the share.
    fn clip_replaced(&self, _clip: &ReplacedClip) {}
    /// The audit / log line ("Converter converter:start failed: ...").
    fn log_error(&self, line: &str) {
        eprintln!("{line}");
    }
    fn log_info(&self, line: &str) {
        eprintln!("{line}");
    }
}
