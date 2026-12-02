//! A split event folder: replacing an occupied name on the candidate's disk
//! leaves the lower disk's directory entry intact. Moving to an empty name
//! is a normal no-replace move. Both the inode and its links are real.
use super::*;
use crate::converter::mount_place::{mnt_id, Table};

fn split_mounts() -> Option<Table> {
    let id = mnt_id(&std::env::temp_dir()).unwrap_or(19);
    Table::parse(format!("{id} 1 0:71 / / rw - fuse.shfs shfs rw\n"))
}

fn split_env(tag: &str) -> Env {
    let mut env = setup(&format!("split-share-{tag}"));
    env.tx.read_mounts = split_mounts;
    env.tx.checked_mounts.emulate_no_exchange(&env.footage);
    fs::create_dir(env.root.join("lower")).unwrap();
    env
}

fn with_split_share<T>(extra: Option<owned::TestHook>, test: impl FnOnce() -> T) -> T {
    let _hook = OWNED_HOOK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _serial = owned::TEST_HOOK_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) { *owned::TEST_HOOK.write().unwrap() = None; }
    }
    let _clear = Clear;
    let owner = std::thread::current().id();
    *owned::TEST_HOOK.write().unwrap() = Some(Arc::new(move |event, from, to| {
        if std::thread::current().id() != owner { return Ok(()); }
        let Some(dir) = from.parent() else { return Ok(()) };
        let Some(root) = dir.parent() else { return Ok(()) };
        if !root.file_name().is_some_and(|n| n.to_string_lossy().starts_with("lean-staging-split-share-")) {
            return Ok(());
        }
        if event == "replace-after" {
            let name = to.file_name().unwrap();
            let backup = dir.join(format!("BACKUP-{}", name.to_string_lossy()));
            fs::hard_link(backup, root.join("lower").join(name))?;
        } else if event == "quarantined" {
            let lower = root.join("lower").join(from.file_name().unwrap());
            if lower.exists() {
                // Removing the upper entry exposes the surviving lower entry.
                fs::rename(lower, from)?;
            }
        }
        match &extra {
            Some(hook) => hook(event, from, to),
            None => Ok(()),
        }
    }));
    test()
}

#[test]
fn split_share_replaces_a_clip_without_leaving_the_original_on_its_disk() {
    with_split_share(None, || {
        let env = split_env("publish");
        let original = File::open(&env.source).unwrap();
        let rec = env.recorder();
        let journal = |v: &Value| {
            if v["phase"] == "final-validated" {
                assert!(original.metadata().unwrap().nlink() >= 1);
                assert_eq!(fs::read(v["ownedPaths"]["replacementBackup"].as_str().unwrap()).unwrap(), env.original);
                assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
            }
            rec(v)
        };
        let saved = env.tx.replace_original(&env.op(&journal)).unwrap();
        assert_eq!(saved.phase, Some(ReplacementPhase::BackupDeleted));
        assert!(saved.cleanup_pending.is_empty() && saved.owned_paths.is_empty());
        assert_eq!(original.metadata().unwrap().nlink(), 0);
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
        assert_eq!(fs::metadata(&env.source).unwrap().nlink(), 1);
        assert_eq!(env.names().len(), 1);
        assert_eq!(fs::read_dir(env.root.join("lower")).unwrap().count(), 0);
    });
}

#[test]
fn split_share_recovers_before_every_replacement_record() {
    with_split_share(None, || check_replacement_crashes(split_env));
}

// Stop inside the adapter on a share that supports link but not renameat2.
// Its two names and the last durable record are all the new Tx inherits.
fn crash_between_link_and_unlink(point: &'static str) {
    let stopped = Arc::new(AtomicBool::new(false));
    let fired = stopped.clone();
    let hook: owned::TestHook = Arc::new(move |step, from, to| {
        if step == "rename-noreplace" {
            return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP));
        }
        if step == "noreplace-linked" {
            let destination = to.file_name().unwrap().to_string_lossy();
            let here = if destination.starts_with("BACKUP-") { "aside" }
                else if from.file_name().unwrap().to_string_lossy().starts_with("TEMP-") { "publication" }
                else { "quarantine" };
            if here == point && !fired.swap(true, Ordering::SeqCst) {
                panic!("power cut between link and unlink at {point}");
            }
        }
        Ok(())
    });
    with_split_share(Some(hook), || {
        let env = split_env(point);
        let original = File::open(&env.source).unwrap();
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&env.recorder()))));
        assert!(interrupted.is_err() && stopped.load(Ordering::SeqCst));
        let result = check_replacement_restart(&env, &original, point);
        assert!(result.ends_with(":complete"), "{result}");
    });
}

#[test]
fn split_share_recovers_half_of_a_link_based_move_aside() {
    crash_between_link_and_unlink("aside");
}

#[test]
fn split_share_recovers_half_of_a_link_based_publication() {
    crash_between_link_and_unlink("publication");
}

#[test]
fn split_share_recovers_half_of_a_link_based_quarantine() {
    crash_between_link_and_unlink("quarantine");
}

#[test]
fn split_share_link_fallback_keeps_a_file_substituted_between_its_syscalls() {
    let env = split_env("substituted");
    let saved = env.root.join("saved-temporary-name");
    let hook: owned::TestHook = Arc::new(move |step, from, _| {
        if step == "rename-noreplace" {
            return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP));
        }
        if step == "noreplace-linked" && from.file_name().unwrap().to_string_lossy().starts_with("TEMP-") {
            fs::rename(from, &saved)?;
            fs::write(from, b"someone else's file")?;
        }
        Ok(())
    });
    with_split_share(Some(hook), || {
        let rec = env.recorder();
        let p = env.tx.prepare_replacement(&env.op(&rec)).unwrap();
        assert!(env.tx.swap_replacement(&Op { prepared: Some(&p), ..env.op(&rec) }).is_err());
        assert_eq!(fs::read(env.candidate()).unwrap(), b"someone else's file");
        assert_eq!(fs::read(&p.backup).unwrap(), env.original);
    });
}

#[test]
fn split_share_preserves_an_occupied_name_even_with_candidate_bytes() {
    for kind in ["other bytes", "candidate bytes", "symlink"] {
        let env = split_env("occupied");
        let foreign = env.root.join("foreign");
        fs::write(&foreign, &env.conversion).unwrap();
        let rec = env.recorder();
        let journal = |v: &Value| {
            if v["phase"] == "original-backed-up" {
                assert!(!Path::new(&env.source).exists());
                match kind {
                    "symlink" => std::os::unix::fs::symlink(&foreign, &env.source).unwrap(),
                    "candidate bytes" => { fs::copy(&foreign, &env.source).unwrap(); }
                    _ => fs::write(&env.source, b"unrelated").unwrap(),
                }
            }
            rec(v)
        };
        let p = env.tx.prepare_replacement(&env.op(&rec)).unwrap();
        assert!(env.tx.swap_replacement(&Op { prepared: Some(&p), ..env.op(&journal) }).is_err());
        assert_eq!(fs::read(&p.backup).unwrap(), env.original, "{kind}");
        assert_eq!(fs::read(&env.candidate()).unwrap(), env.conversion);
        if kind == "symlink" {
            assert_eq!(fs::read_link(&env.source).unwrap(), foreign);
        } else {
            assert_eq!(fs::read(&env.source).unwrap(), if kind == "candidate bytes" { &env.conversion[..] } else { b"unrelated" });
        }
        assert_eq!(fs::read(foreign).unwrap(), env.conversion);
    }
}

fn check_external_link(victim: &'static str) {
    let env = split_env("real-alias");
    let extra = env.root.join("someone-elses-link");
    let outside = extra.clone();
    let hook: owned::TestHook = Arc::new(move |step, from, to| {
        if victim == "quarantined original" && step == "quarantined" && from.file_name().unwrap().to_string_lossy().starts_with("BACKUP-") {
            fs::hard_link(to, &outside)?;
        }
        Ok(())
    });
    with_split_share(Some(hook), || {
        let rec = env.recorder();
        let journal = |v: &Value| {
            if victim == "candidate" && v["phase"] == "original-backed-up" {
                fs::hard_link(env.candidate(), &extra).unwrap();
            }
            rec(v)
        };
        let result = env.tx.replace_original(&env.op(&journal));
        assert!(result.is_err(), "accepted an external link to the {victim}");
        assert_eq!(fs::read(&env.source).unwrap(), env.original, "{victim}");
        assert_eq!(fs::read(&extra).unwrap(), if victim == "candidate" { env.conversion.as_slice() } else { env.original.as_slice() });
    });
}

#[test]
fn split_share_refuses_a_real_extra_link_to_the_candidate() {
    check_external_link("candidate");
}

#[test]
fn split_share_preserves_a_backup_link_created_before_the_move() {
    let env = split_env("foreign-backup");
    let rec = env.recorder();
    let p = env.tx.prepare_replacement(&env.op(&rec)).unwrap();
    let journal = |v: &Value| {
        if v["phase"] == "candidate-written" {
            fs::hard_link(&env.source, &p.backup).unwrap();
        }
        rec(v)
    };
    assert!(env.tx.swap_replacement(&Op { prepared: Some(&p), ..env.op(&journal) }).is_err());
    assert_eq!(fs::read(&env.source).unwrap(), env.original);
    assert_eq!(fs::read(&p.backup).unwrap(), env.original, "the other writer's name");
    assert_eq!(fs::metadata(&env.source).unwrap().nlink(), 2);
    let original = File::open(&env.source).unwrap();
    assert!(check_replacement_restart(&env, &original, "backup collision").ends_with(":park"));
    assert_eq!(original.metadata().unwrap().nlink(), 2);
}

#[test]
fn split_share_restart_preserves_a_backup_link_created_while_stopped() {
    with_split_share(None, || {
        let env = split_env("stopped-foreign-backup");
        let original = File::open(&env.source).unwrap();
        let rec = env.recorder();
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&|v| {
            rec(v)?;
            if v["phase"] == "candidate-written" { panic!("stop before attempting the backup move"); }
            Ok(())
        }))));
        assert!(stopped.is_err());
        let backup = env.footage.join(format!("BACKUP-{}", Path::new(&env.source).file_name().unwrap().to_string_lossy()));
        fs::hard_link(&env.source, &backup).unwrap();
        let outcome = check_replacement_restart(&env, &original, "foreign link while stopped");
        assert!(outcome.ends_with(":park"), "{outcome}");
        assert_eq!(original.metadata().unwrap().nlink(), 2);
        assert_eq!(fs::read(&env.source).unwrap(), env.original);
        assert_eq!(fs::read(backup).unwrap(), env.original);
    });
}

#[test]
fn split_share_refuses_a_real_extra_link_to_the_quarantined_original() {
    check_external_link("quarantined original");
}

#[test]
fn split_share_restart_accounts_for_the_exact_quarantine_after_the_backup_move() {
    for change in ["mover", "external link", "different bytes"] {
        let env = split_env("restart-quarantine");
        let stopped = Arc::new(AtomicBool::new(false));
        let fired = stopped.clone();
        let hook: owned::TestHook = Arc::new(move |event, from, _| {
            if event == "quarantined" && from.file_name().unwrap().to_string_lossy().starts_with("BACKUP-")
                && !fired.swap(true, Ordering::SeqCst) {
                panic!("stop after the quarantine move");
            }
            Ok(())
        });
        with_split_share(Some(hook), || {
            let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&env.recorder()))));
            assert!(interrupted.is_err() && stopped.load(Ordering::SeqCst));
            let q = env.footage.join(env.names().into_iter().find(|n| n.starts_with(".sentry-owned-remove-")).unwrap());
            let other = env.root.join("other");
            match change {
                "mover" => {
                    fs::copy(&q, &other).unwrap();
                    fs::rename(&other, &q).unwrap();
                }
                "external link" => fs::hard_link(&q, &other).unwrap(),
                _ => fs::write(&q, vec![7; env.original.len()]).unwrap(),
            }
            let held = File::open(&q).unwrap();
            let outcome = check_replacement_restart(&env, &held, change);
            if change == "mover" {
                assert!(outcome.ends_with(":complete"), "{outcome}");
            } else {
                assert!(outcome.ends_with(":park"), "{outcome}");
                assert!(q.exists(), "preserve the disputed file");
                assert_eq!(held.metadata().unwrap().nlink(), if change == "external link" { 2 } else { 1 });
            }
        });
    }
}

#[test]
fn split_share_preserves_the_backup_if_the_final_changes_in_quarantine() {
    let env = split_env("final-guard");
    let src = env.source.clone();
    let wrong = vec![7; env.conversion.len()];
    let changed = wrong.clone();
    let hook: owned::TestHook = Arc::new(move |event, from, _| {
        if event == "quarantined" && from.file_name().unwrap().to_string_lossy().starts_with("BACKUP-") {
            fs::write(&src, &changed)?;
        }
        Ok(())
    });
    with_split_share(Some(hook), || {
        let rec = env.recorder();
        let p = env.tx.prepare_replacement(&env.op(&rec)).unwrap();
        assert!(env.tx.swap_replacement(&Op { prepared: Some(&p), ..env.op(&rec) }).is_err());
        assert_eq!(fs::read(&p.backup).unwrap(), env.original);
        assert_eq!(fs::read(&env.source).unwrap(), wrong);
    });
}

#[test]
fn split_share_cannot_count_a_vanished_backup_as_its_own_last_unlink() {
    let env = split_env("displaced-original");
    let original = File::open(&env.source).unwrap();
    let elsewhere = env.root.join("displaced");
    let rec = env.recorder();
    let journal = |v: &Value| {
        if v["phase"] == "final-validated" {
            fs::rename(v["ownedPaths"]["replacementBackup"].as_str().unwrap(), &elsewhere).unwrap();
        }
        rec(v)
    };
    assert!(env.tx.replace_original(&env.op(&journal)).is_err(), "the backup moved; it was never unlinked");
    assert_eq!(original.metadata().unwrap().nlink(), 1);
    assert_eq!(fs::read(elsewhere).unwrap(), env.original);
    assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
}

#[test]
fn split_share_preserves_the_quarantined_original_when_an_unaccounted_link_appears() {
    let env = split_env("late-link");
    let extra = env.root.join("external");
    let outside = extra.clone();
    let hook: owned::TestHook = Arc::new(move |event, from, q| {
        if event == "unlinking" && from.file_name().unwrap().to_string_lossy().starts_with("BACKUP-") {
            fs::hard_link(q, &outside)?;
        }
        Ok(())
    });
    with_split_share(Some(hook), || {
        let original = File::open(&env.source).unwrap();
        assert!(env.tx.replace_original(&env.op(&env.recorder())).is_err(), "a surviving original was reported deleted");
        let st = original.metadata().unwrap();
        assert_eq!(st.nlink(), 2, "the last recheck preserves the known name as well as the outside link");
        let retained: Vec<_> = fs::read_dir(&env.footage).unwrap().flatten()
            .filter(|e| e.file_name().as_encoded_bytes().starts_with(b".sentry-owned-remove-")).collect();
        assert_eq!(retained.len(), 1);
        assert!(same_identity(&retained[0].metadata().unwrap(), &st));
        assert_eq!(fs::read(retained[0].path()).unwrap(), env.original);
        assert_eq!(fs::read(extra).unwrap(), env.original);
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
    });
}

#[test]
fn split_share_restart_keeps_an_unsettled_backup_when_its_name_disappears() {
    for in_quarantine in [false, true] {
        let env = split_env("lost-name");
        let held = File::open(&env.source).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let fired = stopped.clone();
        let hook: owned::TestHook = Arc::new(move |event, from, _| {
            if in_quarantine && event == "quarantined" && from.file_name().unwrap().to_string_lossy().starts_with("BACKUP-")
                && !fired.swap(true, Ordering::SeqCst) {
                panic!("stop before unlink");
            }
            Ok(())
        });
        with_split_share(Some(hook), || {
            let rec = env.recorder();
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&|v| {
                rec(v)?;
                if !in_quarantine && v["phase"] == "final-validated" { panic!("stop before backup removal"); }
                Ok(())
            }))));
            assert!(run.is_err());
            let prefix = if in_quarantine { ".sentry-owned-remove-" } else { "BACKUP-" };
            let name = env.names().into_iter().find(|name| name.starts_with(prefix)).unwrap();
            let displaced = env.root.join("another-writers-name");
            fs::rename(env.footage.join(name), &displaced).unwrap();
            let outcome = check_replacement_restart(&env, &held, "unsettled backup");
            assert!(outcome.ends_with(":park"), "{outcome}");
            assert_eq!(fs::read(displaced).unwrap(), env.original);
            assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
            assert_eq!(held.metadata().unwrap().nlink(), 1);
            assert!(Path::new(&env.artifact.path).exists());
        });
    }
}

#[test]
fn split_share_restart_retains_the_final_when_power_fails_before_the_unlink_receipt() {
    let env = split_env("no-receipt");
    let held = File::open(&env.source).unwrap();
    let fired = Arc::new(AtomicBool::new(false));
    let stopped = fired.clone();
    let hook: owned::TestHook = Arc::new(move |event, from, _| {
        if event == "removed-before-dir-sync" && from.file_name().unwrap().to_string_lossy().starts_with("BACKUP-")
            && !stopped.swap(true, Ordering::SeqCst) { panic!("stop before acknowledging the last unlink"); }
        Ok(())
    });
    with_split_share(Some(hook), || {
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&env.recorder()))));
        assert!(run.is_err() && fired.load(Ordering::SeqCst));
        assert_eq!(held.metadata().unwrap().nlink(), 0);
        assert!(check_replacement_restart(&env, &held, "no unlink receipt").ends_with(":park"));
        assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
        assert!(Path::new(&env.artifact.path).exists());
    });
}
