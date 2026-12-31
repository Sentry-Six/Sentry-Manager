//! Vehicles (a port of server/vehicles.js): each has its own footage source,
//! an SMB share mounted at <footage root>/<id> or a folder already mounted
//! into the container, and its own Share keeping it healthy. They are kept
//! in the manager database's `vehicles` setting, as the Node server keeps
//! them.
//!
//! A folder vehicle must live under one of the folder roots (/footage, and
//! FOLDER_ROOTS and FOOTAGE_PATH) and can never be, contain or sit inside
//! the manager's own data, the app or system folders; no two vehicles may
//! share or nest inside each other's folders, or each other's SMB shares.

use super::ctx::{Ctx, Fail, Level, Res};
use super::mdb::DbResult;
use super::js;
use super::share::{Share, ShareEvent};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

const SYSTEM_DIRS: [&str; 7] = ["/proc", "/sys", "/dev", "/etc", "/root", "/run", "/boot"];
/// the mount point of Settings > Test connection (smbTest.js)
pub const TEST_ID: &str = "x-smb-test";

/// A vehicle as the rest of the server uses it.
#[derive(Debug, Clone)]
pub struct Vehicle {
    pub id: String,
    pub name: String,
    pub timezone: String,
    /// where its footage is inside the container (vehicles.js rootOf)
    pub root: PathBuf,
    /// { type: 'path', path } or the SMB source (with its password)
    pub source: Value,
    /// the record as stored in the `vehicles` setting
    pub raw: Value,
}

impl Vehicle {
    pub fn is_smb(&self) -> bool {
        self.source.get("type").and_then(Value::as_str) != Some("path")
    }

    /// The footage this vehicle's scans read: its folder, and for a share which share (a share is
    /// mounted on the same folder whichever it is). What is known of one is not used for another.
    pub fn source_key(&self) -> String {
        let root = self.root.to_string_lossy();
        if !self.is_smb() {
            return root.into_owned();
        }
        let s = |k: &str| self.source.get(k).map_or(String::new(), |v| v.as_str().map_or_else(|| v.to_string(), String::from));
        format!("{root} (SMB {} port {})", s("share"), s("port"))
    }
}

/// A plain folder vehicle (tests, tools).
pub fn folder_vehicle(id: &str, name: &str, timezone: &str, root: PathBuf) -> Vehicle {
    let source = json!({ "type": "path", "path": root.to_string_lossy() });
    let raw = json!({ "id": id, "name": name, "timezone": timezone, "source": source, "car": { "model": "auto", "generation": "auto" }, "createdAt": 0 });
    Vehicle { id: id.into(), name: name.into(), timezone: timezone.into(), root, source, raw }
}

/// safePath.js isInside
pub fn is_inside(abs: &Path, root: &Path) -> bool {
    abs == root || abs.starts_with(root)
}

fn real_or(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn bad(m: impl Into<String>) -> Fail {
    Fail::new(400, m)
}

/// The shallowest folder at most three levels down with clip folders in it, preferring one
/// called TeslaCam (vehicles.js findClipRoot); else None.
pub fn find_clip_root(root: &Path) -> Option<PathBuf> {
    crate::app::find_clip_root(root)
}

pub struct Options {
    pub footage_root: PathBuf,
    pub folder_roots: Vec<PathBuf>,
    pub protected_dirs: Vec<PathBuf>,
    pub mountinfo: PathBuf,
    /// process.env.TZ (the default time zone of a new vehicle)
    pub default_tz: Option<String>,
}

impl Options {
    /// As index.js makes them: FOOTAGE_ROOT, FOLDER_ROOTS, FOOTAGE_PATH; the data, app and run folders protected.
    pub fn from_env(data: &Path, app_root: &Path) -> Options {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let footage_root = super::safe_fs::resolve(Path::new(&env("FOOTAGE_ROOT").unwrap_or_else(|| "/footage".into())));
        let mut folder_roots = vec![footage_root.clone()];
        folder_roots.extend(env("FOLDER_ROOTS").unwrap_or_default().split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
        if let Some(p) = env("FOOTAGE_PATH") {
            folder_roots.push(PathBuf::from(p));
        }
        let run = env("RUN_DIR").unwrap_or_else(|| "/run/sentry-six-manager".into());
        Options {
            footage_root,
            folder_roots,
            protected_dirs: vec![data.to_path_buf(), app_root.to_path_buf(), PathBuf::from(run)],
            mountinfo: PathBuf::from("/proc/self/mountinfo"),
            default_tz: env("TZ"),
        }
    }
}

pub enum VehicleEvent {
    /// the list changed (announce 'vehicles')
    Changed,
    /// a share's status changed
    Status(String),
    /// a share became healthy or stopped being so
    Health(String, bool),
}

pub struct Vehicles {
    ctx: Arc<dyn Ctx>,
    footage_root: PathBuf,
    folder_roots: Vec<PathBuf>,
    protected_dirs: Vec<PathBuf>,
    mountinfo: PathBuf,
    default_tz: Option<String>,
    shares: RwLock<HashMap<String, Arc<Share>>>,
    studio_roots: Mutex<HashMap<String, (PathBuf, PathBuf, f64)>>,
    events: OnceLock<Box<dyn Fn(VehicleEvent) + Send + Sync>>,
    /// one add / update / remove at a time
    edit: Mutex<()>,
    /// the list could not be read the last time: logged once until it can
    unread: std::sync::atomic::AtomicBool,
    /// the addresses of shares' server names, as find_same_servers found them
    names: RwLock<Names>,
    /// the pairs of vehicles on one share that warn_same_share has logged
    told: Mutex<HashSet<(String, String)>>,
    /// how a name's addresses are looked up (tests: their own, without a network)
    lookup: Lookup,
}

/// real_or, giving up after a moment on a share that does not answer (the path as written then)
fn real_soon(p: &Path) -> PathBuf {
    let q = p.to_path_buf();
    super::share::with_timeout(std::time::Duration::from_secs(3), "Resolving the folder", move || std::fs::canonicalize(&q)).unwrap_or_else(|_| p.to_path_buf())
}

/// Refused when `root` overlaps the footage of one of `list` (other than `ignore`), as
/// written or as it really is (a symlink to another vehicle's folder is that folder).
fn overlap(list: &[Vehicle], root: &Path, ignore: Option<&str>) -> Res<()> {
    let root_real = real_soon(root);
    for v in list {
        if Some(v.id.as_str()) == ignore {
            continue;
        }
        let v_real = real_soon(&v.root);
        if [(root, v.root.as_path()), (root_real.as_path(), v_real.as_path())].iter().any(|(a, b)| is_inside(a, b) || is_inside(b, a)) {
            return Err(bad(format!("That folder overlaps the footage of {} ({}).", v.name, v.root.display())));
        }
    }
    Ok(())
}

/// (share_place)
type Place = (String, i64, Vec<String>);

/// Server names (in lower case) with their addresses; a name that gave none is not in it.
type Names = HashMap<String, Vec<IpAddr>>;
type Lookup = fn(&str) -> std::io::Result<Vec<IpAddr>>;

/// The longest adding or changing a vehicle waits for the addresses of servers' names.
const LOOKUP_WAIT: Duration = Duration::from_secs(3);
/// The same for find_same_servers, in the background.
const LOOKUP_WAIT_BEHIND: Duration = Duration::from_secs(10);

fn addresses_of(host: &str) -> std::io::Result<Vec<IpAddr>> {
    if cfg!(test) {
        return Err(std::io::Error::other("no network in tests"));
    }
    Ok((host, 445).to_socket_addrs()?.map(|a| a.ip()).collect())
}

/// The address a share's server is written as; None: it is a name.
fn literal(host: &str) -> Option<IpAddr> {
    host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>().ok().map(|a| a.to_canonical())
}

/// Whether two servers are the same one: by name, or by an address both have.
fn same_server(a: &str, b: &str, names: &Names) -> bool {
    let of = |h: &str| literal(h).map_or_else(|| names.get(h).cloned().unwrap_or_default(), |ip| vec![ip]);
    a == b || of(a).iter().any(|ip| of(b).contains(ip))
}

/// Where a share's files are: its server, its port and the folders of its path, all in lower
/// case (neither a server's name nor SMB's folders tell the cases apart). None: not a share.
fn share_place(source: &Value) -> Option<Place> {
    if source.get("type").and_then(Value::as_str) == Some("path") {
        return None;
    }
    let share = source.get("share")?.as_str()?.to_lowercase();
    let mut parts = share.split(['/', '\\']).filter(|p| !p.is_empty()).map(String::from);
    let host = parts.next()?;
    Some((host, source.get("port").and_then(Value::as_i64).unwrap_or(445), parts.collect()))
}

/// When two shares are the same folder, or one is inside the other: what a file's path in
/// `theirs` starts with that its path in `mine` does not, and what it starts with there instead
/// (each "" or folders ending with "/", in lower case). None: they have no file in common.
fn shares_meet(mine: &Value, theirs: &Value, names: &Names) -> Option<(String, String)> {
    let (a, b) = (share_place(mine)?, share_place(theirs)?);
    if same_server(&a.0, &b.0, names) { folders_meet(&a, &b) } else { None }
}

/// shares_meet, taking both servers for the same one.
fn folders_meet(a: &Place, b: &Place) -> Option<(String, String)> {
    let n = a.2.len().min(b.2.len());
    if a.1 != b.1 || a.2[..n] != b.2[..n] {
        return None;
    }
    let below = |rest: &[String]| rest.iter().map(|p| format!("{p}/")).collect::<String>();
    Some((below(&a.2[n..]), below(&b.2[n..])))
}

/// The server names whose addresses tell whether the share `source` and one of `list` (other than
/// `ignore`) are the same: only where the port and folders are, under two names.
fn names_to_ask(list: &[Vehicle], source: &Value, ignore: Option<&str>) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(mine) = share_place(source) else { return out };
    for theirs in list.iter().filter(|v| Some(v.id.as_str()) != ignore).filter_map(|v| share_place(&v.source)) {
        if mine.0 != theirs.0 && folders_meet(&mine, &theirs).is_some() {
            out.extend([mine.0.clone(), theirs.0].into_iter().filter(|h| literal(h).is_none()));
        }
    }
    out
}

/// Refused when the share `source` is, holds or is inside the share of one of `list` (other than
/// `ignore`), by its server's name or address (`names`).
fn share_overlap(list: &[Vehicle], source: &Value, ignore: Option<&str>, names: &Names) -> Res<()> {
    match list.iter().find(|v| Some(v.id.as_str()) != ignore && shares_meet(source, &v.source, names).is_some()) {
        Some(v) => Err(bad(format!("That share overlaps the footage of {} ({}).", v.name, v.source.get("share").map(js::string).unwrap_or_default()))),
        None => Ok(()),
    }
}

/// The setting with where each removed vehicle's footage was: { id: where_of }.
const REMOVED: &str = "removed-vehicles";
/// The setting with what was taken over from a removed share under another name or folder:
/// [[removed id, its where_of, the vehicle's id], ...] (take_protection `missed`), and what a removed
/// vehicle left to one on the same share (remove).
const TAKEN: &str = "removed-vehicles-taken";

/// `rel` without the folders `off` ("" or lower-case folders ending with "/") it starts with, in
/// any letter case; None when it does not start with them.
fn below<'a>(rel: &'a str, off: &str) -> Option<&'a str> {
    off.split_terminator('/').try_fold(rel, |rest, part| rest.split_once('/').filter(|(top, _)| top.to_lowercase() == part).map(|(_, r)| r))
}

/// Which footage a source is: its folder, or its share and port (never its password).
fn where_of(source: &Value) -> String {
    let s = |k: &str| source.get(k).filter(|v| !v.is_null()).map(js::string).unwrap_or_default();
    if source.get("type").and_then(Value::as_str) == Some("path") {
        s("path")
    } else {
        format!("{} port {}", s("share").to_lowercase(), s("port"))
    }
}

/// The share a removed vehicle's where_of is of; None: a folder.
fn share_of_where(at: &str) -> Option<Value> {
    let (share, port) = at.rsplit_once(" port ")?;
    if !share.starts_with("//") && !share.starts_with("\\\\") {
        return None;
    }
    Some(json!({ "type": "smb", "share": share, "port": port.parse::<i64>().ok() }))
}

/// The server names whose addresses tell whether the share `source` is the removed one at `at`
/// (as names_to_ask, of two that are both vehicles).
fn hosts_to_tell(source: &Value, at: &str) -> Vec<String> {
    let (Some(mine), Some(theirs)) = (share_place(source), share_of_where(at).and_then(|s| share_place(&s))) else { return Vec::new() };
    if mine.0 == theirs.0 || folders_meet(&mine, &theirs).is_none() {
        return Vec::new();
    }
    [mine.0, theirs.0].into_iter().filter(|h| literal(h).is_none()).collect()
}

/// The setting with the protected clips found a folder up or down: [[old path, new path], ...]
/// (app.rs follow_protection).
pub fn followed_key(id: &str) -> String {
    format!("protection-followed:{id}")
}

/// Forget what is kept of a vehicle that must not come back with its id: its cleanup rule, the
/// drives its footage was on (app.rs drive_gone), and which protected clips were followed.
pub fn forget_kept(db: &super::mdb::ManagerDb, id: &str) -> DbResult<()> {
    db.del(&format!("policy:{id}"))?;
    db.del(&super::policies::undated_key(id))?;
    db.del(&followed_key(id))?;
    db.del(&format!("footageMount:{id}"))
}

fn of_raw(raw: &Value, footage_root: &Path) -> Option<Vehicle> {
    let id = raw.get("id")?.as_str()?.to_string();
    let source = raw.get("source").cloned().unwrap_or(json!({}));
    let root = if source.get("type").and_then(Value::as_str) == Some("path") {
        PathBuf::from(source.get("path").and_then(Value::as_str).unwrap_or(""))
    } else {
        footage_root.join(&id)
    };
    Some(Vehicle {
        name: raw.get("name").map(js::string).unwrap_or_default(),
        timezone: raw.get("timezone").and_then(Value::as_str).unwrap_or("UTC").to_string(),
        id,
        root,
        source,
        raw: raw.clone(),
    })
}

impl Vehicles {
    pub fn new(ctx: Arc<dyn Ctx>, o: Options) -> Arc<Vehicles> {
        Vehicles::with_lookup(ctx, o, addresses_of)
    }

    fn with_lookup(ctx: Arc<dyn Ctx>, o: Options, lookup: Lookup) -> Arc<Vehicles> {
        let mut protected = o.protected_dirs;
        protected.extend(SYSTEM_DIRS.iter().map(PathBuf::from));
        Arc::new(Vehicles {
            ctx,
            footage_root: o.footage_root,
            folder_roots: o.folder_roots.iter().map(|r| super::safe_fs::resolve(r)).collect(),
            protected_dirs: protected.iter().map(|d| super::safe_fs::resolve(d)).collect(),
            mountinfo: o.mountinfo,
            default_tz: o.default_tz,
            shares: RwLock::new(HashMap::new()),
            studio_roots: Mutex::new(HashMap::new()),
            events: OnceLock::new(),
            edit: Mutex::new(()),
            unread: std::sync::atomic::AtomicBool::new(false),
            names: RwLock::new(Names::new()),
            told: Mutex::new(HashSet::new()),
            lookup,
        })
    }

    /// Where share and list events go (set once, by the server).
    pub fn on_event(&self, f: impl Fn(VehicleEvent) + Send + Sync + 'static) {
        let _ = self.events.set(Box::new(f));
    }

    fn emit(&self, e: VehicleEvent) {
        if let Some(f) = self.events.get() {
            f(e);
        }
    }

    pub fn footage_root(&self) -> &Path {
        &self.footage_root
    }

    /// The list as kept; an error when manager.db could not read it.
    fn raw_list(&self) -> DbResult<Vec<Value>> {
        Ok(match self.ctx.db().get("vehicles")? {
            Some(Value::Array(a)) => a,
            _ => Vec::new(),
        })
    }

    fn of_list(&self, raw: &[Value]) -> Vec<Vehicle> {
        raw.iter().filter_map(|r| of_raw(r, &self.footage_root)).collect()
    }

    /// The vehicles; an error when manager.db could not read them (a page's list, every change).
    pub fn try_list(&self) -> DbResult<Vec<Vehicle>> {
        Ok(self.of_list(&self.raw_list()?))
    }

    /// One vehicle (None: no such vehicle); an error when manager.db could not read the list.
    pub fn try_get(&self, id: &str) -> DbResult<Option<Vehicle>> {
        Ok(self.try_list()?.into_iter().find(|v| v.id == id))
    }

    /// The vehicles for work in the background: none while manager.db cannot read them
    /// (logged once until it can).
    pub fn list(&self) -> Vec<Vehicle> {
        use std::sync::atomic::Ordering;
        match self.try_list() {
            Ok(list) => {
                self.unread.store(false, Ordering::Relaxed);
                list
            }
            Err(e) => {
                if !self.unread.swap(true, Ordering::Relaxed) {
                    self.ctx.log("vehicles", Level::Error, &format!("The vehicles could not be read (none is seen until they can): {e}"));
                }
                Vec::new()
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<Vehicle> {
        self.list().into_iter().find(|v| v.id == id)
    }

    fn save(&self, list: &[Value]) -> DbResult<()> {
        self.ctx.db().set("vehicles", &Value::Array(list.to_vec()))
    }

    /// checkFolder: refused unless a folder vehicle at `p` is allowed (see the top).
    pub fn check_folder(&self, p: &str, ignore: Option<&str>) -> Res<()> {
        let abs = super::safe_fs::resolve(Path::new(p));
        let real = real_or(&abs);
        let in_root = self.folder_roots.iter().any(|r| is_inside(&abs, r) && is_inside(&real, &real_or(r)));
        if !in_root {
            let roots: Vec<String> = self.folder_roots.iter().map(|r| r.to_string_lossy().into_owned()).collect();
            return Err(bad(format!("Folder vehicles must be inside {} (mount the folder there with a Docker volume).", roots.join(" or "))));
        }
        for d in &self.protected_dirs {
            for x in [&abs, &real] {
                if is_inside(x, d) || is_inside(d, x) {
                    return Err(bad(format!("A vehicle cannot use {p}: it overlaps {}.", d.display())));
                }
            }
        }
        self.check_overlap(&abs, ignore)
    }

    fn check_overlap(&self, root: &Path, ignore: Option<&str>) -> Res<()> {
        overlap(&self.try_list()?, root, ignore)
    }

    /// normalizeVehicle: { name, timezone, source, car } from what the page sent.
    pub fn normalize(&self, input: &Value, existing: Option<&Value>) -> Res<Map<String, Value>> {
        let ex = |k: &str| existing.and_then(|e| e.get(k));
        let name_raw = js::nn(input.get("name")).or_else(|| js::nn(ex("name"))).map(js::string).unwrap_or_default();
        let name = crate::app::vehicle_name(&name_raw).ok_or_else(|| bad("Give the vehicle a name."))?;
        let tz_raw = js::nn(input.get("timezone")).or_else(|| js::nn(ex("timezone"))).map(js::string).or_else(|| self.default_tz.clone()).unwrap_or_else(|| "UTC".into());
        let timezone = Some(js::trim(&tz_raw).to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "UTC".into());
        if !super::tz::valid(&timezone) {
            return Err(bad(format!("Unknown time zone \"{timezone}\".")));
        }
        let empty = json!({});
        let src = js::nn(input.get("source")).or_else(|| js::nn(ex("source"))).unwrap_or(&empty);
        let source = if src.get("type").and_then(Value::as_str) == Some("path") {
            let p = js::trim(&if js::truthy(src.get("path")) { js::string(&src["path"]) } else { String::new() }).to_string();
            if !p.starts_with('/') || p.contains('\0') {
                return Err(bad("The folder must be an absolute path inside the container, e.g. /footage/car."));
            }
            json!({ "type": "path", "path": super::safe_fs::resolve(Path::new(&p)).to_string_lossy() })
        } else {
            let prev = ex("source").filter(|s| s.get("type").and_then(Value::as_str) == Some("smb"));
            super::smb::normalize_smb(src, prev)?
        };
        let car = super::cars::normalize_car(js::nn(input.get("car")).or_else(|| js::nn(ex("car"))));
        let mut out = Map::new();
        out.insert("name".into(), json!(name));
        out.insert("timezone".into(), json!(timezone));
        out.insert("source".into(), source);
        out.insert("car".into(), car);
        Ok(out)
    }

    /// The addresses of `hosts`, all asked at once and given `wait` together: one that has not
    /// answered by then is left out. (Call it with no lock held.)
    fn look_up(&self, hosts: HashSet<String>, wait: Duration) -> Names {
        let (tx, rx) = std::sync::mpsc::channel();
        for host in hosts {
            let (tx, lookup) = (tx.clone(), self.lookup);
            // (a thread that will not start: no answer)
            let _ = std::thread::Builder::new().name("name-lookup".into()).spawn(move || {
                if let Ok(found) = lookup(&host) {
                    let _ = tx.send((host, found));
                }
            });
        }
        drop(tx);
        let until = Instant::now() + wait;
        let mut names = Names::new();
        while let Ok((host, found)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            // (0.0.0.0 is how some DNS filters say no)
            let found: Vec<IpAddr> = found.into_iter().map(|a| a.to_canonical()).filter(|a| !a.is_unspecified()).collect();
            if !found.is_empty() {
                names.insert(host, found);
            }
        }
        names
    }

    /// Begin a change: the edit lock, the list, and the names share_overlap needs for the share
    /// that `source_of` the list sets (None: no share is set), looked up before the lock is taken.
    fn begin(&self, ignore: Option<&str>, source_of: impl Fn(&[Vehicle]) -> Res<Option<Value>>) -> Res<(MutexGuard<'_, ()>, Vec<Value>, Names)> {
        loop {
            // (a list that could not be read is never written over)
            let list = self.raw_list()?;
            let known = self.of_list(&list);
            let names = source_of(&known)?.map_or_else(Names::new, |s| self.look_up(names_to_ask(&known, &s, ignore), LOOKUP_WAIT));
            let edit = self.edit.lock().unwrap();
            // (changed while the names were looked up: again)
            if self.raw_list()? == list {
                return Ok((edit, list, names));
            }
        }
    }

    pub fn add(self: &Arc<Self>, input: &Value) -> Res<Vehicle> {
        let vehicle = self.normalize(input, None)?;
        // (a removed vehicle's share may have been under another name of the same server: looked up
        // before the list is held)
        let mut old_names = self.known_names();
        let ask: HashSet<String> = self.removed_places()?.iter().flat_map(|(_, place)| hosts_to_tell(&vehicle["source"], place)).filter(|h| !old_names.contains_key(h)).collect();
        if !ask.is_empty() {
            old_names.extend(self.look_up(ask, LOOKUP_WAIT));
        }
        let (_e, mut list, names) = self.begin(None, |_| Ok(Some(vehicle["source"].clone())))?;
        let is_path = vehicle["source"]["type"] == "path";
        if is_path {
            self.check_folder(vehicle["source"]["path"].as_str().unwrap_or(""), None)?;
        }
        let known = self.of_list(&list);
        share_overlap(&known, &vehicle["source"], None, &names)?;
        let mut taken: Vec<String> = known.iter().map(|v| v.id.clone()).collect();
        taken.push(TEST_ID.into());
        let free = |id: &str| !taken.iter().any(|t| t == id) && (is_path || overlap(&known, &self.footage_root.join(id), None).is_ok());
        let name = vehicle["name"].as_str().unwrap_or("").to_string();
        let from = if js::truthy(input.get("id")) { js::string(&input["id"]) } else { name.clone() };
        let mut id = crate::app::slug(&from);
        let id_ok = |s: &str| {
            let b = s.as_bytes();
            !b.is_empty() && b.len() <= 40 && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        };
        if !id_ok(&id) {
            id = "vehicle".into();
        }
        let mut n = 2;
        while !free(&id) {
            if n > 1000 {
                return Err(bad(format!("A share needs a folder of its own below {}, but another vehicle uses all of it.", self.footage_root.display())));
            }
            id = format!("{}-{n}", crate::app::slug(&name).chars().take(36).collect::<String>());
            n += 1;
        }
        // (a removed vehicle had this id: its cleanup rule never runs on the new one's footage,
        // nor do its scans wait for a drive the old one had)
        forget_kept(self.ctx.db(), &id)?;
        self.take_protection(&id, &vehicle["source"], &old_names, false)?;
        let mut full = Map::new();
        full.insert("id".into(), json!(id));
        full.extend(vehicle);
        full.insert("createdAt".into(), json!(js::now() as i64));
        let full = Value::Object(full);
        list.push(full.clone());
        self.save(&list)?;
        let v = of_raw(&full, &self.footage_root).unwrap();
        self.start_share(&v);
        self.emit(VehicleEvent::Changed);
        Ok(v)
    }

    /// The clips protected under removed vehicles with this same folder or share stay protected
    /// under the new vehicle `id` (the same footage added again under another name), and so do those
    /// of a removed share that is this one under another name of its server, or holds it or is in it.
    /// `missed`: only those last ones, each once, for a vehicle added before they were known (what
    /// was released since is not protected again). Whether any were taken.
    fn take_protection(&self, id: &str, source: &Value, names: &Names, missed: bool) -> DbResult<bool> {
        let db = self.ctx.db();
        let footage = where_of(source);
        let mut taken = self.taken()?;
        let mut any = false;
        for (old, at) in self.removed_places()? {
            let pair = json!([old, at, id]);
            if old == id || (missed && (at == footage || taken.contains(&pair))) {
                continue;
            }
            let was = db.protected_set(&old)?;
            let kept: Vec<String> = if at == footage {
                was.into_iter().collect()
            } else if let Some((off, on)) = share_of_where(&at).and_then(|gone| shares_meet(source, &gone, names)) {
                was.iter().filter_map(|rel| below(rel, &off).map(|rest| format!("{on}{rest}"))).collect()
            } else {
                continue;
            };
            db.set_protected(id, &kept, true)?;
            any = true;
            if at != footage && !taken.contains(&pair) {
                taken.push(pair);
                db.set(TAKEN, &Value::Array(taken.clone()))?;
            }
        }
        Ok(any)
    }

    fn taken(&self) -> DbResult<Vec<Value>> {
        Ok(match self.ctx.db().get(TAKEN)? {
            Some(Value::Array(a)) => a,
            _ => Vec::new(),
        })
    }

    /// take_protection of what was missed, for the vehicles there are: those that got any.
    fn take_missed(&self, list: &[Vehicle], names: &Names) -> DbResult<Vec<String>> {
        let places = self.removed_places()?;
        let mut names = names.clone();
        let ask: HashSet<String> = list.iter().flat_map(|v| places.iter().flat_map(move |(_, at)| hosts_to_tell(&v.source, at))).filter(|h| !names.contains_key(h)).collect();
        if !ask.is_empty() {
            names.extend(self.look_up(ask, LOOKUP_WAIT_BEHIND));
        }
        let mut found = Vec::new();
        let _e = self.edit.lock().unwrap();
        for v in list {
            // (removed, or set to another share, while the names were looked up)
            if self.try_get(&v.id)?.is_some_and(|now| now.source == v.source) && self.take_protection(&v.id, &v.source, &names, true)? {
                found.push(v.id.clone());
            }
        }
        Ok(found)
    }

    /// Where each removed vehicle's footage was: (its id, where_of).
    fn removed_places(&self) -> DbResult<Vec<(String, String)>> {
        Ok(match self.ctx.db().get(REMOVED)? {
            Some(Value::Object(m)) => m.iter().filter_map(|(id, at)| Some((id.clone(), at.as_str()?.to_string()))).collect(),
            _ => Vec::new(),
        })
    }

    /// The mount table this server reads (/proc/self/mountinfo).
    pub fn mountinfo(&self) -> &std::path::Path {
        &self.mountinfo
    }

    /// Vehicle `id` of `known`, and its record with what the page sent.
    fn changed(&self, known: &[Vehicle], id: &str, input: &Value) -> Res<(Vehicle, Map<String, Value>)> {
        let existing = known.iter().find(|v| v.id == id).cloned().ok_or_else(|| Fail::new(404, "No such vehicle."))?;
        let mut next = existing.raw.as_object().cloned().unwrap_or_default();
        next.extend(self.normalize(input, Some(&existing.raw))?);
        Ok((existing, next))
    }

    pub fn update(self: &Arc<Self>, id: &str, input: &Value) -> Res<Vehicle> {
        let (_e, list, names) = self.begin(Some(id), |known| {
            let (existing, next) = self.changed(known, id, input)?;
            Ok((share_place(&next["source"]) != share_place(&existing.source)).then(|| next["source"].clone()))
        })?;
        let known = self.of_list(&list);
        let (existing, next) = self.changed(&known, id, input)?;
        if next["source"]["type"] == "path" {
            self.check_folder(next["source"]["path"].as_str().unwrap_or(""), Some(id))?;
        } else {
            self.check_overlap(&self.footage_root.join(id), Some(id))?;
            // (only a share that is set or changed: two that overlap already can still get a new
            // name or password)
            if share_place(&next["source"]) != share_place(&existing.source) {
                share_overlap(&known, &next["source"], Some(id), &names)?;
            }
        }
        let next = Value::Object(next);
        if share_place(&next["source"]) != share_place(&existing.source) {
            self.leave_protection(&known, &existing)?;
        }
        let list: Vec<Value> = list.into_iter().map(|v| if v.get("id").and_then(Value::as_str) == Some(id) { next.clone() } else { v }).collect();
        self.save(&list)?;
        let v = of_raw(&next, &self.footage_root).unwrap();
        if next["source"].to_string() != existing.source.to_string() {
            self.stop_share(id);
            self.start_share(&v);
        }
        self.emit(VehicleEvent::Changed);
        Ok(v)
    }

    /// What `gone` protects is kept by each vehicle on the same share (see `sharing`) as its own,
    /// before `gone` leaves that share: removed, or set to another. Until then they only borrow it.
    /// (The share's folders are written as the vehicle's settings have them: a scan finds the
    /// files when the letters' case differs, inventory::moved_protection.) The vehicles it was left to.
    fn leave_protection(&self, known: &[Vehicle], gone: &Vehicle) -> DbResult<Vec<String>> {
        let db = self.ctx.db();
        let mut left = Vec::new();
        let names = self.known_names();
        for other in known.iter().filter(|o| o.id != gone.id) {
            let Some((off, on)) = shares_meet(&other.source, &gone.source, &names) else { continue };
            let rels: Vec<String> = db.protected_set(&gone.id)?.iter().filter_map(|rel| below(rel, &off).map(|rest| format!("{on}{rest}"))).collect();
            db.set_protected(&other.id, &rels, true)?;
            left.push(other.id.clone());
        }
        Ok(left)
    }

    /// Forget a vehicle. Its footage is never touched.
    pub fn remove(&self, id: &str) -> Res<()> {
        let _e = self.edit.lock().unwrap();
        // (a list that could not be read is never written over)
        let list = self.raw_list()?;
        let known = self.of_list(&list);
        let Some(gone) = known.iter().find(|v| v.id == id) else {
            return Err(Fail::new(404, "No such vehicle."));
        };
        // (not kept: the vehicle stays, or cleanup of the other would take them)
        let left = self.leave_protection(&known, gone)?;
        // (they have it now: what is released there later is not protected again, take_missed)
        if !left.is_empty() {
            let mut taken = self.taken()?;
            for other in left {
                let pair = json!([id, where_of(&gone.source), other]);
                if !taken.contains(&pair) {
                    taken.push(pair);
                }
            }
            self.ctx.db().set(TAKEN, &Value::Array(taken))?;
        }
        // (whose footage its protected clips are: for take_protection)
        let mut removed = match self.ctx.db().get(REMOVED)? {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        removed.insert(id.into(), json!(where_of(&gone.source)));
        self.ctx.db().set(REMOVED, &Value::Object(removed))?;
        let list: Vec<Value> = list.into_iter().filter(|v| v.get("id").and_then(Value::as_str) != Some(id)).collect();
        // (the share stops only once the list without it is kept)
        self.save(&list)?;
        self.stop_share(id);
        self.emit(VehicleEvent::Changed);
        Ok(())
    }

    fn start_share(self: &Arc<Self>, v: &Vehicle) {
        let smb = v.is_smb().then(|| v.source.clone());
        let me = Arc::downgrade(self);
        let share = Share::new(&v.id, v.root.clone(), smb, self.ctx.clone(), self.mountinfo.clone(), Box::new(move |id, e| {
            if let Some(me) = me.upgrade() {
                match e {
                    ShareEvent::Status => me.emit(VehicleEvent::Status(id.to_string())),
                    ShareEvent::Health(h) => me.emit(VehicleEvent::Health(id.to_string(), h)),
                }
            }
        }));
        self.shares.write().unwrap().insert(v.id.clone(), share.clone());
        share.start();
    }

    fn stop_share(&self, id: &str) {
        let share = self.shares.write().unwrap().remove(id);
        if let Some(s) = share {
            s.stop();
        }
    }

    fn known_names(&self) -> Names {
        self.names.read().unwrap().clone()
    }

    /// The vehicles whose share is, holds or is inside vehicle `id`'s: added before that was
    /// refused, or while its server's name gave no address. The same files are
    /// then in both, so each keeps what the other protects.
    pub fn sharing(&self, id: &str) -> DbResult<Vec<(Vehicle, String, String)>> {
        let list = self.try_list()?;
        let Some(source) = list.iter().find(|v| v.id == id).map(|v| v.source.clone()) else { return Ok(Vec::new()) };
        let names = self.known_names();
        Ok(list.into_iter().filter(|o| o.id != id).filter_map(|o| shares_meet(&source, &o.source, &names).map(|(off, on)| (o, off, on))).collect())
    }

    /// The clips protected in the vehicles `sharing` finds, as paths in vehicle `id`, in lower case.
    pub fn protected_beside(&self, id: &str) -> DbResult<std::collections::HashSet<String>> {
        self.shared_protection(&self.sharing_paths(id)?)
    }

    pub(crate) fn sharing_paths(&self, id: &str) -> DbResult<Vec<(String, String, String)>> {
        Ok(self.sharing(id)?.into_iter().map(|(v, off, on)| (v.id, off, on)).collect())
    }

    pub(super) fn shared_protection(&self, shares: &[(String, String, String)]) -> DbResult<HashSet<String>> {
        let mut out = std::collections::HashSet::new();
        for (other, off, on) in shares {
            for rel in self.ctx.db().protected_set(other)? {
                if let Some(rest) = rel.to_lowercase().strip_prefix(off) {
                    out.insert(format!("{on}{rest}"));
                }
            }
        }
        Ok(out)
    }

    /// Look up the server names not known yet that tell whether two vehicles read the same share
    /// under two names. The pairs not logged yet are, and share their protection (`sharing`):
    /// one vehicle of each, for its recordings to be made again. For the background.
    pub fn find_same_servers(&self) -> Vec<String> {
        let (list, mut names) = (self.list(), self.known_names());
        let mut hosts = HashSet::new();
        for (i, v) in list.iter().enumerate() {
            hosts.extend(names_to_ask(&list[i + 1..], &v.source, None));
        }
        hosts.retain(|h| !names.contains_key(h));
        if !hosts.is_empty() {
            names.extend(self.look_up(hosts, LOOKUP_WAIT_BEHIND));
            *self.names.write().unwrap() = names.clone();
        }
        // (also a pair whose names were all known: added while its own lookup gave no answer)
        let mut found = self.warn_same_share(&list, &names);
        match self.take_missed(&list, &names) {
            Ok(more) => found.extend(more),
            Err(e) => self.ctx.log("vehicles", Level::Warn, &format!("What was protected under a removed vehicle on the same share was not looked for: {e}")),
        }
        found
    }

    /// Log each pair of `list` on one share that was not logged yet; the first vehicle of each.
    fn warn_same_share(&self, list: &[Vehicle], names: &Names) -> Vec<String> {
        let mut told = self.told.lock().unwrap();
        // (a pair that no longer is one is forgotten)
        let before = std::mem::take(&mut *told);
        let mut found = Vec::new();
        for (i, v) in list.iter().enumerate() {
            for o in list[i + 1..].iter().filter(|o| shares_meet(&v.source, &o.source, names).is_some()) {
                let pair = (v.id.clone(), o.id.clone());
                let known = before.contains(&pair);
                told.insert(pair);
                if known {
                    continue;
                }
                found.push(v.id.clone());
                self.ctx.log("vehicles", Level::Warn, &format!("{} and {} read the same SMB share, so its footage is counted twice and each one's cleanup works on it. What is protected in one is kept in both. Remove one of them in Settings (its footage is not touched).", v.name, o.name));
            }
        }
        found
    }

    pub fn start_all(self: &Arc<Self>) {
        let list = self.list();
        let names = self.known_names();
        // (by name; those under two names of a server are found by find_same_servers)
        self.warn_same_share(&list, &names);
        for v in list {
            if !self.shares.read().unwrap().contains_key(&v.id) {
                self.start_share(&v);
            }
        }
    }

    pub fn stop_all(&self) {
        let ids: Vec<String> = self.shares.read().unwrap().keys().cloned().collect();
        for id in ids {
            self.stop_share(&id);
        }
    }

    pub fn share(&self, id: &str) -> Option<Arc<Share>> {
        self.shares.read().unwrap().get(id).cloned()
    }

    /// Create the vehicle of SMB_SHARE / FOOTAGE_PATH on the first start.
    pub fn bootstrap_from_env(self: &Arc<Self>) {
        self.bootstrap(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
    }

    fn bootstrap(self: &Arc<Self>, env: impl Fn(&str) -> Option<String>) {
        match self.raw_list() {
            Ok(list) if list.is_empty() => {}
            Ok(_) => return,
            Err(e) => {
                self.ctx.log("vehicles", Level::Error, &format!("The vehicle from the environment was not checked for: the vehicles could not be read: {e}"));
                return;
            }
        }
        let name = env("VEHICLE_NAME").unwrap_or_else(|| "My car".into());
        let tz = env("TZ").unwrap_or_else(|| "UTC".into());
        let input = if let Some(share) = env("SMB_SHARE") {
            if env("SMB_OPTIONS").is_some() {
                self.ctx.log("vehicles", Level::Warn, "SMB_OPTIONS is no longer used: mount options are fixed for security (see README).");
            }
            let mut src = json!({ "type": "smb", "share": share, "username": env("SMB_USERNAME").unwrap_or_default(), "password": env("SMB_PASSWORD").unwrap_or_default(),
                "domain": env("SMB_DOMAIN").unwrap_or_default(), "encrypt": env("SMB_ENCRYPT").as_deref() != Some("false") });
            if let Some(v) = env("SMB_VERSION") {
                src["version"] = json!(v);
            }
            if let Some(p) = env("SMB_PORT") {
                src["port"] = json!(p);
            }
            json!({ "name": name, "timezone": tz, "source": src })
        } else if let Some(p) = env("FOOTAGE_PATH").filter(|p| Path::new(p).exists()) {
            json!({ "name": name, "timezone": tz, "source": { "type": "path", "path": p } })
        } else {
            return;
        };
        // (a list was saved before, or a vehicle removed: not the first start. An earlier version
        // kept no note of a removed one, only the emptied list)
        let db = self.ctx.db();
        let first = db.get("vehicles").and_then(|list| Ok(list.is_none() && db.get(REMOVED)?.map_or(true, |r| r.as_object().is_some_and(|m| m.is_empty()))));
        match first {
            Ok(true) => {}
            Ok(false) => {
                self.ctx.log("vehicles", Level::Info, "The vehicle in .env (SMB_SHARE or FOOTAGE_PATH) is only made on the very first start, and a vehicle was removed here since: add one in Settings.");
                return;
            }
            Err(e) => {
                self.ctx.log("vehicles", Level::Error, &format!("The vehicle from the environment was not made: whether one was removed here could not be read: {e}"));
                return;
            }
        }
        if let Err(e) = self.add(&input) {
            self.ctx.log("vehicles", Level::Error, &format!("Could not create the vehicle from the environment: {}", e.message));
        }
    }

    /// The folder Sentry Studio opens for a vehicle (kept a minute).
    pub fn studio_root(&self, v: &Vehicle) -> PathBuf {
        let now = js::now();
        if let Some((root, value, at)) = self.studio_roots.lock().unwrap().get(&v.id) {
            if *root == v.root && now - at < 60_000.0 {
                return value.clone();
            }
        }
        let value = find_clip_root(&v.root).unwrap_or_else(|| v.root.clone());
        self.studio_roots.lock().unwrap().insert(v.id.clone(), (v.root.clone(), value.clone(), now));
        value
    }

    /// publicView: no password, plus the live share status.
    pub fn public_view(&self, v: &Vehicle) -> Map<String, Value> {
        let mut source = v.source.as_object().cloned().unwrap_or_default();
        if source.get("type").and_then(Value::as_str) == Some("smb") {
            source.insert("passwordSet".into(), json!(js::truthy(source.get("password"))));
            let enc = source.get("encrypt") != Some(&Value::Bool(false));
            source.insert("encrypt".into(), json!(enc));
            source.shift_remove("password");
            source.shift_remove("options");
        }
        let mut out = Map::new();
        out.insert("id".into(), json!(v.id));
        out.insert("name".into(), json!(v.name));
        out.insert("timezone".into(), json!(v.timezone));
        out.insert("source".into(), Value::Object(source));
        out.insert("root".into(), json!(v.root.to_string_lossy()));
        out.insert("studioRoot".into(), json!(self.studio_root(v).to_string_lossy()));
        out.insert("share".into(), self.share(&v.id).map_or(Value::Null, |s| s.status()));
        out
    }

    /// Every vehicle folder, with where it must really be to count (safePath createRealGuard).
    pub fn roots(&self) -> Vec<(PathBuf, Vec<PathBuf>)> {
        self.list().into_iter().map(|v| {
            let within = if v.is_smb() { vec![self.footage_root.clone()] } else { self.folder_roots.clone() };
            (v.root, within)
        }).collect()
    }

    pub fn vehicle_for_path(&self, p: &Path) -> Option<Vehicle> {
        let abs = super::safe_fs::resolve(p);
        self.list().into_iter().find(|v| is_inside(&abs, &v.root))
    }
}

/// vehicleForReal, then vehicleForPath: the vehicle of `list` that `p` is in, found by each
/// share's real folder first (a converter job's sourceRoot and a confined path are real paths,
/// while a vehicle's root may go through a symlink), then by the folder it is named by; with
/// the root it matched.
pub fn vehicle_in(list: Vec<Vehicle>, p: &Path) -> Option<(Vehicle, PathBuf)> {
    let abs = super::safe_fs::resolve(p);
    let real = std::fs::canonicalize(&abs).unwrap_or_else(|_| abs.clone());
    let reals: Vec<PathBuf> = list.iter().map(|v| std::fs::canonicalize(&v.root).unwrap_or_else(|_| v.root.clone())).collect();
    if let Some(i) = reals.iter().position(|r| is_inside(&real, r)) {
        let root = reals[i].clone();
        return list.into_iter().nth(i).map(|v| (v, root));
    }
    list.into_iter().find(|v| is_inside(&abs, &v.root)).map(|v| {
        let root = v.root.clone();
        (v, root)
    })
}

/// How long a vehicle folder's real path is kept before it is looked up again.
const REAL_ROOT_KEEP: std::time::Duration = std::time::Duration::from_secs(300);
/// The longest one look-up of a vehicle folder's real path may wait on its share.
const REAL_ROOT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Each vehicle folder's real path as last found (None: no answer yet; Some(None): it could not
/// be found), when it was looked up, and the flag that keeps a look-up stuck on a hung share
/// from being started twice.
type RealRoots = HashMap<PathBuf, (Option<Option<PathBuf>>, Option<std::time::Instant>, Arc<std::sync::atomic::AtomicBool>)>;

fn real_roots() -> &'static Mutex<RealRoots> {
    static R: OnceLock<Mutex<RealRoots>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The real path of a vehicle folder without waiting long on its share: a recent answer is kept;
/// a share that is not healthy is not asked (its last answer stands); otherwise one look-up at a
/// time, given REAL_ROOT_WAIT, and a share that does not answer keeps its last answer.
/// None: its share has not answered yet, so it is not known.
fn real_root(root: &Path, healthy: bool) -> Option<Option<PathBuf>> {
    let now = std::time::Instant::now();
    let busy = {
        let mut m = real_roots().lock().unwrap();
        let e = m.entry(root.to_path_buf()).or_insert_with(|| (None, None, Arc::new(std::sync::atomic::AtomicBool::new(false))));
        if !healthy {
            // (a folder not found earlier may only be out of reach now: not known, not "nowhere")
            return e.0.clone().filter(Option::is_some);
        }
        if e.1.is_some_and(|t| now.duration_since(t) < REAL_ROOT_KEEP) {
            return e.0.clone();
        }
        e.2.clone()
    };
    let r = root.to_path_buf();
    let found = super::share::with_timeout_one(&busy, REAL_ROOT_WAIT, "Finding a vehicle folder's real path", move || std::fs::canonicalize(r));
    let mut m = real_roots().lock().unwrap();
    let e = m.get_mut(root)?;
    keep_real_root(&mut e.0, &mut e.1, found, std::time::Instant::now());
    e.0.clone()
}

/// The real path of a vehicle folder as `real_root` finds it (kept, and never asked of a share
/// `healthy` says is not answering); None when it is not known or not there.
pub fn real_root_quick(root: &Path, healthy: bool) -> Option<PathBuf> {
    real_root(root, healthy).flatten()
}

/// How soon a vehicle folder whose share gave an error (not a definite answer) is asked again.
const REAL_ROOT_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

/// Keeps one look-up's answer: a real path, or that the folder is not there (NotFound or
/// NotADirectory), for REAL_ROOT_KEEP. Any other error (timed out, EIO, EHOSTDOWN, ESTALE, a
/// thread that could not start) is no answer: the last answer stands, and the folder is asked
/// again after REAL_ROOT_RETRY.
fn keep_real_root(answer: &mut Option<Option<PathBuf>>, asked: &mut Option<std::time::Instant>, found: std::io::Result<PathBuf>, now: std::time::Instant) {
    use std::io::ErrorKind;
    match found {
        Ok(real) => {
            *answer = Some(Some(real));
            *asked = Some(now);
        }
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            *answer = Some(None);
            *asked = Some(now);
        }
        Err(_) => *asked = now.checked_sub(REAL_ROOT_KEEP - REAL_ROOT_RETRY),
    }
}

/// vehicle_in for a converter job's sourceRoot (a real path) where nothing may wait on a share
/// (a job's snapshot, under the job's own lock): the folder it is named by first, with no disk
/// read, then each vehicle folder's real path as `real_root` finds it, asked only of a share
/// `healthy` says is answering. (Two vehicles never share or nest in each other's folders, so
/// the order does not change which vehicle is found.) Err: it is in none of the vehicles whose
/// real folder is known, and the share of another has not answered yet, so it is not known
/// (the caller looks again later rather than count the job as in no vehicle).
pub fn vehicle_in_quick(list: Vec<Vehicle>, p: &Path, healthy: impl Fn(&Vehicle) -> bool) -> Result<Option<Vehicle>, String> {
    Ok(vehicle_root_in_quick(list, p, healthy)?.map(|(v, _)| v))
}

/// vehicle_in_quick, with the root it matched: the folder the vehicle is named by when `p` is
/// spelled under it, else that folder's real path (so a path below it is relative to the root
/// returned, whichever spelling `p` has).
pub fn vehicle_root_in_quick(list: Vec<Vehicle>, p: &Path, healthy: impl Fn(&Vehicle) -> bool) -> Result<Option<(Vehicle, PathBuf)>, String> {
    vehicle_root_or_unknown(list, p, healthy).map_err(|unknown| format!("the real folder of vehicle {} is not known yet: its share has not answered", unknown[0].name))
}

/// vehicle_root_in_quick, Err naming every vehicle whose real folder is not known yet (at least one)
pub fn vehicle_root_or_unknown(list: Vec<Vehicle>, p: &Path, healthy: impl Fn(&Vehicle) -> bool) -> Result<Option<(Vehicle, PathBuf)>, Vec<Vehicle>> {
    let abs = super::safe_fs::resolve(p);
    if let Some(i) = list.iter().position(|v| is_inside(&abs, &v.root)) {
        return Ok(list.into_iter().nth(i).map(|v| {
            let root = v.root.clone();
            (v, root)
        }));
    }
    let mut unknown = Vec::new();
    for (i, v) in list.iter().enumerate() {
        match real_root(&v.root, healthy(v)) {
            Some(Some(r)) if is_inside(&abs, &r) => return Ok(list.into_iter().nth(i).map(|v| (v, r))),
            None => unknown.push(i),
            _ => {}
        }
    }
    if unknown.is_empty() {
        return Ok(None);
    }
    Err(list.into_iter().enumerate().filter(|(i, _)| unknown.contains(i)).map(|(_, v)| v).collect())
}

/// index.js describeSource (audit lines)
pub fn describe_source(src: &Value) -> String {
    let s = |k: &str| src.get(k).map(js::string).unwrap_or_else(|| "undefined".into());
    if src.get("type").and_then(Value::as_str) == Some("path") {
        format!("folder {}", s("path"))
    } else {
        format!("SMB {} as {} (SMB {}, {})", s("share"), s("username"), s("version"), if src.get("encrypt") == Some(&Value::Bool(false)) { "signed only" } else { "encrypted" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::footage::ctx::LocalCore;

    #[test]
    fn only_a_definite_answer_about_a_vehicle_folder_s_real_path_is_kept() {
        use std::io::{Error, ErrorKind};
        let now = std::time::Instant::now() + REAL_ROOT_KEEP;
        let (mut answer, mut asked) = (None, None);
        for kind in [ErrorKind::TimedOut, ErrorKind::HostUnreachable, ErrorKind::Other, ErrorKind::StaleNetworkFileHandle] {
            keep_real_root(&mut answer, &mut asked, Err(Error::from(kind)), now);
            assert_eq!(answer, None, "{kind:?} is no answer: the folder stays not known");
            let t = asked.expect("asked again soon");
            assert!(now.duration_since(t) < REAL_ROOT_KEEP && now.duration_since(t) + REAL_ROOT_RETRY >= REAL_ROOT_KEEP);
        }
        keep_real_root(&mut answer, &mut asked, Ok(PathBuf::from("/real/car")), now);
        assert_eq!(answer, Some(Some(PathBuf::from("/real/car"))));
        assert_eq!(asked, Some(now));
        keep_real_root(&mut answer, &mut asked, Err(Error::from_raw_os_error(libc::EIO)), now);
        assert_eq!(answer, Some(Some(PathBuf::from("/real/car"))), "an error keeps the last answer");
        keep_real_root(&mut answer, &mut asked, Err(Error::from(ErrorKind::NotFound)), now);
        assert_eq!(answer, Some(None), "a folder that is not there is a definite answer");
        assert_eq!(asked, Some(now));
    }

    #[test]
    fn a_vehicle_folder_not_found_on_a_share_that_stopped_answering_is_not_known() {
        let d = std::env::temp_dir().join(format!("lean-real-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let root = d.join("gone");
        assert_eq!(real_root(&root, true), Some(None));
        assert_eq!(real_root(&root, true), Some(None), "kept");
        assert_eq!(real_root(&root, false), None, "its share is not answering: not known");
        let job = d.join("elsewhere/job");
        let car = folder_vehicle("car", "Car", "UTC", root.clone());
        assert!(vehicle_in_quick(vec![car.clone()], &job, |_| false).is_err());
        assert!(matches!(vehicle_in_quick(vec![car], &job, |_| true), Ok(None)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_vehicle_s_source_is_its_folder_and_for_a_share_which_share() {
        let folder = folder_vehicle("car", "Car", "UTC", PathBuf::from("/footage/car"));
        assert_eq!(folder.source_key(), "/footage/car");
        let share = |s: &str| Vehicle { source: json!({ "type": "smb", "share": s, "username": "u", "password": "secret", "port": null }), ..folder_vehicle("nas", "NAS", "UTC", PathBuf::from("/footage/nas")) };
        assert_ne!(share("//nas/cam").source_key(), share("//nas2/cam").source_key(), "another share mounted on the same folder");
        assert_eq!(share("//nas/cam").source_key(), share("//nas/cam").source_key());
        assert!(!share("//nas/cam").source_key().contains("secret"));
    }

    fn manager(dir: &Path) -> Arc<Vehicles> {
        let ctx: Arc<dyn Ctx> = Arc::new(LocalCore::memory());
        Vehicles::new(ctx, Options {
            footage_root: dir.join("footage"),
            folder_roots: vec![dir.join("footage")],
            protected_dirs: vec![dir.join("footage/data")],
            mountinfo: dir.join("no-mountinfo"),
            default_tz: None,
        })
    }

    // a converter job keeps its sourceRoot as the real path: a vehicle whose folder goes
    // through a symlink still owns it (vehicleForReal before vehicleForPath)
    #[cfg(unix)]
    #[test]
    fn a_real_path_finds_the_vehicle_whose_folder_is_a_symlink() {
        let dir = std::env::temp_dir().join(format!("lean-vehicle-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tank/car/TeslaCam")).unwrap();
        std::fs::create_dir_all(dir.join("plain")).unwrap();
        std::os::unix::fs::symlink(dir.join("tank"), dir.join("footage")).unwrap();
        let v = |id: &str, root: PathBuf| Vehicle { id: id.into(), name: id.into(), timezone: "UTC".into(), root, source: json!({ "type": "path" }), raw: json!({}) };
        let list = || vec![v("plain", dir.join("plain")), v("car", dir.join("footage/car"))];
        let real = std::fs::canonicalize(dir.join("tank/car/TeslaCam")).unwrap();
        let (found, root) = vehicle_in(list(), &real).unwrap();
        assert_eq!((found.id.as_str(), root), ("car", std::fs::canonicalize(dir.join("tank/car")).unwrap()));
        assert_eq!(vehicle_in(list(), &dir.join("footage/car/TeslaCam")).unwrap().0.id, "car", "the path it is named by too");
        assert_eq!(vehicle_in(list(), &dir.join("footage/gone")).map(|(v, _)| v.id), None);
        assert!(vehicle_in(list(), &dir.join("elsewhere")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // a job's snapshot finds its vehicle without waiting on a share: the folder it is named by
    // with no disk read, a symlinked folder by its real path, and a share that is not healthy
    // is not asked at all
    #[cfg(unix)]
    #[test]
    fn a_job_s_vehicle_is_found_without_asking_a_share_that_is_not_healthy() {
        let dir = std::env::temp_dir().join(format!("lean-vehicle-quick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tank/car/TeslaCam")).unwrap();
        std::fs::create_dir_all(dir.join("tank/van/TeslaCam")).unwrap();
        std::fs::create_dir_all(dir.join("plain")).unwrap();
        std::fs::create_dir_all(dir.join("footage")).unwrap();
        std::os::unix::fs::symlink(dir.join("tank/car"), dir.join("footage/car")).unwrap();
        std::os::unix::fs::symlink(dir.join("tank/van"), dir.join("footage/van")).unwrap();
        let v = |id: &str, root: PathBuf| Vehicle { id: id.into(), name: id.into(), timezone: "UTC".into(), root, source: json!({ "type": "path" }), raw: json!({}) };
        let list = || vec![v("plain", dir.join("plain")), v("car", dir.join("footage/car")), v("van", dir.join("footage/van"))];
        let asked = Mutex::new(vec![]);
        let healthy = |x: &Vehicle| {
            asked.lock().unwrap().push(x.id.clone());
            x.id != "van"
        };
        assert_eq!(vehicle_in_quick(list(), &dir.join("plain/TeslaCam"), &healthy).unwrap().unwrap().id, "plain");
        assert!(asked.lock().unwrap().is_empty(), "the folder it is named by needs no share");
        let real = std::fs::canonicalize(dir.join("tank/car/TeslaCam")).unwrap();
        assert_eq!(vehicle_in_quick(list(), &real, &healthy).unwrap().unwrap().id, "car", "a symlinked folder by its real path");
        // with the root each spelling is below (a path relative to it is the clip's rel)
        let (car, root) = vehicle_root_in_quick(list(), &real, &healthy).unwrap().unwrap();
        assert_eq!((car.id.as_str(), root), ("car", std::fs::canonicalize(dir.join("tank/car")).unwrap()));
        let (car, root) = vehicle_root_in_quick(list(), &dir.join("footage/car/TeslaCam"), &healthy).unwrap().unwrap();
        assert_eq!((car.id.as_str(), root), ("car", dir.join("footage/car")));
        // a share that is not healthy is not asked for its real path: until it has answered, a
        // job that may be in it is not known to be in no vehicle (its savings are kept to retry)
        let van = std::fs::canonicalize(dir.join("tank/van/TeslaCam")).unwrap();
        assert!(vehicle_in_quick(list(), &van, &healthy).is_err());
        assert!(vehicle_in_quick(list(), &dir.join("elsewhere"), &healthy).is_err());
        // once it is healthy and has answered, it is found, and a folder in no vehicle is in none
        let all = |_: &Vehicle| true;
        assert_eq!(vehicle_in_quick(list(), &van, all).unwrap().unwrap().id, "van");
        assert!(vehicle_in_quick(list(), &dir.join("elsewhere"), all).unwrap().is_none());
        // and it is not asked again while it is not healthy: its last answer stands
        assert_eq!(vehicle_in_quick(list(), &van, &healthy).unwrap().unwrap().id, "van");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_vehicles_and_their_checks() {
        let dir = std::env::temp_dir().join(format!("lean-vehicles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["footage/a", "footage/b/c", "footage/data", "outside"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let m = manager(&dir);
        let path = |p: &str| dir.join(p).to_string_lossy().into_owned();
        let a = m.add(&json!({ "name": "  Daily Driver ", "source": { "type": "path", "path": path("footage/a") } })).unwrap();
        assert_eq!((a.id.as_str(), a.name.as_str(), a.timezone.as_str()), ("daily-driver", "Daily Driver", "UTC"));
        // the same name: the next free id
        let b = m.add(&json!({ "name": "Daily Driver", "source": { "type": "path", "path": path("footage/b") } })).unwrap();
        assert_eq!(b.id, "daily-driver-2");
        let err = |input: Value| m.add(&input).unwrap_err().message;
        assert_eq!(err(json!({ "name": "x", "source": { "type": "path", "path": path("footage/b/c") } })), format!("That folder overlaps the footage of Daily Driver ({}).", path("footage/b")));
        assert_eq!(err(json!({ "name": "x", "source": { "type": "path", "path": path("outside") } })), format!("Folder vehicles must be inside {} (mount the folder there with a Docker volume).", path("footage")));
        assert!(err(json!({ "name": "x", "source": { "type": "path", "path": path("footage/data") } })).contains("it overlaps"));
        // a link to another vehicle's folder (or into it) is that folder
        std::os::unix::fs::symlink(dir.join("footage/a"), dir.join("footage/alias")).unwrap();
        std::os::unix::fs::symlink(dir.join("footage/b/c"), dir.join("footage/into-b")).unwrap();
        assert!(err(json!({ "name": "x", "source": { "type": "path", "path": path("footage/alias") } })).starts_with("That folder overlaps the footage of Daily Driver"));
        assert!(err(json!({ "name": "x", "source": { "type": "path", "path": path("footage/into-b") } })).starts_with("That folder overlaps the footage of Daily Driver"));
        assert_eq!(err(json!({ "name": " ", "source": { "type": "path", "path": path("footage/a") } })), "Give the vehicle a name.");
        assert_eq!(err(json!({ "name": "x", "timezone": "Mars/Base" })), "Unknown time zone \"Mars/Base\".");
        assert_eq!(err(json!({ "name": "x", "source": { "type": "path", "path": "rel" } })), "The folder must be an absolute path inside the container, e.g. /footage/car.");
        // an SMB vehicle: its folder is <footage root>/<id>, its password never shown
        let s = m.add(&json!({ "name": "NAS", "source": { "share": "//nas/cam", "username": "u", "password": "secret" } })).unwrap();
        assert_eq!(s.root, dir.join("footage/nas"));
        let view = m.public_view(&s);
        assert_eq!(view["source"].to_string(), r#"{"type":"smb","share":"//nas/cam","username":"u","domain":"","version":"3.1.1","encrypt":true,"port":null,"passwordSet":true}"#);
        // update keeps the stored password and the record's key order
        let u = m.update("nas", &json!({ "name": "NAS 2", "source": { "share": "//nas/cam", "username": "u", "encrypt": false } })).unwrap();
        assert_eq!(u.source["password"], "secret");
        assert_eq!(u.raw.as_object().unwrap().keys().cloned().collect::<Vec<_>>(), ["id", "name", "timezone", "source", "car", "createdAt"]);
        assert_eq!(m.update("nope", &json!({})).unwrap_err().status, 404);
        m.remove("nas").unwrap();
        assert_eq!(m.list().len(), 2);
        assert_eq!(m.remove("nas").unwrap_err().message, "No such vehicle.");
        m.stop_all();
        assert_eq!(describe_source(&s.source), "SMB //nas/cam as u (SMB 3.1.1, encrypted)");
    }

    #[test]
    fn a_share_another_vehicle_has_or_one_inside_it_is_refused() {
        let dir = std::env::temp_dir().join(format!("lean-vehicles-share-{}", std::process::id()));
        let m = manager(&dir);
        let smb = |share: &str| json!({ "share": share, "username": "u", "password": "p" });
        let add = |name: &str, share: &str| m.add(&json!({ "name": name, "source": smb(share) }));
        add("Daily Driver", "//nas/cam").unwrap();
        for share in ["//nas/cam", "//NAS/Cam/", "//nas/cam/car2"] {
            let e = add("Second", share).unwrap_err();
            assert_eq!((e.status, e.message.as_str()), (400, "That share overlaps the footage of Daily Driver (//nas/cam)."), "{share}");
        }
        add("Second", "//nas/cam2").unwrap();
        add("Third", "//nas2/cam").unwrap();
        assert_eq!(m.update("second", &json!({ "source": smb("//nas/cam/car2") })).unwrap_err().status, 400);
        m.update("daily-driver", &json!({ "source": { "share": "//nas/cam", "username": "u", "password": "new" } })).unwrap();
        m.update("daily-driver", &json!({ "source": smb("//nas/cam/car1") })).unwrap();
        add("Fourth", "//nas/cam/car2").unwrap();
        assert!(add("Holds two", "//nas/cam").is_err());
        // two from before this was refused: still edited, and each knows what the other protects
        let mut kept = m.raw_list().unwrap();
        kept[1]["source"]["share"] = json!("//nas/Cam");
        m.save(&kept).unwrap();
        m.update("second", &json!({ "name": "Second car", "source": { "share": "//nas/cam", "username": "u", "password": "new" } })).unwrap();
        let db = m.ctx.db();
        db.set_protected("daily-driver", &["TeslaCam/a.mp4".to_string()], true).unwrap();
        db.set_protected("second", &["Car1/TeslaCam/b.mp4".to_string(), "car9/c.mp4".to_string()], true).unwrap();
        assert_eq!(m.protected_beside("second").unwrap(), std::collections::HashSet::from(["car1/teslacam/a.mp4".to_string()]));
        assert_eq!(m.protected_beside("daily-driver").unwrap(), std::collections::HashSet::from(["teslacam/b.mp4".to_string()]));
        assert!(m.protected_beside("third").unwrap().is_empty());
        // one of the two leaves the share (removed, or set to another): the other keeps what it protected
        let owned = |id: &str| m.ctx.db().protected_set(id).unwrap();
        m.update("second", &json!({ "source": smb("//nas3/cam") })).unwrap();
        assert_eq!(owned("daily-driver"), std::collections::HashSet::from(["TeslaCam/a.mp4".to_string(), "TeslaCam/b.mp4".to_string()]));
        kept[1]["source"]["share"] = json!("//nas/Cam");
        m.save(&kept).unwrap();
        m.remove("daily-driver").unwrap();
        assert!(owned("second").contains("car1/TeslaCam/a.mp4") && owned("second").contains("Car1/TeslaCam/b.mp4"));
        assert!(owned("third").is_empty() && owned("fourth").is_empty());
        m.stop_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// (a NAS under two names and an address, another NAS, a filtered name, one too slow to answer)
    fn home_names(host: &str) -> std::io::Result<Vec<IpAddr>> {
        let ip = |s: &str| -> std::io::Result<Vec<IpAddr>> { Ok(vec![s.parse().unwrap()]) };
        match host {
            "nas" => Ok(vec!["fd00::5".parse().unwrap(), "192.168.1.5".parse().unwrap()]),
            "nas.local" => ip("192.168.1.5"),
            "nas2" => ip("192.168.1.6"),
            "blocked" | "blocked2" => ip("0.0.0.0"),
            "slow" => {
                std::thread::sleep(Duration::from_secs(5));
                ip("192.168.1.5")
            }
            _ => Err(std::io::Error::other("no such name")),
        }
    }

    fn named_manager(name: &str) -> (Arc<LocalCore>, Arc<Vehicles>) {
        let dir = std::env::temp_dir().join(format!("lean-vehicles-{name}-{}", std::process::id()));
        let core = Arc::new(LocalCore::memory());
        let o = Options { footage_root: dir.join("footage"), folder_roots: vec![dir.join("footage")], protected_dirs: vec![], mountinfo: dir.join("no-mountinfo"), default_tz: None };
        (core.clone(), Vehicles::with_lookup(core, o, home_names))
    }

    #[test]
    fn a_share_another_vehicle_has_under_another_name_of_its_server_is_refused() {
        let (_core, m) = named_manager("names");
        let smb = |share: &str, port: Value| json!({ "share": share, "port": port, "username": "u", "password": "p" });
        let add = |name: &str, share: &str, port: Value| m.add(&json!({ "name": name, "source": smb(share, port) }));
        add("Car", "//nas/cam", Value::Null).unwrap();
        for share in ["//192.168.1.5/cam", "//NAS.local/Cam", "//nas.local/cam/car2", "//[fd00::5]/cam", "//[::ffff:192.168.1.5]/cam"] {
            let e = add("Second", share, Value::Null).unwrap_err();
            assert_eq!((e.status, e.message.as_str()), (400, "That share overlaps the footage of Car (//nas/cam)."), "{share}");
        }
        // another share, port or NAS, and a name that gives no address
        add("Second", "//nas.local/cam2", Value::Null).unwrap();
        add("Port", "//192.168.1.5/cam", json!(4450)).unwrap();
        add("Other NAS", "//nas2/cam", Value::Null).unwrap();
        add("Gone", "//gone/cam", Value::Null).unwrap();
        add("Blocked", "//blocked/cam", Value::Null).unwrap();
        add("Blocked 2", "//blocked2/cam", Value::Null).unwrap();
        assert_eq!(m.update("second", &json!({ "source": smb("//nas.local/cam", Value::Null) })).unwrap_err().status, 400);
        m.update("second", &json!({ "source": smb("//nas.local/cam3", Value::Null) })).unwrap();
        // the same vehicle's share by another name of its server
        m.update("car", &json!({ "source": smb("//nas.local/cam", Value::Null) })).unwrap();
        // only names that can make a difference are asked
        let list = m.list();
        let asked = |share: &str| names_to_ask(&list[..1], &smb(share, Value::Null), None);
        assert!(asked("//nas9/other").is_empty() && asked("//nas.local/cam").is_empty());
        assert_eq!(asked("//192.168.1.5/cam"), HashSet::from(["nas.local".to_string()]));
        // a name that does not answer is not waited for
        let t = Instant::now();
        let names = m.look_up(HashSet::from(["slow".to_string(), "nas2".to_string()]), Duration::from_millis(500));
        assert!(t.elapsed() < Duration::from_secs(4) && names.contains_key("nas2") && !names.contains_key("slow"));
        m.stop_all();
    }

    #[test]
    fn two_vehicles_on_one_share_under_two_names_are_told_and_keep_what_the_other_protects() {
        let (core, m) = named_manager("names-kept");
        let smb = |id: &str, share: &str| json!({ "id": id, "name": id, "timezone": "UTC", "source": { "type": "smb", "share": share, "username": "u", "password": "p", "port": null }, "createdAt": 0 });
        m.save(&[smb("car", "//nas/cam"), smb("van", "//192.168.1.5/cam/van"), smb("other", "//nas2/cam")]).unwrap();
        let told = || core.logs.lock().unwrap().iter().filter(|l| l.contains("read the same SMB share")).count();
        m.start_all();
        assert_eq!(told(), 0, "nothing is looked up by the start itself");
        m.update("van", &json!({ "name": "Van" })).unwrap();
        assert_eq!(m.find_same_servers(), ["car"]);
        assert_eq!((told(), m.list().len()), (1, 3));
        assert!(m.find_same_servers().is_empty());
        assert_eq!(told(), 1, "said once");
        // one added while the lookup gave no answer, every name being known already
        m.save(&[smb("car", "//nas/cam"), smb("van", "//192.168.1.5/cam/van"), smb("other", "//nas2/cam"), smb("late", "//192.168.1.5/cam/late")]).unwrap();
        assert_eq!(m.find_same_servers(), ["car"]);
        assert!(m.find_same_servers().is_empty());
        assert_eq!(told(), 2, "the new pair is said once too");
        let db = m.ctx.db();
        db.set_protected("car", &["van/TeslaCam/a.mp4".to_string()], true).unwrap();
        assert_eq!(m.protected_beside("van").unwrap(), HashSet::from(["teslacam/a.mp4".to_string()]));
        assert!(m.protected_beside("other").unwrap().is_empty());
        m.update("van", &json!({ "source": { "share": "//192.168.1.5/cam/van", "username": "u", "password": "new" } })).unwrap();
        m.remove("car").unwrap();
        assert_eq!(db.protected_set("van").unwrap(), HashSet::from(["TeslaCam/a.mp4".to_string()]));
        // released there since: not protected again by a later look
        db.set_protected("van", &["TeslaCam/a.mp4".to_string()], false).unwrap();
        assert!(m.find_same_servers().is_empty());
        assert!(db.protected_set("van").unwrap().is_empty());
        m.stop_all();
    }

    #[test]
    fn a_removed_share_added_again_under_another_name_of_its_server_keeps_what_was_protected() {
        let (_core, m) = named_manager("names-again");
        let add = |name: &str, share: &str, port: Value| m.add(&json!({ "name": name, "source": { "share": share, "port": port, "username": "u", "password": "p" } })).unwrap().id;
        let db = m.ctx.db();
        let kept = |id: &str| db.protected_set(id).unwrap();
        add("Car", "//nas/cam", Value::Null);
        add("Van", "//nas2/cam", Value::Null);
        db.set_protected("car", &["van/TeslaCam/a.mp4".to_string(), "b.mp4".to_string()], true).unwrap();
        db.set_protected("van", &["other.mp4".to_string()], true).unwrap();
        m.remove("car").unwrap();
        m.remove("van").unwrap();
        // the same share by another name; another port or share is not it
        let again = add("Again", "//NAS.local/Cam", Value::Null);
        assert_eq!(kept(&again), HashSet::from(["van/TeslaCam/a.mp4".to_string(), "b.mp4".to_string()]));
        assert!(kept(&add("Port", "//nas.local/cam", json!(4450))).is_empty());
        assert!(kept(&add("Share", "//nas.local/cam2", Value::Null)).is_empty());
        m.remove(&again).unwrap();
        // a folder of it, by its address: what is in that folder
        let inside = add("Inside", "//192.168.1.5/cam/van", Value::Null);
        assert_eq!(kept(&inside), HashSet::from(["TeslaCam/a.mp4".to_string()]));
        m.stop_all();
        // one added before this was known gets them at the next start, once
        let smb = |id: &str, share: &str| json!({ "id": id, "name": id, "timezone": "UTC", "source": { "type": "smb", "share": share, "username": "u", "password": "p", "port": null }, "createdAt": 0 });
        m.save(&[smb("early", "//nas.local/cam")]).unwrap();
        assert!(kept("early").is_empty());
        assert_eq!(m.find_same_servers(), ["early"]);
        assert!(kept("early").contains("b.mp4"));
        db.set_protected("early", &["b.mp4".to_string()], false).unwrap();
        assert!(m.find_same_servers().is_empty());
        assert!(!kept("early").contains("b.mp4"), "released since: not protected again");
        assert!(share_of_where("/footage/my port 5").is_none() && share_of_where("//nas/cam port ").is_some());
    }

    #[test]
    fn the_same_footage_added_under_another_name_keeps_its_protected_clips_and_its_recycle_bin() {
        use crate::footage::bin;
        let f = crate::footage::testing::on_core("vehicles-readd");
        let clips = f.dir.join("footage/car/TeslaCam/RecentClips");
        std::fs::create_dir_all(&clips).unwrap();
        for c in ["2020-01-01_08-00-00-front.mp4", "2020-01-01_09-00-00-front.mp4"] {
            std::fs::write(clips.join(c), b"clip").unwrap();
        }
        f.app.scan_now("car", false).unwrap();
        let ids: Vec<String> = f.app.state_of("car").unwrap().recordings.iter().filter(|r| r.start_key.as_deref().is_some_and(|k| k.contains("09-00-00"))).map(|r| r.id.clone()).collect();
        assert_eq!(bin::trash(&f.app, "car", &ids, "manual").unwrap().moved.len(), 1);
        let kept = "TeslaCam/RecentClips/2020-01-01_08-00-00-front.mp4".to_string();
        bin::set_protected(&f.app, "car", &[kept.clone()], true).unwrap();
        let item = f.app.core.db().bin_items(Some("car")).unwrap()[0].id.clone();
        // a second folder the database does not know, after the first
        let orphan = f.dir.join(format!("footage/car/{}/zzzz-0a1b2c3d/TeslaCam/RecentClips/2020-01-01_10-00-00-front.mp4.binned", bin::BIN_DIR));
        std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        std::fs::write(&orphan, b"clip").unwrap();
        f.app.vehicles.remove("car").unwrap();
        let t = f.app.vehicles.add(&json!({ "name": "Tesla", "source": { "type": "path", "path": f.dir.join("footage/car").to_string_lossy() } })).unwrap();
        assert_eq!(t.id, "tesla");
        assert!(f.app.core.db().protected_set("tesla").unwrap().contains(&kept));
        for _ in 0..400 {
            if f.app.vehicles.share("tesla").is_some_and(|s| s.is_writable()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(bin::reconcile(&f.app, "tesla").unwrap(), (0, 2));
        assert_eq!(f.app.core.db().bin_items(Some("car")).unwrap().len(), 0);
        assert_eq!(bin::restore(&f.app, &item).unwrap()["restored"], 1);
        assert!(clips.join("2020-01-01_09-00-00-front.mp4").exists());
        // another folder takes none of it
        std::fs::create_dir_all(f.dir.join("footage/other")).unwrap();
        f.app.vehicles.add(&json!({ "name": "Other", "source": { "type": "path", "path": f.dir.join("footage/other").to_string_lossy() } })).unwrap();
        assert!(f.app.core.db().protected_set("other").unwrap().is_empty());
        assert_eq!(where_of(&json!({ "type": "smb", "share": "//NAS/Cam", "port": null, "password": "secret" })), "//nas/cam port ");
    }

    #[test]
    fn a_removed_vehicle_is_not_made_again_from_the_environment() {
        let dir = std::env::temp_dir().join(format!("lean-vehicles-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("footage/car")).unwrap();
        let m = manager(&dir);
        let start = || m.bootstrap(|k| match k {
            "FOOTAGE_PATH" => Some(dir.join("footage/car").to_string_lossy().into_owned()),
            "VEHICLE_NAME" => Some("Car".into()),
            _ => None,
        });
        start();
        assert_eq!(m.list().len(), 1, "a first start");
        m.remove("car").unwrap();
        start();
        assert!(m.list().is_empty());
        // (a note that cannot be understood counts too, and so does the emptied list alone)
        for note in [json!("?"), json!({})] {
            m.ctx.db().set(REMOVED, &note).unwrap();
            start();
            assert!(m.list().is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_vehicle_list_that_cannot_be_read_is_never_written_over_and_background_work_sees_none_logged_once() {
        let f = crate::footage::testing::on_core("vehicles");
        let v = &f.app.vehicles;
        let before = f.kept("vehicles");
        f.db.fail_setting_reads("vehicles");
        // every change reads the list first: refused (a 500, not "no such vehicle"), the list as it was
        assert_eq!(v.add(&json!({ "name": "NAS", "source": { "share": "//nas/cam", "username": "u", "password": "secret" } })).unwrap_err().status, 0);
        assert_eq!(v.update("car", &json!({ "name": "Renamed" })).unwrap_err().status, 0);
        assert_eq!(v.remove("car").unwrap_err().status, 0);
        assert_eq!(f.kept("vehicles"), before);
        assert!(v.try_list().is_err() && v.try_get("car").is_err());
        // background work sees none, and says so once until the list can be read again
        assert!(v.list().is_empty() && v.get("car").is_none());
        assert_eq!(f.logged("The vehicles could not be read"), 1);
        f.db.mend_reads();
        assert_eq!(v.list().len(), 1);
        f.db.fail_setting_reads("vehicles");
        assert!(v.list().is_empty());
        assert_eq!(f.logged("The vehicles could not be read"), 2, "said again after it could be read");
    }
}
