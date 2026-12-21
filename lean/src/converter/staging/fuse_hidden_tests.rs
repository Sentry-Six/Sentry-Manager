//! These opt-in cases need a real high-level libfuse passthrough, with
//! stable backing inode numbers and its normal hide-open-files behavior.
use super::*;
use crate::converter::mount_place::{mnt_id, Table};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

fn share() -> PathBuf {
    std::env::var_os("S6_TEST_FUSE_SHARE").expect("set to the scratch libfuse mount").into()
}

fn direct_order() -> Option<Table> {
    // Exercise the rename-over branch on the very same FUSE filesystem.
    let id = mnt_id(&share())?;
    Table::parse(format!("{id} 1 8:1 / / rw - ext4 test rw\n"))
}

fn fixture(tag: &str, link_first: bool) -> Env {
    let mut env = setup_in(&share(), tag);
    if link_first { env.tx.read_mounts = direct_order; }
    env
}

// A different process owns the read handle. EOF tells it to read the old
// bytes and close, even if the parent test unwinds.
struct Reader(Option<Child>);

impl Reader {
    fn open(path: &str) -> Self {
        let mut child = Command::new("sh")
            .args(["-ec", "exec 3<\"$1\"; echo ready; read -r _ || :; sha256sum <&3", "reader", path])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut ready).unwrap();
        assert_eq!(ready, "ready\n");
        Self(Some(child))
    }

    fn close(&mut self, original: &[u8]) {
        let mut child = self.0.take().unwrap();
        drop(child.stdin.take());
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(std::str::from_utf8(&out.stdout).unwrap().split_whitespace().next().unwrap(), sha(original));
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

fn backing_folder(env: &Env) -> PathBuf {
    PathBuf::from(std::env::var_os("S6_TEST_FUSE_BACKING").unwrap()).join(env.footage.strip_prefix(share()).unwrap())
}

fn hidden(env: &Env) -> Vec<PathBuf> {
    fs::read_dir(backing_folder(env)).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().as_encoded_bytes().starts_with(b".fuse_hidden")).collect()
}

fn final_names(env: &Env, reader_open: bool) {
    let entries = hidden(env);
    assert_eq!(entries.len(), usize::from(reader_open), "{:?}", env.names());
    if let Some(p) = entries.first() {
        assert_eq!(fs::read(p).unwrap(), env.original);
        assert_eq!(fs::symlink_metadata(p).unwrap().nlink(), 1, "only the reader's name survives on the backing disk");
        assert_eq!(fs::symlink_metadata(p).unwrap().ino().to_string(), env.expected.inode);
    }
    assert_eq!(env.names().len(), 1 + entries.len(), "{:?}", env.names());
    assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
}

#[test]
#[ignore = "requires a scratch libfuse passthrough mount"]
fn fuse_hidden_readers_survive_both_swap_orders() {
    for method in ["rename-over", "move-aside", "exchange"] {
        let env = fixture("reader", method == "rename-over");
        // An exchange-capable mount would otherwise take the same path twice.
        if method == "exchange" {
            if !env.tx.checked_mounts.exchange(&env.footage) { continue; }
        } else {
            env.tx.checked_mounts.emulate_no_exchange(&env.footage);
        }
        let mut reader = Reader::open(&env.source);
        let journal = |v: &Value| {
            if v["phase"] == "final-validated" {
                let backup = Path::new(v["ownedPaths"]["replacementBackup"].as_str().unwrap());
                let links = fs::symlink_metadata(backup).unwrap().nlink();
                let expected_hidden = method != "move-aside" || std::env::var_os("S6_FUSE_FALLBACK").is_some();
                assert_eq!(links, 1 + u64::from(expected_hidden));
                assert_eq!(hidden(&env).len(), usize::from(expected_hidden));
            }
            env.recorder()(v)
        };
        let saved = env.tx.replace_original(&env.op(&journal)).unwrap();
        assert_eq!(env.writes.lock().unwrap().iter().rev()
            .find_map(|s| s["itemFields"]["replacementMethod"].as_str()), Some(method));
        assert!(saved.owned_paths.is_empty());
        final_names(&env, true);
        reader.close(&env.original);
        final_names(&env, false);
    }
}

#[test]
#[ignore = "requires a scratch libfuse passthrough mount"]
fn fuse_hidden_converter_releases_its_own_handles() {
    for link_first in [true, false] {
        let env = fixture("own-handle", link_first);
        env.tx.replace_original(&env.op(&env.recorder())).unwrap();
        final_names(&env, false);
    }
}

#[test]
#[ignore = "requires a scratch libfuse passthrough mount"]
fn fuse_hidden_spelling_does_not_authorize_a_foreign_hard_link() {
    for at in ["final-validated", "noreplace-linked", "unlinking"] {
        let env = fixture("impostor", false);
        let other = env.footage.join(".fuse_hidden7654321012345678");
        let alias = other.clone();
        with_hook(Arc::new(move |step, from, q| {
            if step == at && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-") {
                fs::hard_link(q, &alias)?;
            }
            Ok(())
        }), || {
            let rec = |v: &Value| {
                if at == "final-validated" && v["phase"] == at {
                    fs::hard_link(v["ownedPaths"]["replacementBackup"].as_str().unwrap(), &other).unwrap();
                }
                env.recorder()(v)
            };
            assert!(env.tx.replace_original(&env.op(&rec)).is_err(), "ordinary hard link accepted as a reader");
            assert_eq!(fs::read(other).unwrap(), env.original);
            if env.names().iter().any(|n| n.starts_with(".sentry-owned-remove-")) {
                assert_eq!(sha(&fs::read(&env.source).unwrap()), sha(&env.conversion), "held the validated final");
                assert!(env.writes.lock().unwrap().last().unwrap()["ownedArtifacts"]["replacementBackup"].is_object(), "the half-quarantine remains journaled");
            }
        });
    }
}

pub(super) fn with_hook<T>(hook: owned::TestHook, run: impl FnOnce() -> T) -> T {
    let _lock = OWNED_HOOK_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _serial = owned::TEST_HOOK_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) { *owned::TEST_HOOK.write().unwrap() = None; }
    }
    let _reset = Reset;
    let owner = std::thread::current().id();
    *owned::TEST_HOOK.write().unwrap() = Some(Arc::new(move |step, from, to| {
        if std::thread::current().id() == owner { hook(step, from, to) } else { Ok(()) }
    }));
    run()
}

#[test]
#[ignore = "requires a scratch libfuse passthrough mount"]
fn fuse_hidden_reader_can_close_between_readdir_and_lstat() {
    for after_unlink in [false, true] {
        let env = fixture("close", true);
        let reader = Arc::new(Mutex::new(Some(Reader::open(&env.source))));
        let closing = reader.clone();
        let bytes = env.original.clone();
        let unlinking = AtomicBool::new(false);
        with_hook(Arc::new(move |step, from, _| {
            if step == "unlinking" && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-") {
                unlinking.store(true, Ordering::SeqCst);
            }
            if step == "fuse-hidden-entry" && unlinking.load(Ordering::SeqCst) == after_unlink {
                if let Some(mut r) = closing.lock().unwrap().take() { r.close(&bytes); }
            }
            Ok(())
        }), || {
            env.tx.replace_original(&env.op(&env.recorder())).unwrap();
            assert!(reader.lock().unwrap().is_none(), "reader closed within the proof");
            final_names(&env, false);
        });
    }
}

#[test]
#[ignore = "requires a scratch libfuse passthrough mount"]
fn fuse_hidden_does_not_excuse_a_foreign_link() {
    for late in [false, true] {
        for link_first in [true, false] {
            let env = fixture("foreign", link_first);
            let external = env.root.join("foreign-link-outside-the-event");
            let extra = external.clone();
            let mut reader = Reader::open(&env.source);
            with_hook(Arc::new(move |step, from, to| {
                if late && step == "unlinking" && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-") {
                    fs::hard_link(to, &extra)?;
                }
                Ok(())
            }), || {
                let rec = |v: &Value| {
                    if !late && v["phase"] == "final-validated" {
                        fs::hard_link(v["ownedPaths"]["replacementBackup"].as_str().unwrap(), &external).unwrap();
                    }
                    env.recorder()(v)
                };
                assert!(env.tx.replace_original(&env.op(&rec)).is_err(), "outside link incorrectly accepted");
                reader.close(&env.original);
                assert_eq!(fs::read(&external).unwrap(), env.original);
                assert!(Path::new(&env.source).exists());
            });
        }
    }
}

#[test]
#[ignore = "requires a scratch libfuse passthrough mount"]
fn fuse_hidden_restarts_before_every_record_and_after_quarantine() {
    for link_first in [true, false] {
        for cut in 0..11 {
            let env = fixture("crash", link_first);
            let mut reader = Reader::open(&env.source);
            let stopped = AtomicBool::new(false);
            let count = std::sync::atomic::AtomicUsize::new(0);
            let rec = |v: &Value| {
                if count.fetch_add(1, Ordering::SeqCst) == cut {
                    stopped.store(true, Ordering::SeqCst);
                    panic!("stop before record {cut}");
                }
                env.recorder()(v)
            };
            let hook_cut = Arc::new(AtomicBool::new(false));
            let fired = hook_cut.clone();
            let crash = with_hook(Arc::new(move |event, from, _| {
                if ((cut == 9 && event == "quarantined") || (cut == 10 && event == "noreplace-linked"))
                    && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-") {
                    fired.store(true, Ordering::SeqCst);
                    panic!("stop inside quarantine at {event}");
                }
                Ok(())
            }), || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&rec)))));
            assert!(crash.is_err() && (stopped.load(Ordering::SeqCst) || hook_cut.load(Ordering::SeqCst)), "order {link_first} cut {cut}");
            let result = restart_replacement(&env, &cut.to_string());
            if cut < 4 {
                assert!(result.ends_with(":requeue"), "{result}");
                assert_eq!(env.names().len(), 1);
            } else {
                assert!(result.ends_with(":complete"), "{result}");
                final_names(&env, true);
            }
            reader.close(&env.original);
            assert_eq!(env.names().len(), 1);
        }
    }
}

#[test]
#[ignore = "requires a scratch libfuse passthrough mount"]
fn fuse_hidden_last_unlink_checks_both_names_again() {
    for change_final in [false, true] {
        let env = fixture("last-check", true);
        let mut reader = Reader::open(&env.source);
        let clip = PathBuf::from(&env.source);
        let outside = env.root.join("displaced");
        let displaced = outside.clone();
        let changed = Arc::new(Mutex::new(None));
        let changed_path = changed.clone();
        with_hook(Arc::new(move |step, from, quarantine| {
            if step == "unlinking" && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-") {
                let path = if change_final { &clip } else { quarantine };
                fs::rename(path, &displaced)?;
                fs::write(path, b"another writer")?;
                *changed_path.lock().unwrap() = Some(path.to_owned());
            }
            Ok(())
        }), || {
            assert!(env.tx.replace_original(&env.op(&env.recorder())).is_err());
            let changed = changed.lock().unwrap().clone().unwrap();
            assert_eq!(fs::read(changed).unwrap(), b"another writer");
            reader.close(&env.original);
            // If the final changed, a named original must survive closing the reader.
            assert!(fs::read_dir(backing_folder(&env)).unwrap().any(|p| fs::read(p.unwrap().path()).unwrap() == env.original)
                || fs::read(outside).unwrap() == env.original);
        });
    }
}

#[test]
#[ignore = "requires a scratch libfuse passthrough mount"]
fn fuse_hidden_restart_proves_release_without_confusing_a_displaced_quarantine() {
    for displace in [false, true] {
        for link_first in [true, false] {
            let env = fixture("receipt-gap", link_first);
            let mut reader = Reader::open(&env.source);
            let at = if displace { "quarantined" } else { "removed-before-dir-sync" };
            let stopped = Arc::new(Mutex::new(None));
            let cut = stopped.clone();
            let ran = with_hook(Arc::new(move |step, from, q| {
                if step == at && from.file_name().unwrap().as_encoded_bytes().starts_with(b"BACKUP-") {
                    *cut.lock().unwrap() = Some(q.to_owned());
                    panic!("power cut at {at}");
                }
                Ok(())
            }), || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| env.tx.replace_original(&env.op(&env.recorder())))));
            assert!(ran.is_err());
            let q = stopped.lock().unwrap().clone().unwrap();
            let elsewhere = env.root.join("moved-while-stopped");
            if displace { fs::rename(q, &elsewhere).unwrap(); }
            let result = restart_replacement(&env, at);
            if displace {
                assert!(result.ends_with(":park"), "{result}");
                assert_eq!(fs::read(elsewhere).unwrap(), env.original);
                assert!(Path::new(&env.artifact.path).exists());
            } else {
                assert!(result.ends_with(":complete"), "{result}");
                final_names(&env, true);
            }
            reader.close(&env.original);
            assert_eq!(fs::read(&env.source).unwrap(), env.conversion);
        }
    }
}
