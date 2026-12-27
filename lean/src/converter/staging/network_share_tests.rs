//! Generated files on a local filesystem. The hooks supply client behaviours
//! that require a NAS or an independently opened Windows handle to reproduce.
use super::fuse_hidden_tests::with_hook;
use super::*;
use crate::converter::mount_place::{mnt_id, Table};

fn mounts(fs: &str) -> Option<Table> {
    let id = mnt_id(&std::env::temp_dir())?;
    Table::parse(format!("{id} 1 0:1 / / rw - {fs} generated rw\n"))
}

fn network_mounts() -> Option<Table> { mounts("nfs4") }

fn network_env(tag: &str) -> Env {
    let mut env = setup(tag);
    env.tx.read_mounts = network_mounts;
    env.tx.checked_mounts.emulate_no_exchange(&env.footage);
    env
}

#[test]
fn network_share_checks_a_replace_clip_through_a_linked_source_root() {
    let env = network_env("linked-root");
    let root = env.root.join("car");
    std::os::unix::fs::symlink(&env.footage, &root).unwrap();
    let source = root.join(Path::new(&env.source).file_name().unwrap());
    let probed = Arc::new(AtomicBool::new(false));
    let seen = probed.clone();
    with_hook(
        Arc::new(move |step, _, _| {
            if step == "probe-reopen" { seen.store(true, Ordering::SeqCst); }
            Ok(())
        }),
        || env.tx.check_replacement_storage(JOB, &s(&root), &s(&source)).unwrap(),
    );
    assert!(probed.load(Ordering::SeqCst));
    assert_eq!(fs::read(&source).unwrap(), env.original);
    assert_eq!(env.names().len(), 1);
}

fn as_nfs(f: impl FnOnce()) {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            owned::fuse_links::EMULATE_NFS.with(|n| n.set(false));
        }
    }
    let _restore = Restore;
    owned::fuse_links::EMULATE_NFS.with(|n| n.set(true));
    f();
}

// While the reader holds the old dentry the NFS client gives that dentry
// a hidden name. Re-create the ordinary link for the real unlink syscall
// in this test. An ordinary hard link alone does not move the held dentry.
fn silly_rename(from: &Path, hidden: &Path) -> io::Result<()> {
    fs::rename(from, hidden)?;
    fs::hard_link(hidden, from)
}

#[test]
fn network_share_nfs_last_unlink_accounts_for_the_held_reader() {
    as_nfs(|| {
        let env = network_env("nfs-reader");
        let reader = File::open(&env.source).unwrap();
        let hidden = env.footage.join(".nfs000000000000004200000001");
        let alias = hidden.clone();
        with_hook(
            Arc::new(move |event, from, q| {
                if event == "unlinking"
                    && from.parent() == alias.parent()
                    && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-")
                {
                    silly_rename(q, &alias)?;
                }
                Ok(())
            }),
            || {
                let result = env.tx.replace_original(&env.op(&env.recorder())).unwrap();
                assert!(result.owned_paths.is_empty());
            },
        );
        assert_eq!(fs::read(&hidden).unwrap(), env.original);
        assert_eq!(reader.metadata().unwrap().nlink(), 1);
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
        drop(reader);
        fs::remove_file(hidden).unwrap(); // the simulated client closes its last reader
        assert_eq!(env.names().len(), 1);
    });
}

#[test]
fn network_share_nfs_reader_from_a_link_based_move_requires_the_displacement_receipt() {
    as_nfs(|| {
        let env = network_env("nfs-fallback");
        let reader = File::open(&env.source).unwrap();
        let source = PathBuf::from(&env.source);
        let hidden = env.footage.join(".nfs0123456789abcdef00000001");
        let alias = hidden.clone();
        with_hook(
            Arc::new(move |step, from, _| {
                if from == source && step == "rename-noreplace" {
                    return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP));
                }
                if from == source && step == "withdrawing-name" {
                    silly_rename(from, &alias)?;
                }
                Ok(())
            }),
            || {
                env.tx.replace_original(&env.op(&env.recorder())).unwrap();
            },
        );
        assert_eq!(reader.metadata().unwrap().nlink(), 1);
        assert_eq!(fs::read(hidden).unwrap(), env.original);
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
    });
}

#[test]
fn network_share_reader_receipt_survives_restart_and_a_stale_attribute_sample() {
    as_nfs(|| {
        let env = network_env("nfs-restart");
        let reader = File::open(&env.source).unwrap();
        let alias = env.footage.join(".nfs000000000000004300000002");
        let hidden = alias.clone();
        let stale = Arc::new(AtomicBool::new(false));
        let retried = stale.clone();
        let crash = with_hook(
            Arc::new(move |event, from, q| {
                if event == "fuse-hidden-entry" && from == hidden && !stale.swap(true, Ordering::SeqCst) {
                    return Err(io::Error::from_raw_os_error(libc::ESTALE));
                }
                if from.parent() == hidden.parent() && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-") {
                    if event == "unlinking" {
                        silly_rename(q, &hidden)?;
                    }
                    if event == "removed-before-dir-sync" {
                        panic!("stop before the completed-unlink receipt");
                    }
                }
                Ok(())
            }),
            || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&env.recorder())))),
        );
        assert!(crash.is_err() && retried.load(Ordering::SeqCst));
        assert!(restart_replacement(&env, "reader-receipt").ends_with(":complete"));
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
        assert_eq!(fs::read(&alias).unwrap(), env.original);
        assert_eq!(reader.metadata().unwrap().nlink(), 1);
    });
}

#[test]
fn network_share_recovery_rechecks_storage_before_touching_a_recorded_backup() {
    let env = network_env("network-restart");
    let rec = |v: &Value| {
        env.recorder()(v)?;
        if v["phase"] == "final-validated" {
            panic!("stop with the original backed up");
        }
        Ok(())
    };
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&rec))));
    assert!(cut.is_err());
    let before = env.names();
    with_hook(
        Arc::new(|step, _, _| {
            if step == "probe-reopen" {
                return Err(io::Error::from_raw_os_error(libc::ESTALE));
            }
            Ok(())
        }),
        || assert!(restart_replacement(&env, "storage-changed").ends_with(":park")),
    );
    assert_eq!(env.names(), before);
    assert!(Path::new(&env.artifact.path).is_file());
    assert!(restart_replacement(&env, "storage-restored").ends_with(":complete"));
    assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
}

#[test]
fn network_share_recovers_after_every_replacement_record() {
    as_nfs(|| check_replacement_crashes(network_env));
}

#[test]
fn network_share_restart_keeps_unrecorded_nfs_reader_evidence() {
    as_nfs(|| {
        let env = network_env("nfs-no-receipt");
        let reader = File::open(&env.source).unwrap();
        let hidden = env.footage.join(".nfsabcdef0000000002");
        let alias = hidden.clone();
        let cut = with_hook(
            Arc::new(move |step, from, q| {
                if step == "unlinking"
                    && from.parent() == alias.parent()
                    && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-")
                {
                    silly_rename(q, &alias)?;
                }
                if step == "unlinked-before-observation"
                    && from.parent() == alias.parent()
                    && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-")
                {
                    panic!("stop before the reader observation");
                }
                Ok(())
            }),
            || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&env.recorder())))),
        );
        assert!(cut.is_err());
        assert!(restart_replacement(&env, "no-reader-receipt").ends_with(":park"));
        assert_eq!(fs::read(&hidden).unwrap(), env.original);
        assert_eq!(reader.metadata().unwrap().nlink(), 1);
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
        assert!(Path::new(&env.artifact.path).exists());
    });
}

#[test]
fn network_share_rechecks_a_same_size_candidate_on_a_coarse_clock() {
    let env = network_env("coarse-clock");
    let rec = env.recorder();
    let p = env.tx.prepare_replacement(&env.op(&rec)).unwrap();
    let candidate = env.candidate();
    let timestamp = fs::metadata(&candidate).unwrap().modified().unwrap();
    let mut changed = env.conversion.clone();
    changed[0] ^= 1;
    let file = File::options().write(true).open(&candidate).unwrap();
    file.write_all_at(&changed, 0).unwrap();
    file.set_modified(timestamp).unwrap(); // two writes with the same reported mtime
    drop(file);
    assert!(env.tx.swap_replacement(&Op { prepared: Some(&p), ..env.op(&rec) }).is_err());
    assert_eq!(fs::read(&env.source).unwrap(), env.original);
    assert!(
        !env.writes.lock().unwrap().iter().any(|v| v["phase"] == "original-backed-up"),
        "a changed candidate must be rejected before moving the original"
    );
}

#[test]
fn network_share_rechecks_the_backups_bytes_at_the_last_unlink() {
    let env = network_env("coarse-backup");
    let parent = env.footage.clone();
    let mut changed = env.original.clone();
    changed[0] ^= 1;
    let foreign = changed.clone();
    with_hook(
        Arc::new(move |event, target, quarantine| {
            if event == "unlinking"
                && target.parent() == Some(&parent)
                && target.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-")
            {
                let held = File::options().write(true).open(quarantine)?;
                let stamp = held.metadata()?.modified()?;
                held.write_all_at(&changed, 0)?;
                held.set_modified(stamp)?;
            }
            Ok(())
        }),
        || assert!(env.tx.replace_original(&env.op(&env.recorder())).is_err()),
    );
    assert!(fs::read_dir(&env.footage).unwrap().flatten().any(|e| fs::read(e.path()).ok().as_ref() == Some(&foreign)));
}

#[test]
fn network_share_nfs_last_reader_closes_during_revalidation() {
    as_nfs(|| {
        let env = network_env("closing-reader");
        let hidden = env.footage.join(".nfsabcdef0000000001");
        let alias = hidden.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let observed = closed.clone();
        with_hook(
            Arc::new(move |step, target, q| {
                if step == "unlinking"
                    && target.parent() == alias.parent()
                    && target.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-")
                {
                    silly_rename(q, &alias)?;
                }
                if step == "fuse-hidden-entry" && target == alias && !closed.swap(true, Ordering::SeqCst) {
                    fs::remove_file(&alias)?; // the NFS client closes its last reader
                }
                Ok(())
            }),
            || {
                env.tx.replace_original(&env.op(&env.recorder())).unwrap();
            },
        );
        assert!(observed.load(Ordering::SeqCst));
        assert_eq!(env.names().len(), 1);
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
    });
}

#[test]
fn network_share_nfs_spelling_alone_never_explains_an_extra_link() {
    for name in [".nfs000000000000004200000001", ".nfs", ".nfsnothex", ".fuse_hidden0000000000000042"] {
        as_nfs(|| {
            let env = network_env("nfs-foreign");
            let hidden = env.footage.join(name);
            let alias = hidden.clone();
            with_hook(
                Arc::new(move |event, from, q| {
                    if event == "unlinking"
                        && from.parent() == alias.parent()
                        && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-")
                    {
                        fs::hard_link(q, &alias)?;
                    }
                    Ok(())
                }),
                || assert!(env.tx.replace_original(&env.op(&env.recorder())).is_err()),
            );
            assert_eq!(fs::read(&hidden).unwrap(), env.original);
            assert!(
                env.names().iter().any(|name| {
                    let path = env.footage.join(name);
                    path != hidden && fs::read(path).ok().as_ref() == Some(&env.original)
                }),
                "an unexplained alias appeared before unlink; keep an accountable name for the original"
            );
        });
    }
}

#[test]
fn network_share_keeps_a_known_name_if_an_outside_link_appears_before_unlink() {
    let env = network_env("foreign-share-link");
    let outside = env.root.join("outside");
    let alias = outside.clone();
    let dir = env.footage.clone();
    with_hook(
        Arc::new(move |step, target, q| {
            if step == "unlinking"
                && target.parent() == Some(&dir)
                && target.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-")
            {
                fs::hard_link(q, &alias)?;
            }
            Ok(())
        }),
        || assert!(env.tx.replace_original(&env.op(&env.recorder())).is_err()),
    );
    assert_eq!(fs::read(outside).unwrap(), env.original);
    assert!(env.names().iter().any(|n| fs::read(env.footage.join(n)).ok().as_ref() == Some(&env.original)));
}

#[test]
fn network_share_sharing_denials_defer_only_after_restoring_the_original() {
    for (event, errno) in [
        ("rename-noreplace", libc::EBUSY),
        ("rename-noreplace", libc::ETXTBSY),
        ("rename-noreplace", libc::EACCES),
        ("rename-noreplace", libc::ESTALE),
        ("unlinking", libc::EBUSY),
    ] {
        let env = network_env("sharing-denial");
        let source = PathBuf::from(&env.source);
        let parent = env.footage.clone();
        let fired = Arc::new(AtomicBool::new(false));
        let blocked = fired.clone();
        with_hook(
            Arc::new(move |step, from, _| {
                let victim = from == source
                    || (step == "unlinking"
                        && from.parent() == Some(parent.as_path())
                        && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-"));
                if step == event && victim && !blocked.swap(true, Ordering::SeqCst) {
                    return Err(io::Error::from_raw_os_error(errno));
                }
                Ok(())
            }),
            || {
                let error = env.tx.replace_original(&env.op(&env.recorder())).unwrap_err();
                assert!(fired.load(Ordering::SeqCst));
                assert_eq!(fs::read(&env.source).unwrap(), env.original);
                assert_eq!(error.code, "CLIP_IN_USE", "{event} {errno}: {error:?}");
                assert!(error.rolled_back.is_some());
                assert_eq!(env.names().len(), 1);
            },
        );
    }
}

#[test]
fn network_share_reads_the_saved_clip_back_again_and_a_local_disk_does_not() {
    let kinds: [(fn() -> Option<Table>, bool); 3] = [(|| mounts("ext4"), false), (|| mounts("fuse.shfs"), true), (network_mounts, true)];
    for (read_mounts, again) in kinds {
        let mut env = setup("read-back");
        env.tx.read_mounts = read_mounts;
        READ_BACK.take();
        env.tx.replace_original(&env.op(&env.recorder())).unwrap();
        let read = READ_BACK.take();
        assert!(read.contains(&env.candidate()), "the copy beside the original always is: {read:?}");
        assert_eq!(read.contains(&env.source), again, "{read:?}");
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
    }
}
