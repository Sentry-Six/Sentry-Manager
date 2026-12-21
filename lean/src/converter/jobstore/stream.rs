//! A job file read a clip at a time: each clip is normalized as it is read and kept in the
//! job's file of clips (`Bodies`), so reading back a 43,000-clip job no longer holds the
//! whole file, and every clip of it parsed, in memory at once.
//!
//! It answers what reading the file whole answers (`normalize_manifest` of its value) or
//! nothing: the job that reads back is the same (the same value, read as UTF-8 and parsed
//! as JSON the same way; each clip normalized the same way; the whole job's size counted
//! as preflightManifest counts it), and anything else (a file that is not valid UTF-8, not
//! JSON, not a job, or not one this store wrote) is `Other`, for the caller to read whole
//! as it always did.

use super::bodies::{Batch, Bodies};
use super::normalize::{self, Budget};
use super::{identity_of, same_identity, Item, Manifest, R};
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

pub(super) enum Streamed {
    Read(Manifest),
    Missing,
    /// the file changed while it was read
    Changed,
    /// read it whole
    Other,
}

/// The clips as they are read.
struct Sink<'b> {
    bodies: Option<&'b Arc<Bodies>>,
    batch: Batch,
    /// clips whose JSON is in `batch` (at the offset with them)
    waiting: Vec<(Item, u64)>,
    items: Vec<Arc<Item>>,
    /// the size of the clips as read (preflightManifest of each at its depth in the job)
    raw: Budget,
    /// the "items" field was read
    seen: bool,
}

impl Sink<'_> {
    fn take(&mut self, raw: &Value) -> R<()> {
        if self.items.len() + self.waiting.len() >= normalize::LIMIT_ITEMS {
            return Err(normalize::se("INVALID_MANIFEST"));
        }
        let mut b = Budget::default();
        b.walk(raw, 2)?;
        self.raw.add(&b)?;
        let item = Item::made(raw)?;
        match self.bodies {
            None => self.items.push(Arc::new(item)),
            Some(_) => {
                let at = self.batch.push(item.json().as_bytes());
                self.waiting.push((item, at));
                if self.batch.len() >= Batch::FULL {
                    self.flush();
                }
            }
        }
        Ok(())
    }
    /// The clips waiting written to the file of clips (where that fails, kept in memory).
    fn flush(&mut self) {
        let Some(b) = self.bodies else { return };
        let base = if self.batch.is_empty() { None } else { self.batch.write(b).ok() };
        for (item, at) in self.waiting.drain(..) {
            if let Some(base) = base {
                let len = item.json_len();
                item.placed(b, base + at, len);
            }
            self.items.push(Arc::new(item));
        }
    }
}

struct Top<'s, 'b>(&'s mut Sink<'b>);

impl<'de> DeserializeSeed<'de> for Top<'_, '_> {
    type Value = Map<String, Value>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Top<'_, '_> {
    type Value = Map<String, Value>;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a job")
    }
    /// The job's fields as a JSON object is read into a value (a field given twice keeps its
    /// first place and its last value), its clips handed to the sink as they are read.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut top = Map::new();
        while let Some(k) = map.next_key::<String>()? {
            if k == "items" {
                if self.0.seen {
                    // (read whole: its last list is the one that counts)
                    return Err(de::Error::custom("items given twice"));
                }
                self.0.seen = true;
                map.next_value_seed(Clips(&mut *self.0))?;
                top.insert(k, Value::Null);
            } else {
                let v: Value = map.next_value()?;
                top.insert(k, v);
            }
        }
        Ok(top)
    }
}

struct Clips<'s, 'b>(&'s mut Sink<'b>);

impl<'de> DeserializeSeed<'de> for Clips<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Clips<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a list of clips")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(v) = seq.next_element::<Value>()? {
            self.0.take(&v).map_err(|_| de::Error::custom("a clip that is not one"))?;
        }
        Ok(())
    }
}

/// Counts what is read.
struct Counted<'c, T> {
    inner: T,
    n: &'c Cell<u64>,
}

impl<T: Read> Read for Counted<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let k = self.inner.read(buf)?;
        self.n.set(self.n.get() + k as u64);
        Ok(k)
    }
}

/// The job file at `path`, its clips kept in `bodies`. As bounded_read: a file that is not a
/// plain file is an error; one that changes while it is read is `Changed`.
pub(super) fn read_job_file(path: &Path, bodies: Option<&Arc<Bodies>>) -> R<Streamed> {
    let first = match fs::symlink_metadata(path) {
        Ok(s) => s,
        Err(e) if super::code_of(&e) == "ENOENT" => return Ok(Streamed::Missing),
        Err(_) => return Err(normalize::se("MANIFEST_READ_FAILED")),
    };
    if !first.is_file() || first.file_type().is_symlink() {
        return Err(normalize::se("MANIFEST_READ_FAILED"));
    }
    let fid = identity_of(&first);
    if fid.size > normalize::LIMIT_BYTES {
        return Ok(Streamed::Other);
    }
    let Ok(f) = File::open(path) else { return Ok(Streamed::Other) };
    let Ok(opened) = f.metadata().map(|m| identity_of(&m)) else { return Ok(Streamed::Other) };
    if !same_identity(&fid, &opened) || opened.size > normalize::LIMIT_BYTES {
        return Ok(Streamed::Changed);
    }
    let read = Cell::new(0u64);
    let mut sink = Sink { bodies, batch: Batch::default(), waiting: Vec::new(), items: Vec::new(), raw: Budget::default(), seen: false };
    let top = {
        let counted = Counted { inner: (&f).take(opened.size + 1), n: &read };
        let mut de = serde_json::Deserializer::from_reader(io::BufReader::with_capacity(1 << 16, counted));
        match Top(&mut sink).deserialize(&mut de) {
            Ok(top) if de.end().is_ok() => Some(top),
            _ => None,
        }
    };
    sink.flush();
    let Some(top) = top.filter(|_| sink.seen) else { return Ok(Streamed::Other) };
    let Ok(closed) = f.metadata().map(|m| identity_of(&m)) else { return Ok(Streamed::Other) };
    if !same_identity(&opened, &closed) || read.get() != opened.size {
        return Ok(Streamed::Changed);
    }
    Ok(match whole(top, sink) {
        Some(m) => Streamed::Read(m),
        None => Streamed::Other,
    })
}

/// normalizeManifest of the job read: preflightManifest of the whole value (its fields, the
/// clip list, each clip as read), then its fields normalized with the clips made.
fn whole(top: Map<String, Value>, sink: Sink) -> Option<Manifest> {
    // the job: an object of top.len() fields (with "items")
    let mut b = Budget { nodes: 1, string_units: 0, estimated: top.len() as u64 + 2 };
    for (k, v) in &top {
        let mut x = Budget::default();
        x.walk(&Value::String(k.clone()), 0).ok()?;
        x.nodes = 0;
        b.add(&x).ok()?;
        if k == "items" {
            continue;
        }
        let mut x = Budget::default();
        x.walk(v, 1).ok()?;
        b.add(&x).ok()?;
    }
    let items = sink.items;
    // the clip list: one node, its length and brackets
    b.add(&Budget { nodes: 1, string_units: 0, estimated: items.len() as u64 + 2 }).ok()?;
    b.add(&sink.raw).ok()?;
    let (top, items) = normalize::normalize_top(&top, || Ok((Arc::new(items), false))).ok()?;
    Some(Manifest { top, items })
}
