use super::*;

const FOLDER: &str = "TeslaCam/SavedClips/2026-10-01_10-00-00";
const NAMES: [&str; 8] = [
    "2026-10-01_09-59-00-back.mp4",
    "2026-10-01_09-59-00-front.mp4",
    "2026-10-01_09-59-00-left_pillar.mp4",
    "2026-10-01_09-59-00-left_repeater.mp4",
    "2026-10-01_09-59-00-right_pillar.mp4",
    "2026-10-01_09-59-00-right_repeater.mp4",
    "event.json",
    "thumb.png",
];

fn event() -> (OnCore, PathBuf, String) {
    let (c, root) = footage_root(Some("fuse.shfs"));
    let dir = root.join(FOLDER);
    fs::create_dir_all(&dir).unwrap();
    for name in &NAMES[..6] {
        fs::write(dir.join(name), clip()).unwrap();
    }
    fs::write(dir.join("event.json"), b"{}").unwrap();
    let thumb = Command::new("ffmpeg").args([
        "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=32x32:r=1", "-frames:v", "1",
    ]).arg(dir.join("thumb.png")).output().unwrap();
    assert!(thumb.status.success(), "{}", String::from_utf8_lossy(&thumb.stderr));
    let inv = c.app.scan_now("car", false).unwrap();
    assert_eq!(inv.recordings.len(), 1);
    let rec = &inv.recordings[0];
    let expected = NAMES.map(|name| format!("{FOLDER}/{name}"));
    assert!(rec.files().map(|(rel, _)| rel).eq(expected.iter().map(String::as_str)));
    (c, root, rec.id.clone())
}

fn trash_with_reader(index: usize, link_fallback: bool) {
    let (c, root, id) = event();
    let dir = root.join(FOLDER);
    let before = NAMES.map(|name| {
        let path = dir.join(name);
        (path.metadata().unwrap().ino(), fs::read(path).unwrap())
    });
    let reader = Reader::open(&dir.join(NAMES[index]));
    let item = if link_fallback {
        at_move(Arc::new(|step, _, _| {
            if step == "rename-noreplace" { return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP)); }
            Ok(())
        }), || binned(&c, id))
    } else {
        binned(&c, id)
    };
    assert_eq!(item.files.len(), 8);
    assert_eq!(item.locations(), json!({"footage":0,"bin":8,"unknown":0,"deleted":0}));
    assert!(!item.held());
    for (name, (ino, bytes)) in NAMES.into_iter().zip(before) {
        assert_eq!(dir.join(name).symlink_metadata().unwrap_err().kind(), io::ErrorKind::NotFound);
        let landed = root.join(BIN_DIR).join(&item.id).join(FOLDER).join(format!("{name}.binned"));
        assert_eq!(landed.metadata().unwrap().ino(), ino, "{name}");
        assert_eq!(fs::read(landed).unwrap(), bytes, "{name}");
    }
    reader.close();
    assert!(fs::read_dir(dir).map_or_else(|e| e.kind() == io::ErrorKind::NotFound, |mut entries| entries.next().is_none()));
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_reader_on_first_event_member() {
    trash_with_reader(0, false);
    trash_with_reader(0, true);
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_reader_after_first_event_member() {
    trash_with_reader(1, false);
    trash_with_reader(1, true);
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_listing_a_withdrawn_reader_name_requires_a_fresh_lookup() {
    let (c, root, id) = event();
    let dir = root.join(FOLDER);
    let reader = Reader::open(&dir.join(NAMES[1]));
    std::os::unix::fs::symlink(NAMES[1], dir.parent().unwrap().join(".s6-test-stale-dirent")).unwrap();
    let observed = dir.clone();
    let item = at_move(Arc::new(move |step, from, _| {
        if step == "shfs-renaming" && from.ends_with(NAMES[2]) {
            assert!(fs::read_dir(&observed)?.any(|e| e.unwrap().file_name() == NAMES[1]));
            assert_eq!(observed.join(NAMES[1]).symlink_metadata().unwrap_err().kind(), io::ErrorKind::NotFound);
        }
        Ok(())
    }), || binned(&c, id));
    assert_eq!(item.files.len(), 8);
    assert!(!item.held() && NAMES.iter().all(|name| !dir.join(name).exists()));
    reader.close();
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_reoccupied_moved_name_is_preserved_and_held() {
    let (c, root, id) = event();
    let dir = root.join(FOLDER);
    let occupied = dir.join(NAMES[0]);
    let out = at_move(Arc::new(move |step, from, _| {
        if step == "shfs-renaming" && from.ends_with(NAMES[1]) {
            fs::write(&occupied, b"new upload")?;
        }
        Ok(())
    }), || trash(&c.app, "car", &[id], "manual").unwrap());
    assert_eq!(out.partial.len(), 1, "{out:?}");
    let item_id = out.partial[0]["itemId"].as_str().unwrap();
    let out = restore(&c.app, item_id).unwrap();
    assert_eq!(out["conflicts"], 1, "{out}");
    assert_eq!(out["remaining"], 1);
    let item = c.app.core.db().bin_item(item_id).unwrap().unwrap();
    assert!(item.held());
    assert_eq!(fs::read(root.join(&item.files[0].bin_rel)).unwrap(), clip());
    assert_eq!(fs::read(dir.join(NAMES[0])).unwrap(), b"new upload");
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_new_sidecar_stops_before_the_next_move_and_one_restore_puts_back_the_split() {
    let (c, root, id) = event();
    let dir = root.join(FOLDER);
    let reader = Reader::open(&dir.join(NAMES[1]));
    let new_file = dir.join("new-sidecar.json");
    let out = at_move(Arc::new(move |step, from, _| {
        if step == "shfs-renaming" && from.ends_with(NAMES[0]) {
            fs::write(&new_file, b"new upload")?;
        }
        // Keep the split observable by denying the automatic rollback.
        if step == "rename-noreplace" && from.extension().is_some_and(|ext| ext == "binned") {
            return Err(io::Error::from_raw_os_error(libc::EBUSY));
        }
        Ok(())
    }), || trash(&c.app, "car", std::slice::from_ref(&id), "manual").unwrap());
    assert_eq!(out.partial.len(), 1, "{out:?}");
    let part = &out.partial[0];
    assert_eq!(part["locations"], json!({"footage":7,"bin":1,"unknown":0,"deleted":0}));
    assert!(!dir.join(NAMES[0]).exists() && NAMES[1..].iter().all(|name| dir.join(name).exists()));
    let item_id = part["itemId"].as_str().unwrap();
    let retry = trash(&c.app, "car", &[id], "manual").unwrap();
    assert!(retry.partial.iter().any(|part| part["itemId"] == item_id), "{retry:?}");
    let restored = restore(&c.app, item_id).unwrap();
    assert_eq!((restored["restored"].as_u64(), restored["remaining"].as_u64()), (Some(1), Some(0)), "{restored}");
    assert!(NAMES.iter().all(|name| dir.join(name).is_file()));
    assert_eq!(fs::read(dir.join("new-sidecar.json")).unwrap(), b"new upload");
    assert!(c.app.core.db().bin_items(Some("car")).unwrap().is_empty());
    reader.close();
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_one_restore_from_an_interrupted_checkpoint_without_a_scan() {
    let (c, root, id) = event();
    let dir = root.join(FOLDER);
    let reader = Reader::open(&dir.join(NAMES[0]));
    let stop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        at_move(Arc::new(|step, from, _| {
            if step == "shfs-renaming" && from.ends_with(NAMES[1]) {
                panic!("generated interruption after the first checkpoint");
            }
            Ok(())
        }), || trash(&c.app, "car", std::slice::from_ref(&id), "manual").unwrap())
    }));
    assert!(stop.is_err() && !dir.join(NAMES[0]).exists());
    let items = list(&c.app, Some("car")).unwrap();
    assert_eq!(items.len(), 1);
    let item_id = items[0]["id"].as_str().unwrap();
    let retry = trash(&c.app, "car", &[id], "manual").unwrap();
    let out = restore(&c.app, item_id).unwrap();
    assert!(retry.partial.iter().any(|part| part["itemId"] == item_id), "{retry:?}");
    assert_eq!((out["restored"].as_u64(), out["remaining"].as_u64()), (Some(1), Some(0)), "{out}");
    assert!(NAMES.iter().all(|name| dir.join(name).is_file()));
    assert!(c.app.core.db().bin_item(item_id).unwrap().is_none());
    reader.close();
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_interrupted_link_put_back_preserves_the_open_footage_name() {
    for extra_link in [false, true] {
        let (c, root, id) = event();
        let source = root.join(FOLDER).join(NAMES[0]);
        let reader = Reader::open(&source);
        let stop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            at_move(Arc::new(|step, _, _| {
                if step == "rename-noreplace" { return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP)); }
                if step == "withdrawing-name" { panic!("generated interruption after publishing the bin link"); }
                Ok(())
            }), || trash(&c.app, "car", &[id], "manual").unwrap())
        }));
        assert!(stop.is_err());
        let item = c.app.core.db().bin_items(Some("car")).unwrap().remove(0);
        let bin = root.join(&item.files[0].bin_rel);
        assert_eq!(source.metadata().unwrap().ino(), bin.metadata().unwrap().ino());
        let third = root.join("third-name");
        if extra_link { fs::hard_link(&source, &third).unwrap(); }
        let out = restore(&c.app, &item.id).unwrap();
        if extra_link {
            assert_eq!(out["remaining"], 1, "{out}");
            assert!(third.exists() && bin.exists() && c.app.core.db().bin_item(&item.id).unwrap().unwrap().held());
        } else {
            assert_eq!(out["remaining"], 0, "{out}");
            assert!(!bin.exists() && c.app.core.db().bin_item(&item.id).unwrap().is_none());
        }
        assert!(source.is_file() && hidden(source.parent().unwrap()).is_empty(), "the reader's public name was withdrawn");
        reader.close();
    }
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_interrupted_put_back_keeps_even_the_last_landing_held() {
    let (c, root, id) = fixture(true);
    c.db.conn().execute_batch("CREATE TRIGGER lost_finish BEFORE UPDATE ON bin_items
        WHEN json_extract(NEW.files,'$[0].journal.intent')='idle'
        BEGIN SELECT RAISE(ABORT,'generated stop at final trash checkpoint'); END;").unwrap();
    assert!(trash(&c.app, "car", &[id], "manual").is_err());
    let item = c.app.core.db().bin_items(Some("car")).unwrap().remove(0);
    assert!(item.files[0].pending && !root.join(CLIP).exists());
    let bin = root.join(&item.files[0].bin_rel);
    assert_eq!(fs::read(&bin).unwrap(), clip());
    c.db.conn().execute_batch("DROP TRIGGER lost_finish;
        CREATE TRIGGER lost_reverse BEFORE UPDATE ON bin_items
        WHEN json_type(NEW.files,'$[0].journal.intent.restore') IS NOT NULL
        BEGIN SELECT RAISE(ABORT,'generated stop before the first restore'); END;").unwrap();
    assert!(restore(&c.app, &item.id).is_err());
    reconcile(&c.app, "car").unwrap();
    assert!(c.app.core.db().bin_item(&item.id).unwrap().unwrap().held(), "a put-back was released to automatic expiry");
    assert!(with_lock(&c.app, "car", || delete_for_policy(&c.app, "car", &item.id)).is_err());
    c.db.conn().execute_batch("DROP TRIGGER lost_reverse").unwrap();
    assert_eq!(restore(&c.app, &item.id).unwrap()["remaining"], 0);
    assert_eq!(fs::read(root.join(CLIP)).unwrap(), clip());
    assert!(!bin.exists());
}

#[test]
#[ignore = "run on the fuse-hidden.sh shfs subtype with S6_FUSE_FALLBACK=1"]
fn rb51c_shfs_rb51d_event_check_counts_a_member_put_back_out_of_order() {
    let (c, root, _) = event();
    let inv = c.app.state_of("car").unwrap();
    let rec = &inv.recordings[0];
    let anchor = journal::Root::open(&c.app.vehicle("car").unwrap()).unwrap();
    let id = item_id();
    let mut files = plan_recording(&anchor.path, &anchor.store, &id, rec, &inv, None).unwrap();
    let private = PrivateItem::prepare(&anchor.path, &id).unwrap();
    for file in &mut files[..2] {
        move_member(&anchor.path, file, private.as_ref()).unwrap();
        file.journal.as_mut().unwrap().location = Location::Bin;
    }
    put_back(&anchor.path, &mut files[..1]);
    assert_eq!((files[0].location(), files[1].location()), (Location::Footage, Location::Bin));
    check_event(&anchor.path, rec, &files).unwrap();
    fs::remove_file(root.join(&files[0].rel)).unwrap();
    assert!(check_event(&anchor.path, rec, &files).is_err(), "the put-back member must still be in Footage");
}
