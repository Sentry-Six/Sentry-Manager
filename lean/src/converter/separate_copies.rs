//! The copies made in a separate folder, and the size of the original each was made from:
//! an original that another file replaced later (same name, another size) gets a new copy.
//! Only a file that is still the one recorded here is ever put away, by a rename, and it is
//! removed once the new copy is in its place; a file the app did not make has no record and
//! stays as it is. `<data>/converter-index/separate-copies.jsonl`: one line added per copy,
//! the last one for a path counts. Losing it costs the new copies, never a file.

use super::owned;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Copy)]
struct Made {
    /// the original's size
    source: u64,
    /// the copy's own size and SHA-256 (all zero: not known, from a job record of an earlier version)
    size: u64,
    sha: [u8; 32],
}

const UNKNOWN: [u8; 32] = [0; 32];

#[derive(Default)]
struct Inner {
    /// by a hash of the path (read at the first question)
    copies: Option<HashMap<u128, Made>>,
    seeded: bool,
}

pub struct SeparateCopies {
    file: PathBuf,
    st: Mutex<Inner>,
}

fn key(dest: &str) -> u128 {
    u128::from_be_bytes(Sha256::digest(dest.as_bytes())[..16].try_into().unwrap())
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = UNKNOWN;
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Where the older copy waits beside its place while the new one is saved.
fn aside(dest: &str) -> PathBuf {
    PathBuf::from(format!("{dest}.older-copy"))
}

fn is_file(p: &Path) -> Option<u64> {
    std::fs::symlink_metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len())
}

impl SeparateCopies {
    pub fn new(file: PathBuf) -> SeparateCopies {
        SeparateCopies { file, st: Mutex::new(Inner::default()) }
    }

    /// The records, read from the file the first time.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        let mut s = self.st.lock().unwrap_or_else(|p| p.into_inner());
        if s.copies.is_none() {
            let (copies, seeded) = self.load();
            s.copies = Some(copies);
            s.seeded = seeded;
        }
        s
    }

    fn load(&self) -> (HashMap<u128, Made>, bool) {
        let (mut copies, mut seeded, mut lines) = (HashMap::new(), false, 0usize);
        let bytes = std::fs::read(&self.file).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        // (a line cut off by a power cut is left out)
        let parsed = |l: &str| serde_json::from_str::<Value>(l).ok();
        for v in text.lines().filter_map(parsed) {
            lines += 1;
            if v["seeded"] == true {
                seeded = true;
            }
            let Some(p) = v["p"].as_str() else { continue };
            match (v["s"].as_u64(), v["b"].as_u64()) {
                (Some(source), Some(size)) => {
                    copies.insert(key(p), Made { source, size, sha: v["h"].as_str().and_then(unhex).unwrap_or(UNKNOWN) });
                }
                _ => {
                    copies.remove(&key(p));
                }
            }
        }
        // (mostly lines that no longer count: written anew with the last one for each path)
        if lines > 2 * copies.len() + 1000 {
            let mut last: HashMap<u128, &str> = HashMap::new();
            for l in text.lines() {
                if let Some(k) = parsed(l).and_then(|v| v["p"].as_str().map(key)).filter(|k| copies.contains_key(k)) {
                    last.insert(k, l);
                }
            }
            let mut body = String::new();
            if seeded {
                body.push_str("{\"seeded\":true}");
            }
            for l in last.values() {
                body.push('\n');
                body.push_str(l);
            }
            let tmp = self.file.with_extension("tmp");
            let written = std::fs::File::create(&tmp).and_then(|mut f| {
                f.write_all(body.as_bytes())?;
                f.sync_all()
            });
            if written.and_then(|()| std::fs::rename(&tmp, &self.file)).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
        (copies, seeded)
    }

    fn append(&self, line: Value) {
        let written = self.file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::OpenOptions::new().create(true).append(true).open(&self.file)).and_then(|mut f| f.write_all(format!("\n{line}").as_bytes()));
        if let Err(e) = written {
            super::service::log_line(format!("[CONVERTER] The list of copies in separate folders could not be written: {}", owned::code_of(&e)));
        }
    }

    fn set(&self, dest: &str, c: Option<Made>) {
        let mut s = self.lock();
        let copies = s.copies.get_or_insert_with(HashMap::new);
        match c {
            Some(c) => {
                copies.insert(key(dest), c);
                let mut line = json!({ "p": dest, "s": c.source, "b": c.size });
                if c.sha != UNKNOWN {
                    line["h"] = json!(super::tesla_sei::hex(&c.sha));
                }
                self.append(line);
            }
            None => {
                if copies.remove(&key(dest)).is_some() {
                    self.append(json!({ "p": dest }));
                }
            }
        }
    }

    fn get(&self, dest: &str) -> Option<Made> {
        self.lock().copies.as_ref().and_then(|m| m.get(&key(dest)).copied())
    }

    /// The copy at `dest` was made by the app from an original of another size than `source`.
    pub fn outdated(&self, dest: &str, source: Option<u64>) -> bool {
        let (Some(source), Some(c)) = (source, self.get(dest)) else { return false };
        c.source != source && is_file(Path::new(dest)) == Some(c.size)
    }

    /// The original is another file now, and the copy stays as it is (the original was converted
    /// itself since).
    pub fn still_good(&self, dest: &str, source: u64) {
        if let Some(c) = self.get(dest).filter(|c| c.source != source) {
            self.set(dest, Some(Made { source, ..c }));
        }
    }

    /// Moves the outdated copy aside, so the new one can be saved. A file that is not the one
    /// recorded stays (its record goes: it is no longer the app's copy). True: moved.
    pub fn set_aside(&self, dest: &str, source: Option<u64>) -> io::Result<bool> {
        if !self.outdated(dest, source) {
            return Ok(false);
        }
        let Some(c) = self.get(dest) else { return Ok(false) };
        let now = owned::identity(Path::new(dest))?;
        if now.size != c.size || (c.sha != UNKNOWN && unhex(&now.sha256) != Some(c.sha)) {
            self.set(dest, None);
            return Ok(false);
        }
        owned::move_noreplace(Path::new(dest), &aside(dest))?;
        Ok(true)
    }

    /// The new copy was not saved: the older one takes its place again.
    pub fn put_back(&self, dest: &str) {
        let older = aside(dest);
        if is_file(&older).is_some() && std::fs::symlink_metadata(dest).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            let _ = owned::move_noreplace(&older, Path::new(dest));
        }
    }

    /// A copy was saved at `dest`: the older one set aside for it goes, and the new one is recorded.
    pub fn done(&self, dest: &str, source: u64, size: u64, sha: Option<&str>) {
        let older = aside(dest);
        if let (Some(_), Some(c)) = (is_file(&older), self.get(dest)) {
            let gone = (|| -> io::Result<bool> {
                let new = owned::identity(Path::new(dest))?;
                let old = owned::identity(&older)?;
                let sound = new.size == size && sha.is_none_or(|s| s == new.sha256);
                if !sound || old.size != c.size || (c.sha != UNKNOWN && unhex(&old.sha256) != Some(c.sha)) {
                    return Ok(false);
                }
                let guard = owned::Guard { target: Path::new(dest), expected: &new, identity_only: false };
                Ok(owned::remove(&older, &old, Some(guard), false)?.removed)
            })();
            if !matches!(gone, Ok(true)) {
                super::service::log_line(format!("[CONVERTER] An older copy was kept beside the new one: {}", older.display()));
            }
        }
        self.set(dest, Some(Made { source, size, sha: sha.and_then(unhex).unwrap_or(UNKNOWN) }));
    }

    /// Whether the copies earlier versions made were taken over from the job records.
    pub fn seeded(&self) -> bool {
        self.lock().seeded
    }

    /// A copy an earlier version made, from its job record (one known already stays).
    pub fn seed(&self, dest: &str, source: u64, size: u64) {
        if self.get(dest).is_none() {
            self.set(dest, Some(Made { source, size, sha: UNKNOWN }));
        }
    }

    pub fn seeding_done(&self) {
        self.lock().seeded = true;
        self.append(json!({ "seeded": true }));
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::tempdir;
    use super::*;

    #[test]
    fn only_the_recorded_copy_of_a_replaced_original_is_put_away() {
        let d = tempdir().unwrap();
        let file = d.path().join("index/separate-copies.jsonl");
        let dest = d.path().join("a.mp4").to_string_lossy().to_string();
        std::fs::write(&dest, "first").unwrap();
        let sha = owned::identity(Path::new(&dest)).unwrap().sha256;
        let c = SeparateCopies::new(file.clone());
        assert!(!c.outdated(&dest, Some(9)), "no record: not the app's");
        c.done(&dest, 100, 5, Some(&sha));
        assert!(!c.outdated(&dest, Some(100)) && !c.outdated(&dest, None) && c.outdated(&dest, Some(9)));
        // read again, also after a line a power cut left unfinished
        std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"\n{\"p\":\"/x").unwrap();
        let c = SeparateCopies::new(file.clone());
        assert!(c.outdated(&dest, Some(9)));
        // set aside, and back when the new one was not saved
        assert!(c.set_aside(&dest, Some(9)).unwrap());
        assert!(!Path::new(&dest).exists() && aside(&dest).exists());
        c.put_back(&dest);
        assert_eq!(std::fs::read(&dest).unwrap(), b"first");
        // the new one saved: the older one goes
        assert!(c.set_aside(&dest, Some(9)).unwrap());
        std::fs::write(&dest, "second!").unwrap();
        c.put_back(&dest);
        c.done(&dest, 9, 7, None);
        assert!(!aside(&dest).exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"second!");
        assert!(!c.outdated(&dest, Some(9)));
    }

    #[test]
    fn a_file_that_is_not_the_recorded_one_stays() {
        let d = tempdir().unwrap();
        let dest = d.path().join("a.mp4").to_string_lossy().to_string();
        let c = SeparateCopies::new(d.path().join("c.jsonl"));
        std::fs::write(&dest, "first").unwrap();
        let sha = owned::identity(Path::new(&dest)).unwrap().sha256;
        c.done(&dest, 100, 5, Some(&sha));
        std::fs::write(&dest, "other").unwrap();
        assert!(c.outdated(&dest, Some(9)), "the same size");
        assert!(!c.set_aside(&dest, Some(9)).unwrap());
        assert_eq!(std::fs::read(&dest).unwrap(), b"other");
        assert!(!c.outdated(&dest, Some(9)), "its record went");
        // one from an earlier version's job record goes by its size
        c.seed(&dest, 100, 5);
        c.seeding_done();
        let again = SeparateCopies::new(d.path().join("c.jsonl"));
        assert!(again.seeded() && again.outdated(&dest, Some(9)));
        again.still_good(&dest, 9);
        assert!(!again.outdated(&dest, Some(9)));
    }
}
