use super::*;
use crate::footage::testing::{on_core, OnCore};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

mod events;

const CLIP: &str = "TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4";

fn clip() -> &'static [u8] {
    static CLIP_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    CLIP_BYTES.get_or_init(|| {
        let out = Command::new("ffmpeg").args([
            "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=32x32:r=1", "-frames:v", "1",
            "-c:v", "libx264", "-movflags", "frag_keyframe+empty_moov", "-f", "mp4", "pipe:1",
        ]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        out.stdout
    })
}

fn fixture(mounted: bool) -> (OnCore, PathBuf, String) {
    fixture_on(mounted.then_some("fuse.shfs"))
}

fn fixture_on(subtype: Option<&str>) -> (OnCore, PathBuf, String) {
    let (c, root) = footage_root(subtype);
    fs::create_dir_all(root.join(CLIP).parent().unwrap()).unwrap();
    fs::write(root.join(CLIP), clip()).unwrap();
    let id = c.app.scan_now("car", false).unwrap().recordings[0].id.clone();
    (c, root, id)
}

fn footage_root(subtype: Option<&str>) -> (OnCore, PathBuf) {
    let c = on_core("bin-reader");
    let root = c.dir.join("footage/car");
    if let Some(subtype) = subtype {
        let share = PathBuf::from(std::env::var_os("S6_TEST_FUSE_SHARE").unwrap());
        let dir = share.join(c.dir.file_name().unwrap());
        fs::create_dir(&dir).unwrap();
        fs::remove_dir(&root).unwrap();
        std::os::unix::fs::symlink(dir, &root).unwrap();
        let mounts = crate::converter::mount_place::Table::read().unwrap();
        assert_eq!(mounts.permission_mount(&root).unwrap().0, subtype);
    }
    (c, root)
}

#[test]
#[ignore = "run on the fuse-hidden.sh mergerfs subtype with S6_FUSE_FALLBACK=1"]
fn mergerfs_subtype_does_not_admit_a_plain_trash_rename() {
    let (c, root, id) = fixture_on(Some("fuse.mergerfs"));
    let reader = Reader::open(&root.join(CLIP));
    let out = at_move(Arc::new(|step, _, _| {
        if step == "noreplace-link" { return Err(io::Error::from_raw_os_error(libc::EPERM)); }
        Ok(())
    }), || trash(&c.app, "car", &[id], "manual").unwrap());
    assert!(out.moved.is_empty());
    assert_eq!(fs::read(root.join(CLIP)).unwrap(), clip());
    reader.close();
}

#[test]
fn rb51c_confirmed_sharing_denial_keeps_the_bin_member_for_retry() {
    let (c, root, id) = fixture(false);
    let row = binned(&c, id);
    let out = at_move(Arc::new(|step, _, _| {
        if step == "rename-noreplace" { return Err(io::Error::from_raw_os_error(libc::ETXTBSY)); }
        Ok(())
    }), || restore(&c.app, &row.id).unwrap());
    assert_eq!(out["remaining"], 1);
    let message = out["error"].as_str().unwrap();
    assert!(message.contains("ETXTBSY") && message.contains("Close the reader"), "{message}");
    assert_eq!(fs::read(root.join(&row.files[0].bin_rel)).unwrap(), clip());
    assert_eq!(restore(&c.app, &row.id).unwrap()["restored"], 1);
}

// A separate process reads the entire original *after* its public name has moved.
struct Reader(Option<Child>);
impl Reader {
    fn open(path: &Path) -> Self {
        let mut child = Command::new("sh").args(["-ec", "exec 3<\"$1\"; echo ready; read -r _ || :; cat <&3", "reader"])
            .arg(path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut ready).unwrap();
        assert_eq!(ready, "ready\n");
        Self(Some(child))
    }
    fn close(mut self) {
        let mut child = self.0.take().unwrap();
        drop(child.stdin.take());
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, clip());
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}

fn binned(c: &OnCore, id: String) -> BinItem {
    let out = trash(&c.app, "car", &[id], "manual").unwrap();
    assert_eq!(out.moved.len(), 1, "{out:?}");
    c.app.core.db().bin_item(&out.item_ids[0]).unwrap().unwrap()
}

fn hidden(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path())
        .filter(|p| p.file_name().unwrap().as_encoded_bytes().starts_with(b".fuse_hidden")).collect()
}

fn at_move<T>(hook: crate::converter::owned::TestHook, run: impl FnOnce() -> T) -> T {
    use crate::converter::owned::{TEST_HOOK, TEST_HOOK_SERIAL};
    let _guard = TEST_HOOK_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) { *TEST_HOOK.write().unwrap() = None; }
    }
    let _reset = Reset;
    let thread = std::thread::current().id();
    *TEST_HOOK.write().unwrap() = Some(Arc::new(move |step, from, to| {
        if std::thread::current().id() == thread { hook(step, from, to) } else { Ok(()) }
    }));
    run()
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_substituted_source_stays_listed_through_replay() {
    let (c, root, id) = fixture(true);
    let old = root.join("old-upload");
    let saved = old.clone();
    let out = at_move(Arc::new(move |step, from, _| {
        if step == "shfs-renaming" {
            fs::rename(from, &saved)?;
            fs::write(from, b"new upload")?;
        }
        Ok(())
    }), || trash(&c.app, "car", &[id], "manual").unwrap());
    assert!(out.moved.is_empty() && out.partial.len() == 1, "{out:?}");
    let id = out.partial[0]["itemId"].as_str().unwrap();
    reconcile(&c.app, "car").unwrap();
    let row = c.app.core.db().bin_item(id).unwrap().unwrap();
    assert!(row.held());
    assert!(delete_forever(&c.app, id).is_err());
    assert_eq!(fs::read(old).unwrap(), clip());
    assert_eq!(fs::read(root.join(&row.files[0].bin_rel)).unwrap(), b"new upload");
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_occupied_private_destination_keeps_both_files() {
    let (c, root, id) = fixture(true);
    let out = at_move(Arc::new(|step, _, to| {
        if step == "rename-noreplace" {
            fs::write(to, b"unexpected destination")?;
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok(())
    }), || trash(&c.app, "car", &[id], "manual").unwrap());
    assert!(out.moved.is_empty() && out.partial.len() == 1, "{out:?}");
    reconcile(&c.app, "car").unwrap();
    let row = c.app.core.db().bin_item(out.partial[0]["itemId"].as_str().unwrap()).unwrap().unwrap();
    assert!(row.held());
    assert_eq!(fs::read(root.join(CLIP)).unwrap(), clip());
    assert_eq!(fs::read(root.join(&row.files[0].bin_rel)).unwrap(), b"unexpected destination");
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_private_item_cannot_be_reused_or_redirected() {
    let (_c, root, _) = fixture(true);
    let fresh = PrivateItem::prepare(&root, "fixture-id").unwrap().unwrap();
    assert_eq!(PrivateItem::prepare(&root, "fixture-id").err().unwrap().kind(), io::ErrorKind::AlreadyExists);
    let path = root.join(BIN_DIR).join("fixture-id");
    fs::rename(&path, path.with_file_name("displaced")).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(fresh.destination(&root, &format!("{BIN_DIR}/fixture-id/nested/clip.binned")).is_err());
    assert!(!path.join("nested").exists());
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_other_unsupported_errnos_still_use_no_clobber_links() {
    let (c, root, id) = fixture(true);
    let path = root.join(CLIP);
    let reader = Reader::open(&path);
    let item = at_move(Arc::new(|step, _, _| {
        if step == "rename-noreplace" { return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP)); }
        Ok(())
    }), || binned(&c, id));
    assert_eq!(hidden(path.parent().unwrap()).len(), 1, "plain rename was used outside EINVAL");
    assert_eq!(fs::read(root.join(&item.files[0].bin_rel)).unwrap(), clip());
    reader.close();
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_trash_renames_the_open_inode_without_hiding_it() {
    let (c, root, id) = fixture(true);
    let source = root.join(CLIP);
    let reader = Reader::open(&source);
    let before = source.metadata().unwrap();
    let item = binned(&c, id);
    let landed = root.join(&item.files[0].bin_rel).metadata().unwrap();
    assert_eq!((landed.dev(), landed.ino(), landed.len(), landed.modified().unwrap()),
        (before.dev(), before.ino(), before.len(), before.modified().unwrap()));
    assert!(!source.exists() && hidden(source.parent().unwrap()).is_empty() && !item.held());
    reader.close();
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_delete_with_reader_counts_member_and_later_prunes_folder() {
    let (c, root, id) = fixture(true);
    let item = binned(&c, id);
    let path = root.join(&item.files[0].bin_rel);
    let dir = path.parent().unwrap();
    let reader = Reader::open(&path);
    let receipt = delete_receipt(&c.app, &item.id).unwrap();
    assert_eq!(receipt["bytes"], clip().len() as u64);
    assert_eq!(receipt["readerHeld"], 1);
    assert_eq!(receipt["verification"]["metadata"], 1);
    assert!(!path.exists() && c.app.core.db().bin_item(&item.id).unwrap().is_none());
    let names = hidden(dir);
    assert_eq!(names.len(), 1);
    assert_eq!(fs::read(&names[0]).unwrap(), clip());
    reconcile(&c.app, "car").unwrap();
    assert!(names[0].exists());
    reader.close();
    reconcile(&c.app, "car").unwrap();
    assert!(!root.join(BIN_DIR).join(item.id).exists());
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_delete_without_a_reader_has_no_deferred_space() {
    let (c, root, id) = fixture(true);
    let item = binned(&c, id);
    let receipt = empty(&c.app, Some("car"), &[item.id.clone()]).unwrap();
    assert_eq!(receipt["deleted"], 1, "{receipt}");
    assert!(receipt.get("readerHeld").is_none(), "{receipt}");
    reconcile(&c.app, "car").unwrap();
    assert!(!root.join(BIN_DIR).join(item.id).exists());
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_delete_rejects_an_ordinary_hidden_spelling() {
    let (c, root, id) = fixture(true);
    let mut item = binned(&c, id);
    let path = root.join(&item.files[0].bin_rel);
    let other = path.with_file_name(".fuse_hidden7654321012345678");
    fs::hard_link(&path, &other).unwrap();
    // Even a valid current metadata proof does not identify that link as a reader.
    let j = item.files[0].journal.as_mut().unwrap();
    j.proof = Proof::from_stat(&path.metadata().unwrap(), false).unwrap();
    checkpoint(&c.app, &item).unwrap();
    assert!(delete_receipt(&c.app, &item.id).is_err(), "ordinary link counted as release");
    reconcile(&c.app, "car").unwrap();
    assert!(c.app.core.db().bin_item(&item.id).unwrap().unwrap().held());
    assert_eq!(fs::read(other).unwrap(), clip());
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_missing_unlink_receipt_does_not_settle_from_absence() {
    let (c, root, id) = fixture(true);
    let item = binned(&c, id);
    let path = root.join(&item.files[0].bin_rel);
    let reader = Reader::open(&path);
    c.db.conn().execute_batch("CREATE TRIGGER lost_receipt BEFORE UPDATE ON bin_items
        WHEN json_extract(NEW.files,'$[0].journal.location')='deleted'
        BEGIN SELECT RAISE(ABORT,'generated interruption'); END;").unwrap();
    assert!(delete_receipt(&c.app, &item.id).is_err());
    c.db.conn().execute_batch("DROP TRIGGER lost_receipt").unwrap();
    assert!(!path.exists());
    reader.close();
    reconcile(&c.app, "car").unwrap();
    let row = c.app.core.db().bin_item(&item.id).unwrap().unwrap();
    assert!(row.held());
    assert_eq!(row.files[0].location(), Location::Unknown);
    assert!(delete_receipt(&c.app, &item.id).is_err());
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_restore_and_put_back_witness_only_the_bin_source() {
    for rollback in [false, true] {
        let (c, root, id) = fixture(true);
        let mut item = binned(&c, id);
        let path = root.join(&item.files[0].bin_rel);
        let reader = Reader::open(&path);
        fs::write(root.join(CLIP), b"new upload").unwrap();
        if rollback {
            put_back(&root, &mut item.files);
            assert_eq!(item.files[0].location(), Location::Bin);
        } else {
            assert_eq!(restore(&c.app, &item.id).unwrap()["conflicts"], 1);
        }
        assert_eq!(fs::read(root.join(CLIP)).unwrap(), b"new upload");
        fs::remove_file(root.join(CLIP)).unwrap();
        if rollback {
            put_back(&root, &mut item.files);
            assert_eq!(item.files[0].location(), Location::Footage);
        } else {
            let out = restore(&c.app, &item.id).unwrap();
            assert_eq!(out["restored"], 1, "{out}");
        }
        assert!(!path.exists());
        assert_eq!(fs::read(root.join(CLIP)).unwrap(), clip());
        assert_eq!(hidden(path.parent().unwrap()).len(), 1);
        assert!(hidden(root.join(CLIP).parent().unwrap()).is_empty());
        reader.close();
    }
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_unreadable_withdrawal_witness_stays_held_even_after_restart() {
    for rollback in [false, true] {
        let (c, root, id) = fixture(true);
        let mut item = binned(&c, id);
        let path = root.join(&item.files[0].bin_rel);
        let reader = Reader::open(&path);
        at_move(Arc::new(|step, _, _| {
            if step == "fuse-hidden-entry" { return Err(io::Error::from_raw_os_error(libc::EIO)); }
            Ok(())
        }), || {
            if rollback {
                put_back(&root, &mut item.files);
                checkpoint(&c.app, &item).unwrap();
            } else {
                let out = restore(&c.app, &item.id).unwrap();
                assert_eq!(out["restored"], 0, "{out}");
                assert_eq!(out["failed"], 1);
                assert!(!out["error"].as_str().unwrap().contains("Close the reader"));
            }
        });
        reader.close();
        reconcile(&c.app, "car").unwrap();
        let row = c.app.core.db().bin_item(&item.id).unwrap().unwrap();
        assert!(row.held());
        assert_eq!(row.files[0].location(), Location::Unknown);
        assert_eq!(fs::read(root.join(CLIP)).unwrap(), clip());
    }
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_interrupted_put_back_never_replays_as_trash() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let (c, root, _) = fixture(true);
    let second = CLIP.replace("-front", "-back");
    fs::write(root.join(&second), clip()).unwrap();
    let id = c.app.scan_now("car", false).unwrap().recordings[0].id.clone();
    let attempts = AtomicU32::new(0);
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        at_move(Arc::new(move |step, from, _| {
            if step == "rename-noreplace" && from.extension().is_some_and(|s| s == "mp4")
                && attempts.fetch_add(1, Ordering::SeqCst) == 1 {
                return Err(io::Error::from_raw_os_error(libc::ENOSPC));
            }
            if step == "withdrawing-name" && from.extension().is_some_and(|s| s == "binned") {
                panic!("generated stop after put-back publication");
            }
            Ok(())
        }), || trash(&c.app, "car", &[id], "manual").unwrap());
    }));
    assert!(cut.is_err());
    let item = c.app.core.db().bin_items(Some("car")).unwrap().remove(0);
    let published = item.files.iter().find(|f| root.join(&f.bin_rel).exists()).unwrap();
    assert!(root.join(&published.rel).is_file());
    assert!(matches!(published.journal.as_ref().unwrap().intent, Intent::Restore { .. }), "put-back direction was lost");
    reconcile(&c.app, "car").unwrap();
    assert_eq!(fs::read(root.join(&published.rel)).unwrap(), clip());
    let out = at_move(Arc::new(|step, _, _| {
        // Some clients reject the flag before checking whether the target exists.
        if step == "rename-noreplace" { return Err(io::Error::from_raw_os_error(libc::EINVAL)); }
        Ok(())
    }), || restore(&c.app, &item.id).unwrap());
    assert_eq!(out["remaining"], 0, "{out}");
    assert!(root.join(CLIP).is_file() && root.join(second).is_file());
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_replay_does_not_substitute_a_lookalike_for_a_lost_reader_witness() {
    let (c, root, id) = fixture(true);
    let mut item = binned(&c, id);
    let member = &mut item.files[0];
    member.journal.as_mut().unwrap().intent = Intent::Restore { to: CLIP.into() };
    let bin = root.join(&member.bin_rel);
    checkpoint(&c.app, &item).unwrap();
    fs::hard_link(&bin, root.join(CLIP)).unwrap();
    let impostor = bin.with_file_name(".fuse_hidden1234567812345678");
    fs::rename(&bin, &impostor).unwrap();
    reconcile(&c.app, "car").unwrap();
    let row = c.app.core.db().bin_item(&item.id).unwrap().expect("absence was accepted as a reader receipt");
    assert!(row.held());
    assert_eq!(fs::read(impostor).unwrap(), clip());
    assert_eq!(fs::read(root.join(CLIP)).unwrap(), clip());
}

fn interrupted_pair(mounted: bool, extra: bool, after_close: &str) {
    let (c, root, _) = fixture(mounted);
    let rec = c.app.state_of("car").unwrap();
    let id = item_id();
    let anchor = journal::Root::open(&c.app.vehicle("car").unwrap()).unwrap();
    let files = plan_recording(&anchor.path, &anchor.store, &id, &rec.recordings[0], &rec, None).unwrap();
    let bin = root.join(&files[0].bin_rel);
    let source = root.join(CLIP);
    let reader = mounted.then(|| Reader::open(&source));
    let item = BinItem { id: id.clone(), vehicle_id: "car".into(), label: "generated".into(), category: "Recent".into(),
        start_at: None, bytes: files[0].size, files, trashed_at: 1.0, reason: "manual".into() };
    c.app.core.db().add_bin_item(&item).unwrap();
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::hard_link(&source, &bin).unwrap(); // stop after link, before unlink and its ctime checkpoint
    if extra { fs::hard_link(&source, root.join("third-name")).unwrap(); }
    if !extra && !mounted {
        set_protected(&c.app, "car", &[CLIP.into()], true).unwrap();
        reconcile(&c.app, "car").unwrap();
        assert!(source.exists(), "replay withdrew a newly protected recording");
        set_protected(&c.app, "car", &[CLIP.into()], false).unwrap();
    }
    reconcile(&c.app, "car").unwrap();
    let row = c.app.core.db().bin_item(&id).unwrap().unwrap();
    assert_eq!(source.exists(), extra, "replay must settle exactly the recorded two-name inode");
    assert_eq!(row.held(), extra);
    assert_eq!(fs::read(&bin).unwrap(), clip());
    if let Some(reader) = reader {
        assert_eq!(hidden(source.parent().unwrap()).len(), usize::from(!extra));
        reader.close();
        if after_close == "delete" {
            let receipt = delete_receipt(&c.app, &id).unwrap();
            assert_eq!(receipt["bytes"], clip().len() as u64);
            assert_eq!(receipt["verification"]["sha256"], 1);
        } else if !extra {
            let mtime = bin.metadata().unwrap().modified().unwrap();
            let mut bytes = clip().to_vec();
            if after_close == "replace inode" {
                let other = root.join("new-inode");
                fs::write(&other, &bytes).unwrap();
                fs::rename(other, &bin).unwrap();
            } else {
                bytes[0] ^= 1;
                fs::write(&bin, &bytes).unwrap();
            }
            fs::File::options().write(true).open(&bin).unwrap().set_modified(mtime).unwrap();
            assert!(delete_receipt(&c.app, &id).is_err());
            assert_eq!(fs::read(bin).unwrap(), bytes);
        }
    }
}

#[test]
fn rb51c_replay_settles_only_the_recorded_two_name_inode() {
    interrupted_pair(false, true, "");
    interrupted_pair(false, false, "");
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_replay_witnesses_the_reader_in_the_footage_folder() {
    for after in ["delete", "change bytes", "replace inode"] {
        interrupted_pair(true, false, after);
    }
}
