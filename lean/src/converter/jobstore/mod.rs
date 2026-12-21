//! src/main/converter/jobStore.js: the job files (`<root>/<id>/job.json`,
//! the `job.journal` of changes since, `summary.json`), validated on every
//! read and write exactly as Node validates them, so this store reads and
//! continues jobs the Node server wrote in the same data folder and the Node
//! server reads and continues jobs this one wrote.
//!
//! A clip (`Item`) only exists normalized: the store makes every one, and a
//! later change that hands one back unchanged (the same `Arc`) is not checked
//! again (Node: its frozen, trusted items).

pub mod bodies;
pub mod normalize;
mod stream;
pub mod states;
#[cfg(test)]
mod tests;

use super::error::CError;
use super::recovery::{self, Facts};
use bodies::{Batch, Bodies};
use normalize::{assert_safe_job_id, is_safe_id, is_sensitive_field, is_windows_reserved, se, Budget, TOP_FIELDS};
use states::{ItemState, JobState, ReplacementPhase};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

type R<T> = Result<T, CError>;

pub const MANIFEST_NAME: &str = "job.json";
pub const TEMPORARY_MANIFEST_NAME: &str = "job.json.tmp";
pub const JOURNAL_NAME: &str = "job.journal";
pub const SUMMARY_NAME: &str = "summary.json";
/// a finished job's folder on its way out (no job id starts with a dot)
const REMOVED_PREFIX: &str = ".removed-";
pub const JOURNAL_LIMIT_RECORDS: u64 = 1000;
pub const JOURNAL_LIMIT_BYTES: u64 = 16 * 1024 * 1024;

/// Where a clip's record is: in a `Bodies` file (once the store keeps it there), or in
/// memory as the JSON it is written as (a clip the store has not placed yet, or where no
/// such file could be made: a full or read-only disk).
#[derive(Clone)]
enum Body {
    Mem(Arc<str>),
    Disk { bodies: Arc<Bodies>, at: u64, len: u32 },
}

/// One clip of a job, normalized by this store. Its record (the clip as the job file
/// holds it) is kept on disk (`bodies`), read back when asked for; what the server reads
/// of every clip (its id, state, tally, whether it owns files, its refusal code) is kept
/// here, found once when the clip is made.
pub struct Item {
    body: Mutex<Body>,
    budget: Budget,
    /// value["id"] (the value never changes): looked up once, not on every change of the job
    id: Box<str>,
    /// the id hashed once (with this process's random key), for the check that no two clips
    /// of a job share an id
    id_hash: u64,
    /// what the clip counts as in a job's tally of its videos (`Item::tally`), found once
    tally: Tally,
    pub(crate) video: bool,
    pub(crate) gpu_retry: bool,
    pub(crate) disposition: super::service::ClipDisposition,
    state: ItemState,
    /// OWNED_PATHS, OWNS, CLEANUP_PENDING
    facts: u8,
    /// value["failure"]["code"]
    failure_code: Option<Box<str>>,
}

/// its ownedPaths is an object with a field
const OWNED_PATHS: u8 = 1;
/// its ownedPaths, ownedArtifacts or publicationArtifact name a file (`own_all` finds one)
const OWNS: u8 = 2;
/// its resultCode holds "cleanup-pending"
const CLEANUP_PENDING: u8 = 4;

impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.json())
    }
}

impl PartialEq for Item {
    fn eq(&self, o: &Item) -> bool {
        self.json() == o.json()
    }
}

/// What a clip counts as in a job's tally of its videos: a video converted (completed, not
/// marked ineligible), skipped or failed; anything else counts as none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tally {
    Converted,
    Skipped,
    Failed,
    Other,
}

impl Tally {
    /// the tally of a clip as stored
    pub fn of(it: &Value) -> Tally {
        if it["kind"] != "video" {
            return Tally::Other;
        }
        match it["state"].as_str() {
            Some("completed") if it["eligibleVideo"] != Value::Bool(false) => Tally::Converted,
            Some("skipped") => Tally::Skipped,
            Some("failed") => Tally::Failed,
            _ => Tally::Other,
        }
    }
}

/// The key every clip's id is hashed with: random per process (as a HashSet's own is).
fn id_hasher() -> &'static std::collections::hash_map::RandomState {
    static K: std::sync::OnceLock<std::collections::hash_map::RandomState> = std::sync::OnceLock::new();
    K.get_or_init(std::collections::hash_map::RandomState::new)
}

/// A clip's id with its hash taken once (`Item::id_key`): equal when the ids are.
pub struct IdKey<'a> {
    hash: u64,
    id: &'a str,
}
impl PartialEq for IdKey<'_> {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id
    }
}
impl Eq for IdKey<'_> {}
impl std::hash::Hash for IdKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        h.write_u64(self.hash);
    }
}

/// Hashes an `IdKey` as the hash it carries.
#[derive(Default)]
pub struct IdKeyHasher(u64);
impl std::hash::Hasher for IdKeyHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        // (only write_u64 is used; anything else still hashes every byte)
        for b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*b);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}
pub type IdKeySet<'a> = std::collections::HashSet<IdKey<'a>, std::hash::BuildHasherDefault<IdKeyHasher>>;

/// own_all(holder) finds a file it names
fn owns_any(holder: &Map<String, Value>) -> bool {
    let mut owned = Map::new();
    own_all(holder, &mut owned);
    !owned.is_empty()
}

impl Item {
    /// a clip made of `raw` (kept in memory until the store places it)
    fn normalize(raw: &Value) -> R<Arc<Item>> {
        Ok(Arc::new(Self::made(raw)?))
    }
    fn made(raw: &Value) -> R<Item> {
        let scope = format!("items.{}", normalize::field_name(raw.get("id").and_then(Value::as_str).unwrap_or("unknown")));
        let value = normalize::normalize_item(raw).map_err(|e| normalize::at(&scope, e))?;
        let budget = normalize::preflight(&value).map_err(|e| normalize::at(&scope, e))?;
        Ok(Item::of_normalized(&value, budget))
    }
    /// a clip of a value the store normalized (`value` is dropped by the caller: the clip keeps
    /// it as its JSON)
    fn of_normalized(value: &Value, budget: Budget) -> Item {
        let id: Box<str> = value["id"].as_str().unwrap_or("").into();
        let id_hash = std::hash::BuildHasher::hash_one(id_hasher(), &*id);
        let tally = Tally::of(value);
        let state = ItemState::parse(value["state"].as_str().unwrap_or(""));
        let mut facts = 0;
        if value.get("ownedPaths").and_then(Value::as_object).is_some_and(|o| !o.is_empty()) {
            facts |= OWNED_PATHS;
        }
        if value.as_object().is_some_and(owns_any) {
            facts |= OWNS;
        }
        if value.get("resultCode").and_then(Value::as_str).unwrap_or("").contains("cleanup-pending") {
            facts |= CLEANUP_PENDING;
        }
        let failure_code = value.get("failure").and_then(|f| f.get("code")).and_then(Value::as_str).map(Into::into);
        let json: Arc<str> = serde_json::to_string(value).unwrap().into();
        Item { video: value["kind"] == "video", gpu_retry: value["resultCode"] == "gpu-memory-retry", disposition: super::service::ClipDisposition::of(value), body: Mutex::new(Body::Mem(json)), budget, id, id_hash, tally, state, facts, failure_code }
    }
    fn body(&self) -> Body {
        self.body.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    /// The clip's record kept at `at` (`len` bytes) in `bodies` from now on: the same bytes it holds.
    fn placed(&self, bodies: &Arc<Bodies>, at: u64, len: usize) {
        *self.body.lock().unwrap_or_else(|p| p.into_inner()) = Body::Disk { bodies: bodies.clone(), at, len: len as u32 };
    }
    /// Keeps a clip held in memory in `bodies` instead (one that is there already is left as
    /// it is). A clip that cannot be written there stays in memory.
    fn keep_in(&self, bodies: &Arc<Bodies>) {
        let mut b = self.body.lock().unwrap_or_else(|p| p.into_inner());
        if let Body::Mem(json) = &*b {
            if json.len() <= u32::MAX as usize {
                if let Ok(at) = bodies.append(json.as_bytes()) {
                    *b = Body::Disk { bodies: bodies.clone(), at, len: json.len() as u32 };
                }
            }
        }
    }
    /// the file its record is kept in (None: in memory), for the tests
    #[cfg(test)]
    pub(crate) fn kept_in(&self) -> Option<u64> {
        match self.body() {
            Body::Mem(_) => None,
            Body::Disk { bodies, .. } => Some(bodies.id()),
        }
    }
    /// what it counts as in its job's tally of videos (Tally::of its value)
    pub fn tally(&self) -> Tally {
        self.tally
    }
    pub fn id_key(&self) -> IdKey<'_> {
        IdKey { hash: self.id_hash, id: &self.id }
    }
    /// The clip as the job file holds it (JSON.stringify of its value).
    pub fn json(&self) -> Arc<str> {
        match self.body() {
            Body::Mem(j) => j,
            Body::Disk { bodies, at, len } => {
                let bytes = bodies.read(at, len as usize).expect("a clip's record reads back from the job store's folder");
                String::from_utf8(bytes).expect("a clip's record reads back as it was written").into()
            }
        }
    }
    /// how long `json()` is
    fn json_len(&self) -> usize {
        match &*self.body.lock().unwrap_or_else(|p| p.into_inner()) {
            Body::Mem(j) => j.len(),
            Body::Disk { len, .. } => *len as usize,
        }
    }
    /// The clip's value (a copy, read back from where it is kept).
    pub fn value(&self) -> Value {
        serde_json::from_str(&self.json()).expect("a clip's record reads back as it was written")
    }
    /// value[key] (a copy)
    pub fn get(&self, key: &str) -> Option<Value> {
        match self.value() {
            Value::Object(mut m) => m.swap_remove(key),
            _ => None,
        }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Its state, as the store validated it.
    pub fn state(&self) -> ItemState {
        self.state.clone()
    }
    /// value["state"]
    pub fn state_str(&self) -> &str {
        self.state.as_str()
    }
    /// value[key] when it is a string (a copy)
    pub fn str(&self, key: &str) -> Option<String> {
        match self.get(key) {
            Some(Value::String(s)) => Some(s),
            _ => None,
        }
    }
    /// its ownedPaths is an object with a field
    pub fn owns_paths(&self) -> bool {
        self.facts & OWNED_PATHS != 0
    }
    /// its resultCode holds "cleanup-pending"
    pub fn cleanup_pending(&self) -> bool {
        self.facts & CLEANUP_PENDING != 0
    }
    /// value["failure"]["code"]
    pub fn failure_code(&self) -> Option<&str> {
        self.failure_code.as_deref()
    }
    /// A copy to change (and hand back as `ItemIn::Raw`).
    pub fn to_map(&self) -> Map<String, Value> {
        match self.value() {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    }
}

/// A clip handed to the store: one it made (unchanged), or new content.
#[derive(Debug, Clone)]
pub enum ItemIn {
    Trusted(Arc<Item>),
    Raw(Value),
    /// (a clip of a journal record, made from the record's value as it was read: counted in
    /// the job's size as that value, as Raw is)
    #[doc(hidden)]
    Checked(Arc<Item>, Budget),
}

impl From<Arc<Item>> for ItemIn {
    fn from(i: Arc<Item>) -> ItemIn {
        ItemIn::Trusted(i)
    }
}
impl From<Value> for ItemIn {
    fn from(v: Value) -> ItemIn {
        ItemIn::Raw(v)
    }
}
impl From<Map<String, Value>> for ItemIn {
    fn from(v: Map<String, Value>) -> ItemIn {
        ItemIn::Raw(Value::Object(v))
    }
}

impl ItemIn {
    /// its value["id"] is `id`
    fn id_is(&self, id: Option<&Value>) -> bool {
        match self {
            ItemIn::Raw(v) => v.get("id") == id,
            ItemIn::Trusted(i) | ItemIn::Checked(i, _) => id.and_then(Value::as_str) == Some(i.id()),
        }
    }
    /// The clip, made by the store; one made of new content is kept in `bodies`.
    fn resolve(&self, bodies: Option<&Arc<Bodies>>) -> R<Arc<Item>> {
        match self {
            ItemIn::Trusted(i) | ItemIn::Checked(i, _) => Ok(i.clone()),
            ItemIn::Raw(v) => {
                let i = Item::normalize(v)?;
                if let Some(b) = bodies {
                    i.keep_in(b);
                }
                Ok(i)
            }
        }
    }
}

/// A validated job: its fields (normalized, in Node's order) and its clips.
#[derive(Debug, Clone)]
pub struct Manifest {
    pub top: Map<String, Value>,
    /// its clips, shared: a copy of the job (the runtime's, the store's last written, each
    /// snapshot's) is not a copy of its clip list
    pub items: Arc<Vec<Arc<Item>>>,
}

impl Manifest {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.top.get(key)
    }
    pub fn str(&self, key: &str) -> Option<&str> {
        self.top.get(key).and_then(Value::as_str)
    }
    pub fn id(&self) -> &str {
        self.str("id").unwrap_or("")
    }
    /// Its state, as the store validated it.
    pub fn state(&self) -> JobState {
        JobState::parse(self.str("state").unwrap_or(""))
    }
    pub fn replacement_phase(&self) -> Option<ReplacementPhase> {
        self.str("replacementPhase").map(ReplacementPhase::parse)
    }
    pub fn revision(&self) -> i64 {
        self.top.get("revision").and_then(Value::as_i64).unwrap_or(0)
    }
    pub fn config(&self) -> &Value {
        self.top.get("config").unwrap_or(&Value::Null)
    }
    pub fn item(&self, id: &str) -> Option<&Arc<Item>> {
        self.items.iter().find(|i| i.id() == id)
    }
    pub fn active_item(&self) -> Option<&Arc<Item>> {
        self.str("activeItemId").and_then(|a| self.item(a))
    }
    /// JSON.stringify(manifest) as the parts around its clips: what comes before the first
    /// clip (up to and with `"items":[`) and after the last (from `]`).
    fn json_parts(&self) -> (String, String) {
        let mut head = String::from("{");
        let mut tail = String::from("]");
        let mut first = true;
        let mut push = |out: &mut String, k: &str, v: &str| {
            if !std::mem::take(&mut first) {
                out.push(',');
            }
            out.push_str(&serde_json::to_string(k).unwrap());
            out.push(':');
            out.push_str(v);
        };
        let mut items_written = false;
        for (k, v) in &self.top {
            if k == "items" {
                continue;
            }
            push(if items_written { &mut tail } else { &mut head }, k, &serde_json::to_string(v).unwrap());
            if k == "config" {
                push(&mut head, "items", "[");
                items_written = true;
            }
        }
        if !items_written {
            push(&mut head, "items", "[");
        }
        tail.push('}');
        (head, tail)
    }
    /// JSON.stringify(manifest)
    pub fn to_json(&self) -> String {
        let (head, tail) = self.json_parts();
        let mut out = head;
        for (i, it) in self.items.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&it.json());
        }
        out.push_str(&tail);
        out
    }
    /// The whole manifest as one value (a copy).
    pub fn to_value(&self) -> Value {
        serde_json::from_str(&self.to_json()).unwrap()
    }
}

fn items_json(items: &[Arc<Item>]) -> String {
    let mut s = String::from("[");
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&it.json());
    }
    s.push(']');
    s
}

fn report_refusal(id: &str, operation: &str, e: &CError) {
    super::service::log_line(format!("[CONVERTER] Job {} manifest {operation} refused: {} at {}: {}",
        normalize::field_name(id), e.code, e.path.as_deref().unwrap_or("manifest"), e.message));
}

fn diagnosed<T>(id: &str, operation: &str, result: R<T>) -> R<T> {
    if let Err(e) = &result { report_refusal(id, operation, e); }
    result
}

/// A change of a job (store.transition's patch): top-level fields, and the
/// whole clip list when it changes. `Value::Null` clears a field where Node's
/// `null` does.
#[derive(Debug, Clone, Default)]
pub struct Patch {
    pub top: Map<String, Value>,
    pub items: Option<Vec<ItemIn>>,
}

impl Patch {
    pub fn new() -> Patch {
        Patch::default()
    }
    pub fn set(mut self, k: &str, v: Value) -> Patch {
        self.top.insert(k.to_string(), v);
        self
    }
    /// The job's next state.
    pub fn state(self, s: JobState) -> Patch {
        self.set("state", s.into())
    }
    pub fn items(mut self, items: Vec<ItemIn>) -> Patch {
        self.items = Some(items);
        self
    }
    /// The patch as a value (for kill-point hooks in tests): items as given.
    pub fn to_value(&self) -> Value {
        let mut m = self.top.clone();
        if let Some(items) = &self.items {
            m.insert(
                "items".into(),
                Value::Array(
                    items
                        .iter()
                        .map(|i| match i {
                            ItemIn::Trusted(t) | ItemIn::Checked(t, _) => t.value(),
                            ItemIn::Raw(v) => v.clone(),
                        })
                        .collect(),
                ),
            );
        }
        Value::Object(m)
    }
}

/// normalizeManifest(value) for a whole value (read from a file, or given to
/// create/save).
pub fn normalize_manifest(value: &Value) -> R<Manifest> {
    normalize::preflight(value)?;
    let Some(m) = value.as_object() else { return Err(normalize::refused("manifest", "expected object")) };
    let (top, items) = normalize::normalize_top(m, || {
        let Some(list) = m.get("items").and_then(Value::as_array) else { return Err(normalize::refused("items", "expected array")) };
        normalize::limit("LIMIT_ITEMS", list.len() as u64, normalize::LIMIT_ITEMS as u64)?;
        Ok((Arc::new(list.iter().map(Item::normalize).collect::<R<Vec<_>>>()?), false))
    })?;
    Ok(Manifest { top, items })
}

/// The clips of a merged change (`normalize_parts`).
enum Parts<'a> {
    /// clips given, made by the store (trusted) or not; with the job they change, when there is
    /// one: every clip of a job is checked to have an id no other clip has, which a change that
    /// keeps each clip's id at its place (the same list or one with clips changed in place)
    /// cannot break, so it is not checked again
    Given(&'a [ItemIn], Option<&'a Manifest>),
    /// the clips of `current` unchanged (the same clips, already checked)
    Same(&'a Manifest),
}

/// normalizeManifest of a merged change: `top` with `items`, where items the
/// store made are trusted (their measured budget is added, not walked). A clip made of new
/// content is kept in `bodies`.
fn normalize_parts(top: &Map<String, Value>, parts: Parts, bodies: Option<&Arc<Bodies>>) -> R<Manifest> {
    let count = match &parts {
        Parts::Given(i, _) => i.len(),
        Parts::Same(m) => m.items.len(),
    };
    // preflightManifest of { ...top, items }
    let mut b = Budget { nodes: 1, string_units: 0, estimated: 0 };
    let keys = top.len() + if top.contains_key("items") { 0 } else { 1 };
    b.estimated += keys as u64 + 2;
    // a key costs its string, not a node
    let key_cost = |k: &str| -> R<Budget> {
        let mut x = Budget::default();
        x.walk(&Value::String(k.to_string()), 0)?;
        x.nodes = 0;
        Ok(x)
    };
    if !top.contains_key("items") {
        b.add(&key_cost("items")?)?;
    }
    for (k, v) in top {
        b.add(&key_cost(k)?)?;
        if k == "items" {
            continue;
        }
        let mut x = Budget::default();
        x.walk(v, 1)?;
        b.add(&x)?;
    }
    normalize::limit("LIMIT_ITEMS", count as u64, normalize::LIMIT_ITEMS as u64)?;
    b.add(&Budget { nodes: 1, string_units: 0, estimated: count as u64 + 2 })?;
    match &parts {
        Parts::Given(items, _) => {
            for it in items.iter() {
                match it {
                    ItemIn::Trusted(t) => b.add(&t.budget)?,
                    ItemIn::Checked(_, raw) => b.add(raw)?,
                    ItemIn::Raw(v) => {
                        let mut x = Budget::default();
                        x.walk(v, 2)?;
                        b.add(&x)?;
                    }
                }
            }
        }
        Parts::Same(m) => {
            for t in m.items.iter() {
                b.add(&t.budget)?;
            }
        }
    }
    let (top, items) = normalize::normalize_top(top, || match parts {
        Parts::Same(m) => Ok((m.items.clone(), true)),
        Parts::Given(items, current) => {
            let items: Vec<Arc<Item>> = items.iter().map(|i| i.resolve(bodies)).collect::<R<_>>()?;
            // (each clip's id where the job, whose ids are all different, had it: still all different)
            let unique = current.is_some_and(|c| c.items.len() == items.len() && c.items.iter().zip(&items).all(|(a, b)| Arc::ptr_eq(a, b) || a.id() == b.id()));
            Ok((Arc::new(items), unique))
        }
    })?;
    Ok(Manifest { top, items })
}

/// The moves a change makes (`JobState::to`, `ItemState::to`): the job's
/// state, each clip it changes, and each clip it adds (queued, or skipped
/// when it is converted already). A clip handed back unchanged is not
/// looked at again. The refused clip's id is in `path`.
fn check_moves(current: &Manifest, next: &Manifest) -> R<()> {
    current.state().to(next.state())?;
    let mut by_id: Option<HashMap<&str, &Arc<Item>>> = None;
    for (i, item) in next.items.iter().enumerate() {
        // (the same clip at the same place: not looked into)
        if current.items.get(i).is_some_and(|c| Arc::ptr_eq(c, item)) {
            continue;
        }
        let at = current.items.get(i).filter(|c| c.id() == item.id());
        let before = match at {
            Some(c) => Some(c),
            None => by_id.get_or_insert_with(|| current.items.iter().map(|c| (c.id(), c)).collect()).get(item.id()).copied(),
        };
        let to = item.state();
        let refusal = match before {
            Some(b) if b.state()==ItemState::Skipped && matches!(b.str("resultCode").as_deref(), Some("folder-not-writable" | "clip-in-use")) && to==ItemState::Queued => None,
            Some(b) => b.state().to(to).err(),
            None if to.is_initial() => None,
            None => Some(CError::new(states::INVALID_STATE_TRANSITION, format!("A clip cannot be added as {to}."))),
        };
        if let Some(mut e) = refusal {
            e.path = Some(item.id().to_string());
            return Err(e);
        }
    }
    Ok(())
}

// ---- files -------------------------------------------------------------------

fn code_of(e: &io::Error) -> &'static str {
    super::owned::errno_code(e)
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Number.prototype.toString(36)
pub fn base36(mut n: u64) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

/// crypto.randomUUID()
pub fn random_uuid() -> R<String> {
    use rand_core::RngCore;
    let mut b = [0u8; 16];
    rand_core::OsRng.try_fill_bytes(&mut b).map_err(|_| CError::new("RANDOM_FAILED", "no random bytes"))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = super::tesla_sei::hex(&b);
    Ok(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

/// String.prototype.localeCompare (ICU root collation) for job folder names,
/// which only hold [a-z0-9_-]: '_' < '-' < digits < letters.
pub fn locale_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |c: char| -> u32 {
        match c {
            '_' => 0,
            '-' => 1,
            '0'..='9' => 10 + (c as u32 - '0' as u32),
            'a'..='z' => 100 + (c as u32 - 'a' as u32),
            other => 1000 + other as u32,
        }
    };
    a.chars().map(key).cmp(b.chars().map(key))
}

#[derive(Debug, Clone, PartialEq)]
struct Identity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

fn identity_of(m: &fs::Metadata) -> Identity {
    Identity { dev: m.dev(), ino: m.ino(), size: m.len(), mtime: (m.mtime(), m.mtime_nsec()), ctime: (m.ctime(), m.ctime_nsec()) }
}

fn same_identity(a: &Identity, b: &Identity) -> bool {
    a.dev == b.dev && a.ino == b.ino && a.size == b.size && a.mtime == b.mtime
}

/// fs.Stats mtimeMs, as Node computes it
pub fn mtime_ms(m: &fs::Metadata) -> f64 {
    m.mtime() as f64 * 1e3 + m.mtime_nsec() as f64 / 1e6
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct JournalState {
    records: u64,
    bytes: u64,
}

struct Cached {
    manifest: Manifest,
    identity: Identity,
    journal: JournalState,
}

/// list_strict(): the jobs read in full, and those whose record does not replay.
#[derive(Default)]
pub struct Strict {
    pub manifests: Vec<Manifest>,
    pub damaged: Vec<Damaged>,
}

/// A job whose record does not replay: its job file and the journal lines that are JSON.
pub struct Damaged {
    pub id: String,
    pub parts: Vec<Value>,
}

struct Paths {
    directory: PathBuf,
    manifest: PathBuf,
    temporary: PathBuf,
    journal: PathBuf,
}

enum ReadOutcome {
    Missing,
    Changed,
    Oversized,
    Bytes(Vec<u8>),
}

/// Kill points for the crash tests (crashPoints.js wraps the store the same
/// way): called around each transition.
pub trait StoreHooks: Send + Sync {
    fn before_write(&self, _patch: &Patch, _current: &Manifest) {}
    fn after_write(&self, _next: &Manifest, _previous: Option<&Manifest>) {}
}

pub type Unreadable = Box<dyn Fn(&str, &CError) + Send + Sync>;

pub struct JobStore {
    root: PathBuf,
    pub(super) cleanup_held: std::sync::atomic::AtomicBool,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    last_written: Mutex<HashMap<String, Cached>>,
    quarantine_seq: AtomicU64,
    summary_cache: Mutex<HashMap<String, (String, Arc<Value>)>>,
    on_unreadable: Unreadable,
    hooks: Option<Arc<dyn StoreHooks>>,
    last_seen: Mutex<HashMap<String, Manifest>>,
    /// per job: the file the clips its changes make are kept in (`Bodies`), until the job file
    /// is next written whole (its clips are then kept in a new one, the old one let go)
    homes: Mutex<HashMap<String, Arc<Bodies>>>,
}

impl JobStore {
    /// createJobStore({ rootDir })
    pub fn new(root: &Path) -> R<JobStore> {
        if !root.is_absolute() {
            return Err(CError::type_error("rootDir must be an absolute path"));
        }
        Ok(JobStore {
            root: super::owned::resolve(root),
            cleanup_held: Default::default(),
            locks: Mutex::new(HashMap::new()),
            last_written: Mutex::new(HashMap::new()),
            quarantine_seq: AtomicU64::new(0),
            summary_cache: Mutex::new(HashMap::new()),
            on_unreadable: Box::new(|id, e| super::say::warn_once(format!("[CONVERTER] Skipped job {} that could not be read: {}", id, e.code_or(&e.message)))),
            hooks: None,
            last_seen: Mutex::new(HashMap::new()),
            homes: Mutex::new(HashMap::new()),
        })
    }
    pub fn with_unreadable(mut self, f: Unreadable) -> JobStore {
        self.on_unreadable = f;
        self
    }
    pub fn with_hooks(mut self, h: Arc<dyn StoreHooks>) -> JobStore {
        self.hooks = Some(h);
        self
    }
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn exclusive<T>(&self, id: &str, f: impl FnOnce() -> R<T>) -> R<T> {
        assert_safe_job_id(id)?;
        let lock = self.locks.lock().unwrap().entry(id.to_string()).or_default().clone();
        let _g = lock.lock().unwrap_or_else(|p| p.into_inner());
        f()
    }

    fn job_paths(&self, id: &str) -> R<Paths> {
        assert_safe_job_id(id)?;
        let directory = self.root.join(id);
        if directory.parent() != Some(self.root.as_path()) {
            return Err(se("UNSAFE_JOB_PATH"));
        }
        Ok(Paths { manifest: directory.join(MANIFEST_NAME), temporary: directory.join(TEMPORARY_MANIFEST_NAME), journal: directory.join(JOURNAL_NAME), directory })
    }

    fn ensure_root(&self) -> R<PathBuf> {
        fs::create_dir_all(&self.root)?;
        let st = fs::symlink_metadata(&self.root)?;
        if !st.is_dir() || st.file_type().is_symlink() {
            return Err(se("UNSAFE_JOB_PATH"));
        }
        Ok(fs::canonicalize(&self.root)?)
    }

    fn assert_contained(&self, directory: &Path, canonical_root: &Path) -> R<()> {
        let st = fs::symlink_metadata(directory)?;
        if !st.is_dir() || st.file_type().is_symlink() {
            return Err(se("UNSAFE_JOB_PATH"));
        }
        let canonical = fs::canonicalize(directory)?;
        match canonical.strip_prefix(canonical_root) {
            Ok(rel) if !rel.as_os_str().is_empty() && !rel.to_string_lossy().starts_with("..") => Ok(()),
            _ => Err(se("UNSAFE_JOB_PATH")),
        }
    }

    fn ensure_job_directory(&self, id: &str) -> R<Paths> {
        let paths = self.job_paths(id)?;
        let root = self.ensure_root()?;
        if let Err(e) = fs::create_dir(&paths.directory) {
            if code_of(&e) != "EEXIST" {
                return Err(e.into());
            }
        }
        Self::sync_directory(&root)?;
        self.assert_contained(&paths.directory, &root)?;
        Ok(paths)
    }

    fn open_existing_job_directory(&self, id: &str) -> R<Option<Paths>> {
        let paths = self.job_paths(id)?;
        let root = self.ensure_root()?;
        match self.assert_contained(&paths.directory, &root) {
            Ok(()) => Ok(Some(paths)),
            Err(e) if e.code == "ENOENT" => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn sync_directory(dir: &Path) -> io::Result<()> {
        super::replacement_storage::sync_parent(dir)
    }

    fn open_temporary(temporary: &Path) -> io::Result<File> {
        let open = || OpenOptions::new().write(true).create_new(true).mode(0o600).open(temporary);
        match open() {
            Ok(f) => return Ok(f),
            Err(e) if code_of(&e) != "EEXIST" => return Err(e),
            Err(_) => {}
        }
        let st = fs::symlink_metadata(temporary)?;
        if !st.is_file() || st.file_type().is_symlink() {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        fs::remove_file(temporary)?;
        open()
    }

    fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
        let mut attempt = 0;
        loop {
            match fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if !["EACCES", "EBUSY", "EPERM", "ENOTEMPTY"].contains(&code_of(&e)) || attempt == 3 {
                        return Err(e);
                    }
                    sleep_ms(50 * (attempt + 1));
                    attempt += 1;
                }
            }
        }
    }

    /// A new file to keep clips in, in the job store's folder (None where none can be made:
    /// the clips are then kept in memory).
    fn new_bodies(&self) -> Option<Arc<Bodies>> {
        Bodies::create(&self.root).ok()
    }

    /// The file the clips a change of job `id` makes are kept in.
    fn home(&self, id: &str) -> Option<Arc<Bodies>> {
        let mut homes = self.homes.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(b) = homes.get(id) {
            return Some(b.clone());
        }
        let b = self.new_bodies()?;
        homes.insert(id.to_string(), b.clone());
        Some(b)
    }

    /// The job file written whole (job.json.tmp, then renamed over job.json), the clips read one
    /// at a time from where they are kept; they are kept in a new file from then on, which takes
    /// the place of the job's old one (the old one is let go once no clip is kept in it).
    fn atomic_write(&self, id: &str, paths: &Paths, manifest: &Manifest) -> R<()> {
        let (head, tail) = manifest.json_parts();
        let items = &manifest.items;
        let size = head.len() + tail.len() + 1 + items.len().saturating_sub(1) + items.iter().map(|i| i.json_len()).sum::<usize>();
        normalize::limit("LIMIT_BYTES (serialized)", size as u64, normalize::LIMIT_BYTES)?;
        let mut to = self.new_bodies();
        let mut batch = Batch::default();
        let mut in_batch: Vec<u64> = Vec::new();
        let mut placed: Vec<u64> = Vec::with_capacity(if to.is_some() { items.len() } else { 0 });
        let flush = |batch: &mut Batch, in_batch: &mut Vec<u64>, placed: &mut Vec<u64>, to: &mut Option<Arc<Bodies>>| {
            let Some(b) = to.as_ref() else { return };
            match batch.write(b) {
                Ok(base) => placed.extend(in_batch.drain(..).map(|at| base + at)),
                Err(_) => *to = None,
            }
        };
        let result = (|| -> io::Result<()> {
            let f = Self::open_temporary(&paths.temporary)?;
            let mut w = io::BufWriter::with_capacity(1 << 20, f);
            w.write_all(head.as_bytes())?;
            for (n, it) in items.iter().enumerate() {
                if n > 0 {
                    w.write_all(b",")?;
                }
                let json = it.json();
                w.write_all(json.as_bytes())?;
                if to.is_some() {
                    in_batch.push(batch.push(json.as_bytes()));
                    if batch.len() >= Batch::FULL {
                        flush(&mut batch, &mut in_batch, &mut placed, &mut to);
                    }
                }
            }
            w.write_all(tail.as_bytes())?;
            w.write_all(b"\n")?;
            let f = w.into_inner().map_err(|e| e.into_error())?;
            f.sync_all()?;
            drop(f);
            Self::rename_with_retry(&paths.temporary, &paths.manifest)?;
            Self::sync_directory(&paths.directory)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&paths.temporary);
            return Err(se("MANIFEST_WRITE_FAILED"));
        }
        flush(&mut batch, &mut in_batch, &mut placed, &mut to);
        let mut homes = self.homes.lock().unwrap_or_else(|p| p.into_inner());
        match to {
            Some(b) if placed.len() == items.len() => {
                for (it, at) in items.iter().zip(placed) {
                    let len = it.json_len();
                    it.placed(&b, at, len);
                }
                homes.insert(id.to_string(), b);
            }
            // (kept where they were: the job's file of clips stays as it is)
            _ => {}
        }
        Ok(())
    }

    /// true when no journal remains
    fn remove_journal(paths: &Paths) -> bool {
        for attempt in 0..4u64 {
            match fs::remove_file(&paths.journal) {
                Ok(()) => {
                    let _ = Self::sync_directory(&paths.directory);
                    return true;
                }
                Err(e) if code_of(&e) == "ENOENT" => return true,
                Err(e) => {
                    if !["EACCES", "EBUSY", "EPERM"].contains(&code_of(&e)) || attempt == 3 {
                        return false;
                    }
                    sleep_ms(50 * (attempt + 1));
                }
            }
        }
        false
    }

    fn write_full(&self, id: &str, paths: &Paths, manifest: &Manifest) -> R<bool> {
        self.atomic_write(id, paths, manifest)?;
        Ok(Self::remove_journal(paths))
    }

    fn append_journal(paths: &Paths, line: &str, existing: u64) -> R<()> {
        let r = (|| -> io::Result<()> {
            let mut f = if existing > 0 {
                let st = fs::symlink_metadata(&paths.journal)?;
                if !st.is_file() || st.file_type().is_symlink() || st.len() != existing {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                OpenOptions::new().append(true).open(&paths.journal)?
            } else {
                OpenOptions::new().write(true).create_new(true).mode(0o600).open(&paths.journal)?
            };
            f.write_all(line.as_bytes())?;
            f.sync_all()?;
            drop(f);
            if existing == 0 {
                Self::sync_directory(&paths.directory)?;
            }
            Ok(())
        })();
        r.map_err(|_| se("MANIFEST_WRITE_FAILED"))
    }

    fn read_journal(paths: &Paths) -> R<Option<Vec<u8>>> {
        let st = match fs::symlink_metadata(&paths.journal) {
            Ok(s) => s,
            Err(e) if code_of(&e) == "ENOENT" => return Ok(None),
            Err(_) => return Err(se("MANIFEST_READ_FAILED")),
        };
        if !st.is_file() || st.file_type().is_symlink() || st.len() > normalize::LIMIT_BYTES {
            return Err(se("MANIFEST_READ_FAILED"));
        }
        fs::read(&paths.journal).map(Some).map_err(|_| se("MANIFEST_READ_FAILED"))
    }

    /// The journal, to be read as it is replayed (None: there is none, or it is empty).
    fn open_journal(paths: &Paths) -> R<Option<File>> {
        let st = match fs::symlink_metadata(&paths.journal) {
            Ok(s) => s,
            Err(e) if code_of(&e) == "ENOENT" => return Ok(None),
            Err(_) => return Err(se("MANIFEST_READ_FAILED")),
        };
        if !st.is_file() || st.file_type().is_symlink() || st.len() > normalize::LIMIT_BYTES {
            return Err(se("MANIFEST_READ_FAILED"));
        }
        if st.len() == 0 {
            return Ok(None);
        }
        File::open(&paths.journal).map(Some).map_err(|_| se("MANIFEST_READ_FAILED"))
    }

    /// A clip of a journal record, made as it is read (kept in `bodies`, not held as the
    /// record's value until every record is read); one that cannot be made is left as the
    /// value, refused (or not) as before when the job is put together.
    fn replayed_clip(raw: Value, bodies: Option<&Arc<Bodies>>) -> ItemIn {
        let mut budget = Budget::default();
        if budget.walk(&raw, 2).is_err() {
            return ItemIn::Raw(raw);
        }
        match Item::made(&raw) {
            Ok(item) => {
                let item = Arc::new(item);
                if let Some(b) = bodies {
                    item.keep_in(b);
                }
                ItemIn::Checked(item, budget)
            }
            Err(_) => ItemIn::Raw(raw),
        }
    }

    /// Replay committed journal records on top of the base manifest. Only the
    /// final line may be incomplete; it is ignored. The journal is read a record at a time.
    fn replay_journal(base: &Manifest, mut journal: impl io::BufRead, bodies: Option<&Arc<Bodies>>) -> R<Manifest> {
        let mut line_index = 0;
        let mut top = base.top.clone();
        let mut revision = base.revision();
        let mut items: Vec<ItemIn> = base.items.iter().cloned().map(ItemIn::Trusted).collect();
        let mut replayed = false;
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            journal.read_until(b'\n', &mut bytes).map_err(|_| se("MANIFEST_READ_FAILED"))?;
            // (the end, or a last line not written whole)
            if bytes.pop() != Some(b'\n') {
                break;
            }
            let line = String::from_utf8_lossy(&bytes);
            line_index += 1;
            let bad = |rule| normalize::refused(&format!("journal.line{}", line_index), rule);
            let mut record: Value = serde_json::from_str(&line).map_err(|_| bad("invalid JSON"))?;
            let Some(rm) = record.as_object_mut() else { return Err(bad("expected object")) };
            let Some(r) = rm.get("r").and_then(normalize::safe_int_of) else { return Err(bad("r: expected safe integer revision")) };
            let Some(rtop) = rm.get("top").and_then(Value::as_object) else { return Err(bad("top: expected object")) };
            let Some(set) = rm.get("set").and_then(Value::as_array) else { return Err(bad("set: expected array")) };
            if rtop.get("revision").and_then(Value::as_f64) != Some(r as f64) || rtop.contains_key("items") {
                return Err(bad("top.revision must equal r; top must not contain items"));
            }
            if r <= revision {
                continue;
            }
            if r != revision + 1 {
                return Err(bad("r: revisions must be consecutive"));
            }
            // (a record that does not replay fails the whole replay: the clips are changed in place)
            for entry in set {
                let Some(pair) = entry.as_array() else { return Err(bad("set entry: expected array")) };
                if pair.len() != 2 {
                    return Err(bad("set entry: expected index and item pair"));
                }
                let Some(index) = normalize::safe_int_of(&pair[0]).filter(|i| *i >= 0 && (*i as usize) < items.len()) else { return Err(bad("set index: outside item array")) };
                let incoming_id = pair[1].as_object().and_then(|o| o.get("id"));
                if !items[index as usize].id_is(incoming_id) || incoming_id.is_none() {
                    return Err(bad("set item.id must match the item at its index"));
                }
            }
            let Some(Value::Object(rtop)) = rm.shift_remove("top") else { return Err(bad("invalid record")) };
            let Some(Value::Array(set)) = rm.shift_remove("set") else { return Err(bad("invalid record")) };
            for entry in set {
                let Value::Array(mut pair) = entry else { return Err(bad("invalid record")) };
                let raw = pair.pop().unwrap();
                let index = normalize::safe_int_of(&pair[0]).unwrap() as usize;
                items[index] = Self::replayed_clip(raw, bodies);
            }
            if let Some(add) = rm.shift_remove("add") {
                match add {
                    Value::Array(a) if !a.is_empty() => items.extend(a.into_iter().map(|raw| Self::replayed_clip(raw, bodies))),
                    _ => return Err(bad("add: expected nonempty item array")),
                }
            }
            top = rtop;
            revision = r;
            replayed = true;
        }
        if !replayed {
            return Ok(base.clone());
        }
        normalize_parts(&top, Parts::Given(&items, None), bodies)
    }

    fn bounded_read(path: &Path) -> R<(ReadOutcome, Option<Identity>)> {
        let first = match fs::symlink_metadata(path) {
            Ok(s) => s,
            Err(e) if code_of(&e) == "ENOENT" => return Ok((ReadOutcome::Missing, None)),
            Err(_) => return Err(se("MANIFEST_READ_FAILED")),
        };
        if !first.is_file() || first.file_type().is_symlink() {
            return Err(se("MANIFEST_READ_FAILED"));
        }
        let fid = identity_of(&first);
        if fid.size > normalize::LIMIT_BYTES {
            return Ok((ReadOutcome::Oversized, Some(fid)));
        }
        let r = (|| -> io::Result<(ReadOutcome, Option<Identity>)> {
            let mut f = File::open(path)?;
            let opened = identity_of(&f.metadata()?);
            if !same_identity(&fid, &opened) || opened.size > normalize::LIMIT_BYTES {
                return Ok((ReadOutcome::Changed, Some(opened)));
            }
            let mut buf = Vec::with_capacity(opened.size as usize + 1);
            (&mut f).take(opened.size + 1).read_to_end(&mut buf)?;
            let closed = identity_of(&f.metadata()?);
            if !same_identity(&opened, &closed) || buf.len() as u64 != opened.size {
                return Ok((ReadOutcome::Changed, Some(closed)));
            }
            Ok((ReadOutcome::Bytes(buf), Some(opened)))
        })();
        r.map_err(|_| se("MANIFEST_READ_FAILED"))
    }

    /// A damaged job file (or journal) is copied aside once: the copy is named by its content, so the
    /// same damage read again (every poll lists the jobs) is not copied again and the data disk does
    /// not fill. The job file and journal themselves stay as they are.
    fn quarantine(&self, paths: &Paths, bytes: &[u8]) -> R<bool> {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes);
        let tag: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
        let target = paths.directory.join(format!("{}.corrupt-{}", MANIFEST_NAME, tag));
        if fs::symlink_metadata(&target).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64) {
            return Ok(true);
        }
        let mut created: Option<PathBuf> = None;
        let r = (|| -> io::Result<()> {
            let mut file = None;
            for _ in 0..1000 {
                let seq = self.quarantine_seq.fetch_add(1, Ordering::SeqCst) + 1;
                let p = paths.directory.join(format!("{}.corrupt-{}-{}-{}-{}.tmp", MANIFEST_NAME, tag, base36(now_ms()), std::process::id(), seq));
                match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&p) {
                    Ok(f) => {
                        created = Some(p);
                        file = Some(f);
                        break;
                    }
                    Err(e) if code_of(&e) == "EEXIST" => continue,
                    Err(e) => return Err(e),
                }
            }
            let Some(mut f) = file else { return Err(io::Error::from_raw_os_error(libc::EEXIST)) };
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            // (a copy torn by an earlier stop, at the same name, is replaced whole)
            fs::rename(created.as_ref().unwrap(), &target)?;
            created = None;
            Self::sync_directory(&paths.directory)
        })();
        match r {
            Ok(()) => Ok(true),
            Err(_) => {
                if let Some(p) = created {
                    let _ = fs::remove_file(p);
                }
                Err(se("MANIFEST_QUARANTINE_FAILED"))
            }
        }
    }

    fn read_manifest(&self, id: &str) -> R<Option<Manifest>> {
        let Some(paths) = self.open_existing_job_directory(id)? else { return Ok(None) };
        // (the clips read are kept in a file of their own: let go with the copy of the job read)
        let bodies = self.new_bodies();
        for _ in 0..2 {
            // the job file read a clip at a time, as this store writes it
            let streamed = match stream::read_job_file(&paths.manifest, bodies.as_ref())? {
                stream::Streamed::Missing => return Ok(None),
                stream::Streamed::Changed => continue,
                stream::Streamed::Read(m) if m.id() == id => Some(m),
                _ => None,
            };
            let base = match streamed {
                Some(base) => base,
                // any other job file (one the stream did not read through: damaged, or not as
                // this store writes it) read whole, as it always was
                None => {
                    let (read, _) = Self::bounded_read(&paths.manifest)?;
                    let bytes = match read {
                        ReadOutcome::Missing => return Ok(None),
                        ReadOutcome::Changed => continue,
                        ReadOutcome::Oversized => return Err(se("MANIFEST_READ_FAILED")),
                        ReadOutcome::Bytes(b) => b,
                    };
                    let base = serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes)).ok().and_then(|v| normalize_manifest(&v).ok()).filter(|m| m.id() == id);
                    match base {
                        Some(base) => {
                            if let Some(b) = &bodies {
                                for it in base.items.iter() {
                                    it.keep_in(b);
                                }
                            }
                            base
                        }
                        None => {
                            if self.quarantine(&paths, &bytes)? {
                                return Err(se("CORRUPT_MANIFEST"));
                            }
                            continue;
                        }
                    }
                }
            };
            let Some(journal) = Self::open_journal(&paths)? else { return Ok(Some(base)) };
            match Self::replay_journal(&base, io::BufReader::with_capacity(1 << 16, journal), bodies.as_ref()) {
                Ok(m) if m.id() == id => return Ok(Some(m)),
                // (the journal could not be read: an error, as when it was read whole first)
                Err(e) if e.code == "MANIFEST_READ_FAILED" => return Err(e),
                Err(e) => report_refusal(id, "journal replay", &e),
                Ok(_) => report_refusal(id, "journal replay", &se("INVALID_MANIFEST")),
            }
            let journal = Self::read_journal(&paths)?.unwrap_or_default();
            if self.quarantine(&paths, &journal)? {
                return Err(se("CORRUPT_MANIFEST"));
            }
        }
        Err(se("MANIFEST_READ_FAILED"))
    }

    /// create(initial): `initial` holds top-level fields and `items` (raw).
    pub fn create(&self, initial: &Map<String, Value>) -> R<Manifest> {
        diagnosed(initial.get("id").and_then(Value::as_str).unwrap_or("new"), "create", self.create_inner(initial))
    }

    fn create_inner(&self, initial: &Map<String, Value>) -> R<Manifest> {
        for k in initial.keys() {
            if !TOP_FIELDS.contains(&k.as_str()) {
                let mut e = se(if is_sensitive_field(k) { "SENSITIVE_MANIFEST_DATA" } else { "INVALID_MANIFEST" });
                e.path = Some(normalize::field_name(k));
                e.message = "field is not allowed".into();
                return Err(e);
            }
        }
        let id = match initial.get("id") {
            None => random_uuid()?,
            Some(Value::String(s)) => s.clone(),
            Some(_) => return Err(se("INVALID_JOB_ID")),
        };
        assert_safe_job_id(&id)?;
        if initial.get("schemaVersion").is_some_and(|v| v.as_f64() != Some(normalize::MANIFEST_VERSION as f64)) {
            return Err(se("UNSUPPORTED_MANIFEST_VERSION"));
        }
        let mut draft = Map::new();
        draft.insert("schemaVersion".into(), Value::from(normalize::MANIFEST_VERSION));
        draft.insert("id".into(), Value::String(id.clone()));
        draft.insert("state".into(), initial.get("state").cloned().unwrap_or_else(|| Value::from("discovering")));
        draft.insert("revision".into(), initial.get("revision").cloned().unwrap_or_else(|| Value::from(0)));
        if let Some(c) = initial.get("config") {
            draft.insert("config".into(), c.clone());
        }
        draft.insert("items".into(), initial.get("items").cloned().unwrap_or_else(|| Value::Array(vec![])));
        draft.insert("counters".into(), initial.get("counters").cloned().unwrap_or_else(super::contracts::create_empty_counters));
        draft.insert("summary".into(), initial.get("summary").cloned().unwrap_or(Value::Null));
        draft.insert("summaryDismissed".into(), Value::Bool(initial.get("summaryDismissed") == Some(&Value::Bool(true))));
        for k in TOP_FIELDS {
            if !draft.contains_key(k) {
                if let Some(v) = initial.get(k) {
                    draft.insert(k.into(), v.clone());
                }
            }
        }
        let safe = normalize_manifest(&Value::Object(draft))?;
        self.exclusive(&id, || {
            let paths = self.job_paths(&id)?;
            self.ensure_root()?;
            if let Err(e) = fs::create_dir(&paths.directory) {
                if code_of(&e) == "EEXIST" {
                    return Err(se("JOB_EXISTS"));
                }
                return Err(e.into());
            }
            let root = fs::canonicalize(&self.root)?;
            Self::sync_directory(&root)?;
            self.assert_contained(&paths.directory, &root)?;
            self.last_written.lock().unwrap().remove(&id);
            self.atomic_write(&id, &paths, &safe)?;
            Ok(safe.clone())
        })
    }

    /// save(manifest): a whole job (newer revision only).
    pub fn save(&self, manifest: &Value) -> R<Manifest> {
        diagnosed(manifest.get("id").and_then(Value::as_str).unwrap_or("unknown"), "save", self.save_inner(manifest))
    }

    fn save_inner(&self, manifest: &Value) -> R<Manifest> {
        let safe = normalize_manifest(manifest)?;
        let id = safe.id().to_string();
        self.exclusive(&id, || {
            if let Some(existing) = self.read_manifest(&id)? {
                if existing.to_json() == safe.to_json() {
                    return Ok(existing);
                }
                if safe.revision() <= existing.revision() {
                    return Err(se("STALE_MANIFEST_REVISION"));
                }
            }
            let paths = self.ensure_job_directory(&id)?;
            self.last_written.lock().unwrap().remove(&id);
            self.write_full(&id, &paths, &safe)?;
            Ok(safe.clone())
        })
    }

    pub fn load(&self, id: &str) -> R<Option<Manifest>> {
        assert_safe_job_id(id)?;
        diagnosed(id, "load", self.exclusive(id, || self.read_manifest(id)))
    }

    fn job_folders(&self) -> R<Vec<String>> {
        self.ensure_root()?;
        let entries = fs::read_dir(&self.root).map_err(|_| se("MANIFEST_READ_FAILED"))?;
        let mut names = Vec::new();
        for e in entries {
            let e = e.map_err(|_| se("MANIFEST_READ_FAILED"))?;
            let t = e.file_type().map_err(|_| se("MANIFEST_READ_FAILED"))?;
            let name = e.file_name().to_string_lossy().to_string();
            names.push((name, t.is_dir() && !t.is_symlink()));
        }
        names.sort_by(|a, b| locale_cmp(&a.0, &b.0));
        Ok(names.into_iter().filter(|(n, dir)| *dir && is_safe_id(n) && !is_windows_reserved(n)).map(|(n, _)| n).collect())
    }

    /// list(): every job that can be read (one that cannot does not stop the rest).
    pub fn list(&self) -> R<Vec<Manifest>> {
        let mut out = Vec::new();
        for name in self.job_folders()? {
            match self.exclusive(&name, || self.read_manifest(&name)) {
                Ok(Some(m)) => out.push(m),
                Ok(None) => {}
                Err(e) => {
                    if e.code != "CORRUPT_MANIFEST" {
                        (self.on_unreadable)(&name, &e);
                    }
                }
            }
        }
        Ok(out)
    }

    /// list(), refusing instead of skipping: every job folder's record must be read (one
    /// that cannot be, or that has a journal or a half-written record but no job file, is
    /// an error naming it). A corrupt record is set aside as list() does; while its job
    /// file or journal is still there, what can be read of them is returned as damaged.
    /// For the leftover-backup tidy, which touches a file only when no job can own it.
    pub fn list_strict(&self) -> Result<Strict, String> {
        let mut out = Strict::default();
        let names = self.job_folders().map_err(|e| format!("the job folders could not be listed ({})", e.code))?;
        for name in names {
            match self.exclusive(&name, || self.read_manifest(&name)) {
                Ok(Some(m)) => out.manifests.push(m),
                Ok(None) => {
                    let Ok(paths) = self.job_paths(&name) else { return Err(format!("job {name} could not be read")) };
                    let left = [&paths.journal, &paths.temporary].into_iter().find(|p| fs::symlink_metadata(p).is_ok());
                    if let Some(p) = left {
                        return Err(format!("job {name} has {} but no readable job file", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
                    }
                }
                Err(e) if e.code == "CORRUPT_MANIFEST" => {
                    // (set aside as list() does, but its job file and journal are still there:
                    // what can be read of them is kept as the job's, see Damaged)
                    if let Some(d) = self.exclusive(&name, || Ok(self.damaged(&name))).map_err(|e| format!("job {name} could not be read ({})", e.code))? {
                        out.damaged.push(d?);
                    }
                }
                Err(e) => return Err(format!("job {name} could not be read ({})", e.code)),
            }
        }
        Ok(out)
    }

    /// A job folder whose record does not replay: None once neither its job file nor its
    /// journal is there; the job file and each journal line that is JSON; Err when the job
    /// file is there but cannot be read as JSON.
    fn damaged(&self, id: &str) -> Option<Result<Damaged, String>> {
        let paths = self.job_paths(id).ok()?;
        let present = |p: &Path| fs::symlink_metadata(p).is_ok();
        if !present(&paths.manifest) && !present(&paths.journal) {
            return None;
        }
        let read = |p: &Path| -> Result<Option<Vec<u8>>, String> {
            match Self::bounded_read(p) {
                Ok((ReadOutcome::Bytes(b), _)) => Ok(Some(b)),
                Ok((ReadOutcome::Missing, _)) => Ok(None),
                _ => Err(format!("job {id}'s record is damaged and could not be read")),
            }
        };
        let mut parts = Vec::new();
        let r = (|| {
            match read(&paths.manifest)? {
                Some(b) => parts.push(serde_json::from_slice::<Value>(&b).map_err(|_| format!("job {id}'s record is damaged (its job file is not readable)"))?),
                None => return Err(format!("job {id}'s record is damaged (a journal but no job file)")),
            }
            if let Some(b) = read(&paths.journal)? {
                parts.extend(b.split(|c| *c == b'\n').filter_map(|l| serde_json::from_slice::<Value>(l).ok()));
            }
            Ok(())
        })();
        Some(r.map(|()| Damaged { id: id.to_string(), parts }))
    }

    fn stamp_of(&self, id: &str) -> R<String> {
        let paths = self.job_paths(id)?;
        let part = |p: &Path| match fs::metadata(p) {
            Ok(st) => format!("{}:{}", st.len(), super::contracts::js_round(mtime_ms(&st) * 1000.0) as i64),
            Err(_) => "-".into(),
        };
        Ok(format!("{}|{}", part(&paths.manifest), part(&paths.journal)))
    }

    fn saved_summary(&self, id: &str, stamp: &str) -> Option<Value> {
        let dir = self.job_paths(id).ok()?.directory;
        let saved: Value = serde_json::from_slice(&fs::read(dir.join(SUMMARY_NAME)).ok()?).ok()?;
        if saved.get("v") != Some(&Value::from(1)) || saved.get("stamp").and_then(Value::as_str) != Some(stamp) {
            return None;
        }
        let summary = saved.get("summary")?;
        if summary.get("id").and_then(Value::as_str) != Some(id) || !summary.get("items").is_some_and(Value::is_array) {
            return None;
        }
        Some(summary.clone())
    }

    fn save_summary(&self, id: &str, stamp: &str, summary: &Value) {
        if !JobState::parse(summary["state"].as_str().unwrap_or("")).is_terminal() {
            return;
        }
        let Ok(paths) = self.job_paths(id) else { return };
        let temporary = paths.directory.join(format!("{}.{}.tmp", SUMMARY_NAME, std::process::id()));
        let body = serde_json::json!({ "v": 1, "stamp": stamp, "summary": summary });
        let ok = fs::write(&temporary, serde_json::to_string(&body).unwrap()).and_then(|_| fs::rename(&temporary, paths.directory.join(SUMMARY_NAME)));
        if ok.is_err() {
            let _ = fs::remove_file(&temporary);
        }
    }

    /// Startup cleanup requires a fresh replay of every job, including terminal jobs.
    /// Cached summaries cannot establish readability or coverage of a damaged journal.
    pub fn startup_summaries(&self) -> R<(Vec<Arc<Value>>, bool)> {
        let mut jobs = Vec::new();
        let mut complete = true;
        for id in self.job_folders()? {
            match self.exclusive(&id, || self.read_manifest(&id)) {
                Ok(Some(m)) => jobs.push(Arc::new(summarize(&m))),
                Ok(None) => {
                    let paths = self.job_paths(&id)?;
                    complete &= [&paths.manifest, &paths.journal, &paths.temporary].iter()
                        .all(|p| matches!(fs::symlink_metadata(p), Err(e) if e.kind() == io::ErrorKind::NotFound));
                }
                Err(error) => {
                    complete = false;
                    if error.code != "CORRUPT_MANIFEST" { (self.on_unreadable)(&id, &error); }
                }
            }
        }
        self.cleanup_held.store(!complete, Ordering::Release);
        Ok((jobs, complete))
    }

    /// summaries(): every job without its clip list, the clip results counted.
    pub fn summaries(&self) -> R<Vec<Arc<Value>>> {
        Ok(self.summaries_but(&|_| false)?.into_iter().filter_map(|s| s.ok()).collect())
    }

    /// List the accepted runtime summaries in place of their manifests on disk.
    pub fn summaries_with_live(&self, live: &HashMap<String, Value>) -> R<Vec<Arc<Value>>> {
        let listed = self.summaries_but(&|name| live.contains_key(name))?;
        Ok(listed.into_iter().map(|row| row.unwrap_or_else(|name| Arc::new(live[&name].clone()))).collect())
    }

    /// List a job the caller holds as Err(id), in folder order. Its accepted runtime
    /// supplies the summary without reading or replaying its changing manifest.
    pub fn summaries_but(&self, held: &dyn Fn(&str) -> bool) -> R<Vec<Result<Arc<Value>, String>>> {
        let names = self.job_folders()?;
        let mut out = Vec::new();
        for name in &names {
            if held(name) {
                out.push(Err(name.clone()));
                continue;
            }
            let mut read_at: Option<String> = None;
            let r = (|| -> R<Option<Result<Arc<Value>, String>>> {
                let stamp = self.stamp_of(name)?;
                read_at = Some(stamp.clone());
                if let Some((s, v)) = self.summary_cache.lock().unwrap().get(name) {
                    if *s == stamp {
                        // (null: this job's files, as they are, were found damaged; not read again)
                        return Ok(if v.is_null() { None } else { Some(Ok(v.clone())) });
                    }
                }
                if let Some(saved) = self.saved_summary(name, &stamp) {
                    let v = Arc::new(saved);
                    self.summary_cache.lock().unwrap().insert(name.clone(), (stamp, v.clone()));
                    return Ok(Some(Ok(v)));
                }
                let Some(m) = self.exclusive(name, || self.read_manifest(name))? else {
                    self.summary_cache.lock().unwrap().remove(name);
                    return Ok(None);
                };
                let summary = summarize(&m);
                self.save_summary(name, &stamp, &summary);
                let v = Arc::new(summary);
                self.summary_cache.lock().unwrap().insert(name.clone(), (stamp, v.clone()));
                Ok(Some(Ok(v)))
            })();
            match r {
                Ok(Some(v)) => out.push(v),
                Ok(None) => {}
                Err(e) => {
                    // a damaged job is remembered by its files' stamp, so the next poll neither reads
                    // it nor copies it aside again; it is read again once either file changes
                    match read_at.filter(|_| e.code == "CORRUPT_MANIFEST") {
                        Some(stamp) => {
                            self.summary_cache.lock().unwrap().insert(name.clone(), (stamp, Arc::new(Value::Null)));
                        }
                        None => {
                            self.summary_cache.lock().unwrap().remove(name);
                        }
                    }
                    if e.code != "CORRUPT_MANIFEST" {
                        (self.on_unreadable)(name, &e);
                    }
                }
            }
        }
        self.summary_cache.lock().unwrap().retain(|k, _| names.contains(k));
        Ok(out)
    }

    /// Whether nothing needs this job's record any more: it ended before `before_ms`, owns no
    /// file, and has no clip to retry or recover and no next part.
    fn done_with(m: &Manifest, before_ms: i64) -> bool {
        let set = |k: &str| m.get(k).is_some_and(|v| !v.is_null());
        let next_part = set("moreAfter") && m.config().get("autoConvert") != Some(&Value::Bool(true));
        matches!(m.state(), JobState::Completed | JobState::Cancelled)
            && m.get("updatedAt").and_then(Value::as_i64).is_some_and(|at| at > 0 && at < before_ms)
            && !next_part
            && !["recovery", "replacementPhase", "activeItemId"].iter().any(|k| set(k))
            && !owns_any(&m.top)
            && m.items.iter().all(|i| i.state().is_terminal() && i.state() != ItemState::Failed && i.facts & (OWNED_PATHS | OWNS | CLEANUP_PENDING) == 0)
    }

    /// Delete the folder of a job nothing needs any more (done_with); false: it is kept. A
    /// folder with anything but the job's own three files (a record set aside or damaged) stays.
    pub fn remove_finished(&self, id: &str, before_ms: i64) -> R<bool> {
        self.exclusive(id, || {
            let Some(paths) = self.open_existing_job_directory(id)? else { return Ok(false) };
            for e in fs::read_dir(&paths.directory)? {
                let e = e?;
                let name = e.file_name();
                if !e.file_type()?.is_file() || ![MANIFEST_NAME, JOURNAL_NAME, SUMMARY_NAME].iter().any(|n| name == *n) {
                    return Ok(false);
                }
            }
            if !self.read_manifest(id)?.is_some_and(|m| Self::done_with(&m, before_ms)) {
                return Ok(false);
            }
            // (out of the list in one step: a stop halfway never leaves a job file without its
            // journal, which would read as an earlier state of the job)
            let gone = self.root.join(format!("{REMOVED_PREFIX}{id}"));
            fs::rename(&paths.directory, &gone)?;
            let _ = Self::sync_directory(&self.root);
            self.last_written.lock().unwrap().remove(id);
            self.summary_cache.lock().unwrap().remove(id);
            self.homes.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
            let _ = fs::remove_dir_all(&gone);
            Ok(true)
        })
    }

    /// The folders remove_finished took off the list and could not delete to the end.
    pub fn clear_removed(&self) {
        for e in fs::read_dir(&self.root).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(REMOVED_PREFIX) && e.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }

    /// discard(id): the job file is set aside (renamed, never deleted).
    pub fn discard(&self, id: &str) -> R<bool> {
        assert_safe_job_id(id)?;
        self.exclusive(id, || {
            let Some(paths) = self.open_existing_job_directory(id)? else { return Ok(false) };
            if let Some(m) = self.read_manifest(id)? {
                let unsettled = |owner: &Value| ["ownedPaths", "ownedArtifacts"].into_iter().any(|field|
                    ["replacementBackup", "replacementCandidate"].into_iter().any(|key| !owner[field][key].is_null()));
                if m.replacement_phase().is_some() || unsettled(&Value::Object(m.top.clone()))
                    || m.items.iter().any(|i| unsettled(&i.value()) || i.str("replacementPhase").is_some() || i.str("replacementDispute").is_some()) {
                    return Err(CError::new("RECOVERY_REQUIRED", "Recover this replacement before discarding the job."));
                }
            } else if !matches!(fs::symlink_metadata(&paths.journal), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                return Err(se("RECOVERY_REQUIRED"));
            }
            self.last_written.lock().unwrap().remove(id);
            self.homes.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
            let aside = paths.directory.join(format!("{}.set-aside-{}", MANIFEST_NAME, base36(now_ms())));
            if let Err(e) = fs::rename(&paths.manifest, &aside) {
                if code_of(&e) != "ENOENT" {
                    return Err(se("MANIFEST_WRITE_FAILED"));
                }
            }
            let _ = fs::remove_file(&paths.journal);
            let _ = fs::remove_file(&paths.temporary);
            let _ = Self::sync_directory(&paths.directory);
            Ok(true)
        })
    }

    fn remember_written(&self, id: &str, paths: &Paths, manifest: &Manifest, journal: JournalState) {
        let mut lw = self.last_written.lock().unwrap();
        match fs::symlink_metadata(&paths.manifest) {
            Ok(st) if st.is_file() && !st.file_type().is_symlink() => {
                lw.insert(id.to_string(), Cached { manifest: manifest.clone(), identity: identity_of(&st), journal });
            }
            _ => {
                lw.remove(id);
            }
        }
    }

    fn journal_bytes_on_disk(paths: &Paths) -> i64 {
        match fs::symlink_metadata(&paths.journal) {
            Ok(st) if st.is_file() && !st.file_type().is_symlink() => st.len() as i64,
            Ok(_) => -1,
            Err(e) if code_of(&e) == "ENOENT" => 0,
            Err(_) => -1,
        }
    }

    fn current_manifest(&self, id: &str) -> R<(Option<Manifest>, Option<JournalState>)> {
        let cached = self.last_written.lock().unwrap().remove(id);
        if let Some(c) = cached {
            if let Ok(paths) = self.job_paths(id) {
                if let Ok(st) = fs::symlink_metadata(&paths.manifest) {
                    let idn = identity_of(&st);
                    if st.is_file() && !st.file_type().is_symlink() && same_identity(&idn, &c.identity) && idn.ctime == c.identity.ctime && Self::journal_bytes_on_disk(&paths) == c.journal.bytes as i64 {
                        return Ok((Some(c.manifest), Some(c.journal)));
                    }
                }
            }
        }
        Ok((self.read_manifest(id)?, None))
    }

    fn journal_record(current: &Manifest, next: &Manifest) -> Option<String> {
        if next.items.len() < current.items.len() {
            return None;
        }
        let mut set = String::from("[");
        let mut n = 0;
        for (i, cur) in current.items.iter().enumerate() {
            let nx = &next.items[i];
            if Arc::ptr_eq(nx, cur) {
                continue;
            }
            if nx.id() != cur.id() {
                return None;
            }
            if n > 0 {
                set.push(',');
            }
            n += 1;
            set.push_str(&format!("[{},{}]", i, nx.json()));
        }
        set.push(']');
        let add = &next.items[current.items.len()..];
        let mut line = format!("{{\"r\":{},\"top\":{},\"set\":{}", next.revision(), serde_json::to_string(&next.top).unwrap(), set);
        if !add.is_empty() {
            line.push_str(",\"add\":");
            line.push_str(&items_json(add));
        }
        line.push_str("}\n");
        Some(line)
    }

    /// transition(id, patch): the job with these changes, one revision on.
    pub fn transition(&self, id: &str, patch: Patch) -> R<Manifest> {
        diagnosed(id, "transition", self.transition_inner(id, patch))
    }

    fn transition_inner(&self, id: &str, patch: Patch) -> R<Manifest> {
        assert_safe_job_id(id)?;
        for k in patch.top.keys() {
            if ["id", "schemaVersion", "revision", "items"].contains(&k.as_str()) {
                return Err(normalize::refused(&normalize::field_name(k), "field cannot be changed by a transition"));
            }
            if !TOP_FIELDS.contains(&k.as_str()) {
                let mut e = normalize::refused(&normalize::field_name(k), "field is not allowed");
                if is_sensitive_field(k) { e.code = "SENSITIVE_MANIFEST_DATA".into(); }
                return Err(e);
            }
        }
        let previous = self.hooks.as_ref().and_then(|_| self.last_seen.lock().unwrap().get(id).cloned());
        if let (Some(h), Some(prev)) = (&self.hooks, &previous) {
            h.before_write(&patch, prev);
        }
        let next = self.exclusive(id, || {
            let (current, journal) = self.current_manifest(id)?;
            let Some(current) = current else { return Err(se("JOB_NOT_FOUND")) };
            let mut top = current.top.clone();
            for (k, v) in &patch.top {
                top.insert(k.clone(), v.clone());
            }
            top.insert("revision".into(), Value::from(current.revision() + 1));
            let next = match &patch.items {
                Some(i) => normalize_parts(&top, Parts::Given(i, Some(&current)), self.home(id).as_ref())?,
                None => normalize_parts(&top, Parts::Same(&current), None)?,
            };
            if let Err(e) = check_moves(&current, &next) {
                super::say::warn_each("refused-change", format!("[CONVERTER] A change of job {} was refused: {}{}", id, e.message, e.path.as_deref().map(|p| format!(" (clip {p:?})")).unwrap_or_default()));
                return Err(e);
            }
            let paths = self.ensure_job_directory(id)?;
            let line = journal.filter(|j| j.records < JOURNAL_LIMIT_RECORDS).and_then(|_| Self::journal_record(&current, &next));
            let written = match (&line, journal) {
                (Some(l), Some(j)) if j.bytes + l.len() as u64 <= JOURNAL_LIMIT_BYTES => {
                    Self::append_journal(&paths, l, j.bytes)?;
                    Some(JournalState { records: j.records + 1, bytes: j.bytes + l.len() as u64 })
                }
                _ => {
                    if self.write_full(id, &paths, &next)? {
                        Some(JournalState { records: 0, bytes: 0 })
                    } else {
                        None
                    }
                }
            };
            match written {
                Some(w) if !next.state().is_terminal() => self.remember_written(id, &paths, &next, w),
                _ => {
                    self.last_written.lock().unwrap().remove(id);
                }
            }
            if next.state().is_terminal() {
                // (its clips stay where they are kept for as long as a copy of the job holds them)
                self.homes.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
            }
            Ok(next)
        })?;
        if let Some(h) = &self.hooks {
            h.after_write(&next, previous.as_ref());
            self.last_seen.lock().unwrap().insert(id.to_string(), next.clone());
        }
        Ok(next)
    }

    fn recovery_action(current: &Manifest, facts: &Facts) -> &'static str {
        use JobState::*;
        match current.state() {
            Staging | Encoding | WritingTelemetry | Verifying => {
                if facts.backup_exists || facts.final_valid {
                    return "manual-intervention";
                }
                let item = current.active_item();
                let nonempty = |v: Option<&Value>| v.and_then(Value::as_object).is_some_and(|o| !o.is_empty());
                let owns = nonempty(current.get("ownedPaths")) || nonempty(item.and_then(|i| i.get("ownedPaths")).as_ref());
                if facts.candidate_exists || facts.partial_exists || owns { "cleanup-and-restart-encoding" } else { "restart-encoding" }
            }
            Waiting => {
                if current.get("discoveryComplete") == Some(&Value::Bool(false)) { "resume-discovery" } else { "resume-queue" }
            }
            Discovering => "resume-discovery",
            Copying => {
                if facts.candidate_exists || facts.source_exists || facts.backup_exists {
                    return "manual-intervention";
                }
                if facts.partial_exists && facts.final_exists && facts.final_valid && facts.partial_final_proven {
                    return "finalize-copy";
                }
                match (facts.partial_exists, facts.final_exists, facts.final_valid) {
                    (false, false, false) => "restart-copy",
                    (false, true, true) => "finalize-copy",
                    (true, false, false) => "resume-copy",
                    _ => "manual-intervention",
                }
            }
            Replacing => {
                let has_expected = current.active_item().is_some_and(|i| i.get("expectedSource").as_ref().is_some_and(normalize::truthy));
                recovery::replacement_action(current.replacement_phase().as_ref(), Some(facts), has_expected)
            }
            Completed | Skipped | Failed | Paused | PausedNetwork | Cancelled | Unknown(_) => "manual-intervention",
        }
    }

    /// recover(id, inspectPaths, { reinspectReplacement })
    pub fn recover(&self, id: &str, inspect: &mut dyn FnMut(&Manifest) -> R<Facts>, reinspect_replacement: bool) -> R<Manifest> {
        assert_safe_job_id(id)?;
        let out = self.exclusive(id, || {
            let Some(stored) = self.read_manifest(id)? else { return Err(se("JOB_NOT_FOUND")) };
            let recovery_v = stored.get("recovery").cloned();
            let recorded = |k: &str| recovery_v.as_ref().and_then(|r| r.get(k)).and_then(Value::as_str);
            let phase = stored.replacement_phase().or_else(|| recorded("phase").map(ReplacementPhase::parse));
            let state = stored.state();
            let has_recovery = recovery_v.as_ref().is_some_and(normalize::truthy);
            let reinspect = reinspect_replacement
                && state == JobState::Paused
                && recorded("fromState").map(JobState::parse) == Some(JobState::Replacing)
                && stored.str("activeItemId").is_some()
                && phase.as_ref().is_some_and(ReplacementPhase::is_known);
            if !reinspect && (state.is_terminal() || (state.is_paused() && has_recovery)) {
                return Ok(stored);
            }
            let nonempty = |v: Option<&Value>| v.and_then(Value::as_object).is_some_and(|o| !o.is_empty());
            let owns_files = |i: &Arc<Item>| i.state().is_in_flight() && i.owns_paths();
            let job_owns = stored.str("activeItemId").is_some() && nonempty(stored.get("ownedPaths"));
            if !reinspect && state == JobState::Paused && !has_recovery && !job_owns && !stored.items.iter().any(owns_files) {
                return Ok(stored);
            }
            let mut current = stored.clone();
            if reinspect {
                current.top.insert("state".into(), JobState::Replacing.into());
                current.top.insert("replacementPhase".into(), phase.clone().unwrap().into());
                current.top.insert("recovery".into(), Value::Null);
            } else if (state == JobState::Paused && !has_recovery) || (state == JobState::Copying && current.config()["outputMode"] == "replace") {
                current.top.insert("state".into(), JobState::Encoding.into());
            }
            let facts = match inspect(&current) {
                Ok(f) => f,
                Err(e) => {
                    super::say::warn_once(format!("[CONVERTER] The interrupted clip's files could not be checked: {} {}", e.code_or("ERROR"), e.message.chars().take(300).collect::<String>()));
                    return Err(se("INSPECTION_FAILED"));
                }
            };
            let cstate = current.state();
            let mut rec = Map::new();
            rec.insert("fromState".into(), Value::from(if cstate.is_encoding_step() { JobState::Encoding } else { cstate.clone() }));
            if cstate == JobState::Replacing {
                rec.insert("phase".into(), current.get("replacementPhase").cloned().unwrap_or(Value::Null));
            }
            rec.insert("action".into(), Value::from(Self::recovery_action(&current, &facts)));
            let mut top = stored.top.clone();
            top.insert("state".into(), state.to(JobState::Paused)?.into());
            top.insert("revision".into(), Value::from(stored.revision() + 1));
            top.insert("recovery".into(), Value::Object(rec));
            if reinspect {
                top.insert("replacementPhase".into(), phase.unwrap().into());
            }
            let recovered = normalize_parts(&top, Parts::Same(&stored), None)?;
            let paths = self.ensure_job_directory(id)?;
            self.last_written.lock().unwrap().remove(id);
            self.write_full(id, &paths, &recovered)?;
            Ok(recovered)
        })?;
        if self.hooks.is_some() {
            self.last_seen.lock().unwrap().insert(id.to_string(), out.clone());
        }
        Ok(out)
    }
}

fn own_all(holder: &Map<String, Value>, owned: &mut Map<String, Value>) {
    let mut own = |v: Option<&Value>| {
        if let Some(Value::String(s)) = v {
            owned.insert(format!("p{}", owned.len()), Value::String(s.clone()));
        }
    };
    if let Some(Value::Object(p)) = holder.get("ownedPaths") {
        for v in p.values() {
            own(Some(v));
        }
    }
    if let Some(Value::Object(a)) = holder.get("ownedArtifacts") {
        for v in a.values() {
            own(v.get("path"));
        }
    }
    if let Some(p) = holder.get("publicationArtifact") {
        own(p.get("path"));
    }
}

/// summarize(manifest): all of it but its clip list, the clip results counted.
pub fn summarize(m: &Manifest) -> Value {
    let mut out = Map::new();
    for (k, v) in &m.top {
        if k != "items" {
            out.insert(k.clone(), v.clone());
        }
    }
    out.insert("items".into(), Value::Array(vec![]));
    let mut owned = Map::new();
    own_all(&m.top, &mut owned);
    let (mut converted, mut skipped, mut failed, mut progress) = (0, 0, 0, 0);
    for item in m.items.iter() {
        // (only a clip that names a file it owns is read back)
        if item.facts & OWNS != 0 {
            if let Value::Object(o) = item.value() {
                own_all(&o, &mut owned);
            }
        }
        match item.tally() {
            Tally::Converted => {
                converted += 1;
                progress += 1;
            }
            Tally::Skipped => skipped += 1,
            Tally::Failed => failed += 1,
            Tally::Other => {}
        }
    }
    out.insert("ownedPaths".into(), Value::Object(owned));
    out.insert("itemCounts".into(), serde_json::json!({ "converted": converted, "skipped": skipped, "failed": failed }));
    out.insert("progressClips".into(), Value::from(progress));
    out.insert("itemTotal".into(), Value::from(m.items.len()));
    Value::Object(out)
}
