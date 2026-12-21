use super::*;
use crate::footage::{
    scanner,
    testing::{on_core, OnCore},
};
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const FRONT: &str = "TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4";
const BACK: &str = "TeslaCam/RecentClips/2020-01-01_08-00-00-back.mp4";

/// IN_ACCESS is a kernel notification for reads, including reads satisfied by the page cache.
struct ReadWatch(OwnedFd);
impl ReadWatch {
    fn new(path: &Path) -> Self {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0);
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert!(unsafe { libc::inotify_add_watch(fd.as_raw_fd(), name.as_ptr(), libc::IN_ACCESS) } >= 0);
        Self(fd)
    }

    fn read_occurred(&self) -> bool {
        let mut accessed = false;
        loop {
            // An individual file watch has no variable-length name. Unlink also
            // produces IN_IGNORED when the kernel retires the watch.
            let mut event = std::mem::MaybeUninit::<libc::inotify_event>::uninit();
            let size = std::mem::size_of::<libc::inotify_event>();
            let n = unsafe { libc::read(self.0.as_raw_fd(), event.as_mut_ptr().cast(), size) };
            if n < 0 {
                assert_eq!(io::Error::last_os_error().kind(), io::ErrorKind::WouldBlock);
                return accessed;
            }
            assert_eq!(n as usize, size);
            let mask = unsafe { event.assume_init() }.mask;
            assert_eq!(mask & libc::IN_Q_OVERFLOW, 0);
            accessed |= mask & libc::IN_ACCESS != 0;
        }
    }
}

fn generate(c: &OnCore, rel: &str) -> PathBuf {
    let path = c.dir.join("footage/car").join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"generated fixture bytes").unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(10)).unwrap();
    path
}

#[test]
fn rb51b_unstable_full_scan_and_build43_catalog_upgrade_read_no_contents() {
    let c = on_core("scan-proof");
    let path = generate(&c, FRONT);
    let root = c.dir.join("footage/car");
    let watch = ReadWatch::new(&path);
    let first = scanner::scan_with_mounts(&root, None, 2, None);
    assert!(!watch.read_occurred(), "full scan read footage");
    assert!(first.files[0].identity.is_some());
    // Reopen the Build 43 schema with its scan marker, file and directory rows intact.
    let key = c.app.vehicle("car").unwrap().source_key();
    let db = c.dir.join("old-catalog.sqlite");
    crate::catalog::Catalog::open(&db).unwrap().save_scan("car", &key, &first).unwrap();
    rusqlite::Connection::open(&db).unwrap().execute_batch("ALTER TABLE catalog_files DROP COLUMN bin_identity").unwrap();
    let catalog = crate::catalog::Catalog::open(&db).unwrap();
    let old = catalog.resume("car", &key).unwrap().unwrap();
    assert!(old.files[0].identity.is_none());
    let upgrade = scanner::scan_with_mounts(&root, Some(&old), 2, None);
    assert!(upgrade.files[0].identity.is_some());
    assert!(!watch.read_occurred(), "catalog upgrade read footage");
    catalog.save_scan("car", &key, &upgrade).unwrap();
    let next = catalog.resume("car", &key).unwrap().unwrap();
    assert_eq!(scanner::scan_with_mounts(&root, Some(&next), 2, None).reused, 1);
    if let Some(id) = crate::converter::mount_place::mnt_id(&root) {
        // Restat cached rows if the new mount offers a different identity guarantee.
        let table = crate::converter::mount_place::Table::parse(format!("{id} 0 8:1 / / rw - ext4 /dev/fixture rw"));
        assert!(table.is_some());
        assert_eq!(scanner::scan_with_mounts(&root, Some(&next), 2, table).reused, 0);
    }
    assert!(!watch.read_occurred());
}

fn unstable_inventory(c: &OnCore, files: &[&str]) -> String {
    for rel in files {
        generate(c, rel);
    }
    let state = c.app.scan_now("car", false).unwrap();
    let root = c.dir.join("footage/car");
    let unstable = scanner::scan_with_mounts(&root, None, 2, None);
    c.app.state.write().unwrap().get_mut("car").unwrap().file_list = Arc::new(unstable.files.into());
    let start = Instant::now();
    while c.app.jobs.busy("codecs:car") {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    state.recordings[0].id.clone()
}

fn pause_worker(app: &App) -> mpsc::Sender<()> {
    let (entered, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    app.jobs.submit("bin-content-proof", crate::jobs::Priority::High, move || {
        entered.send(()).unwrap();
        let _ = wait.recv();
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    release
}

fn finished(app: &App) {
    let start = Instant::now();
    while app.jobs.busy("bin-content-proof") {
        assert!(start.elapsed() < Duration::from_secs(10), "proof worker did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn rb51b_unstable_trash_uses_metadata_and_holds_expiry_until_proven() {
    let c = on_core("held-proof");
    let recording = unstable_inventory(&c, &[FRONT]);
    let watch = ReadWatch::new(&c.dir.join("footage/car").join(FRONT));
    let gate = pause_worker(&c.app);
    let item = trash(&c.app, "car", &[recording], "manual").unwrap().item_ids.remove(0);
    assert!(!watch.read_occurred(), "trash read footage before the proof worker ran");
    let row = || c.app.core.db().bin_item(&item).unwrap().unwrap();
    assert!(row().held());
    let due = super::super::js::now() + 1.5 * 86_400_000.0;
    assert_eq!(row().files[0].json()["proofPending"], true);
    assert_eq!(crate::footage::policies::empty_old(&c.app, "car", 1.0, due).unwrap(), (0, 0));
    drop(gate);
    finished(&c.app);
    assert!(watch.read_occurred(), "worker did not read the landed member");
    assert!(!row().held());
    assert!(row().files[0].json().get("proofPending").is_none());
    assert_eq!(crate::footage::policies::empty_old(&c.app, "car", 1.0, due).unwrap(), (1, 23));
}

#[test]
fn rb51b_restart_resumes_at_the_first_uncommitted_member() {
    let c = on_core("resume-proof");
    let recording = unstable_inventory(&c, &[FRONT, BACK]);
    // Simulate loss of the checkpoint for member two. Member one's digest must survive.
    c.db.conn()
        .execute_batch(
            "CREATE TRIGGER interrupt BEFORE UPDATE ON bin_items
        WHEN json_extract(NEW.files,'$[0].journal.verified') AND json_extract(NEW.files,'$[1].journal.verified')
        BEGIN SELECT RAISE(ABORT,'proof checkpoint interrupted'); END;",
        )
        .unwrap();
    let item = trash(&c.app, "car", &[recording], "manual").unwrap().item_ids.remove(0);
    finished(&c.app);
    let row = c.app.core.db().bin_item(&item).unwrap().unwrap();
    assert_eq!(row.files.iter().filter(|f| f.journal.as_ref().unwrap().verified).count(), 1, "persist each completed file");
    assert!(row.held());
    let root = c.dir.join("footage/car");
    let complete = row.files.iter().find(|f| f.journal.as_ref().unwrap().verified).unwrap();
    let watch = ReadWatch::new(&root.join(&complete.bin_rel));
    c.db.conn().execute_batch("DROP TRIGGER interrupt").unwrap();
    let data = c.dir.join("data");
    let next = App::new(
        c.app.vehicles.clone(),
        c.core.clone(),
        crate::catalog::Catalog::open(&data.join("lean-catalog.sqlite")).unwrap(),
        c.dir.clone(),
        crate::thumbnails::Thumbnails::new(data.join("thumbnails"), "ffmpeg".into(), 1),
    );
    reconcile(&next, "car").unwrap();
    finished(&next);
    assert!(!next.core.db().bin_item(&item).unwrap().unwrap().held());
    assert!(!watch.read_occurred(), "restart re-read an already committed member");
}

#[test]
fn rb51b_ctime_change_defers_a_recording_even_when_inode_size_and_mtime_match() {
    let c = on_core("changed-proof");
    let path = generate(&c, FRONT);
    let state = c.app.scan_now("car", false).unwrap();
    let mtime = path.metadata().unwrap().modified().unwrap();
    fs::write(&path, b"different fixture bytes").unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
    let out = trash(&c.app, "car", &[state.recordings[0].id.clone()], "manual").unwrap();
    assert!(out.moved.is_empty(), "trash accepted a changed ctime");
    assert!(path.is_file());
}

#[test]
fn rb51b_manual_delete_uses_metadata_while_waiting_and_never_downgrades_a_digest() {
    for proven in [false, true] {
        let c = on_core("manual-proof");
        let recording = unstable_inventory(&c, &[FRONT]);
        let gate = pause_worker(&c.app);
        let id = trash(&c.app, "car", &[recording], "manual").unwrap().item_ids.remove(0);
        if proven {
            drop(gate);
            finished(&c.app);
            // A nonmatching saved SHA must refuse even when every metadata field agrees.
            c.db.conn()
                .execute(
                    "UPDATE bin_items SET files=json_set(files, '$[0].journal.proof.content.digest', ?1) WHERE id=?2",
                    rusqlite::params!["0".repeat(64), id],
                )
                .unwrap();
            assert!(delete_forever(&c.app, &id).is_err());
            let item = c.app.core.db().bin_item(&id).unwrap().unwrap();
            assert_eq!(fs::read(c.dir.join("footage/car").join(&item.files[0].bin_rel)).unwrap(), b"generated fixture bytes");
        } else {
            let watch =
                ReadWatch::new(&c.dir.join("footage/car").join(&c.app.core.db().bin_item(&id).unwrap().unwrap().files[0].bin_rel));
            assert_eq!(delete_forever(&c.app, &id).unwrap(), 23);
            assert!(!watch.read_occurred(), "manual metadata verification read the clip");
            drop(gate);
            finished(&c.app);
        }
    }
}

#[test]
fn rb51b_worker_does_not_adopt_a_changed_landed_file() {
    let c = on_core("landed-change");
    let recording = unstable_inventory(&c, &[FRONT]);
    let gate = pause_worker(&c.app);
    let id = trash(&c.app, "car", &[recording], "manual").unwrap().item_ids.remove(0);
    let row = || c.app.core.db().bin_item(&id).unwrap().unwrap();
    let path = c.dir.join("footage/car").join(&row().files[0].bin_rel);
    let mtime = path.metadata().unwrap().modified().unwrap();
    fs::write(&path, b"different fixture bytes").unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
    drop(gate);
    finished(&c.app);
    assert!(row().held());
    assert_eq!(row().files[0].location(), Location::Unknown);
    assert!(delete_forever(&c.app, &id).is_err());
    assert_eq!(fs::read(path).unwrap(), b"different fixture bytes");
}
