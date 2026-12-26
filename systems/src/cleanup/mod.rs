//! Cleaning up a drive: what uses the space, and deleting what the user
//! chose.
//!
//! An analysis (`scan`) only reads. Clients delete entries by the number the
//! analysis gave them, never by a path, and only while the analysis is fresh.
//! Jobs run one at a time in their own thread; `cleanup-changed` tells every
//! interface about progress and results.

mod duplicates;
mod fs;
mod outside;
pub(crate) mod rules;
mod scan;
mod tree;

use crate::collect::Partition;
use crate::live::{self, Failure};
use crate::service::Clients;
use fs::{Outcome, Space};
pub(crate) use outside::run;
#[cfg(unix)]
pub(crate) use outside::{
    program as system_program, script as system_script, system_sizes, update_waits,
};
use rules::Places;
use scan::{Cat, Found, Item, Kind, PersonalFile, Scan};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tree::{Filter, Tree};

/// How long entries can be deleted after the analysis or the last use.
const FRESH: Duration = Duration::from_secs(30 * 60);
const PAGE: usize = 200;
/// Tiles of the map; more are too small to see.
const TILES: usize = 260;
/// Entry numbers start at a new multiple for every analysis, so an old
/// number can never mean another file.
const NUMBERS: usize = 10_000_000;

/// Groups in the order of their level; `safe` is the one-click cleanup.
fn tier(group: &str) -> &'static str {
    match group {
        "safe" => "safe",
        "files" | "duplicates" | "apps" | "picked" => "personal",
        _ => "review",
    }
}

impl Analysis {
    fn number(&self, position: usize) -> usize {
        self.id as usize * NUMBERS + position
    }

    /// An entry by its number, with its position.
    fn entry(&self, number: usize) -> Option<(usize, Item)> {
        let position = number.checked_sub(self.number(0))?;
        Some((position, self.items.get(position)?.clone()?))
    }
}

struct Analysis {
    id: u64,
    drive: String,
    mount: PathBuf,
    used_at: Instant,
    space: Space,
    categories: BTreeMap<Cat, u64>,
    /// The position is the number clients use; deleted entries are `None`.
    items: Vec<Option<Item>>,
    candidates: Vec<PersonalFile>,
    compared: bool,
    tree: Tree,
    places: Places,
    user_dirs: Vec<PathBuf>,
    libraries: Vec<PathBuf>,
}

#[derive(Default)]
struct State {
    /// `scan`, `duplicates`, `delete` or `uninstall`.
    job: Option<&'static str>,
    drive: String,
    progress: f64,
    analysis: Option<Analysis>,
    /// Result of the last deletion.
    last: Option<Value>,
    error: Option<String>,
    next: u64,
    /// When the interfaces heard about the progress last.
    told: Option<Instant>,
}

#[derive(Clone)]
struct Shared {
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    clients: Clients,
    /// Also told about the progress (Optimize).
    hook: Option<Arc<dyn Fn(f64) + Send + Sync>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tell(&self) {
        let s = self.lock();
        let note = json!({ "job": s.job, "drive": s.drive, "progress": s.progress });
        drop(s);
        self.clients.notify("cleanup-changed", note);
    }

    fn progress(&self, share: f64) {
        if let Some(hook) = &self.hook {
            hook(share);
        }
        let mut s = self.lock();
        s.progress = share.clamp(0.0, 0.99);
        // Some jobs report thousands of steps per second.
        if s.told
            .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
        {
            return;
        }
        s.told = Some(Instant::now());
        drop(s);
        self.tell();
    }
}

pub(crate) struct Cleanup {
    shared: Shared,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

/// Tests never ask the real Podman, Flatpak or system.
fn testing() -> bool {
    std::env::var_os("TUXHUB_SYSTEMS_TEST_HELPER").is_some()
}

impl Cleanup {
    pub fn new(clients: Clients) -> Self {
        Self {
            shared: Shared {
                state: Arc::default(),
                stop: Arc::default(),
                clients,
                hook: None,
            },
        }
    }

    pub fn request(
        &self,
        method: &str,
        params: &Value,
        partitions: &[Partition],
    ) -> Result<Value, Failure> {
        let drive = params["drive"].as_str().unwrap_or_default();
        match method {
            "systems.cleanup.scan" => {
                let mount = mount_of(drive, partitions)
                    .ok_or_else(|| live::on_field("drive", "this drive is not connected"))?;
                let name = drive.to_string();
                self.start("scan", drive, move |shared| {
                    let found = analyze(&mount, &shared.stop, |p| shared.progress(p))
                        .and_then(|f| Ok((f, Places::current().map_err(|e| e.to_string())?)));
                    let mut s = shared.lock();
                    s.last = None;
                    match found {
                        Ok((Some((space, found)), places)) => {
                            s.next += 1;
                            s.analysis = Some(Analysis {
                                id: s.next,
                                drive: name,
                                mount,
                                used_at: Instant::now(),
                                space,
                                categories: found.categories,
                                items: found.items.into_iter().map(Some).collect(),
                                candidates: found.candidates,
                                compared: false,
                                tree: found.tree,
                                user_dirs: tree::user_dirs(&places.home),
                                places,
                                libraries: found.libraries,
                            });
                        }
                        Ok((None, _)) => {}
                        Err(e) => s.error = Some(e),
                    }
                })
            }
            "systems.cleanup.cancel" => {
                self.shared.stop.store(true, Ordering::Relaxed);
                Ok(json!(true))
            }
            "systems.cleanup.result" => Ok(self.result(drive)),
            "systems.cleanup.items" => self.items(params),
            "systems.cleanup.tree" => self.tree(params),
            "systems.cleanup.map" => self.map(params),
            "systems.cleanup.find" => self.find(params),
            "systems.cleanup.pick" => self.pick(params),
            "systems.cleanup.duplicates" => {
                let (drive, files) = {
                    let mut s = self.shared.lock();
                    let a = fresh(&mut s, params)?;
                    (a.drive.clone(), a.candidates.clone())
                };
                let id = params["scan_id"].clone();
                self.start("duplicates", &drive, move |shared| {
                    fs::low_priority();
                    let sets = duplicates::find(&files, &shared.stop, |p| shared.progress(p));
                    let mut s = shared.lock();
                    if shared.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    // The search itself may take longer than `FRESH`.
                    if let Some(a) = s.analysis.as_mut().filter(|a| id == json!(a.id)) {
                        a.used_at = Instant::now();
                        add_duplicates(a, sets);
                    }
                })
            }
            "systems.cleanup.delete" => self.delete(params),
            "systems.cleanup.open" => {
                let mut s = self.shared.lock();
                let a = fresh(&mut s, params)?;
                let number = params["id"].as_u64().and_then(|n| usize::try_from(n).ok());
                let path = match params["node"].as_u64() {
                    Some(n) => node(a, n).ok().map(|n| a.tree.path(n)),
                    None => number.and_then(|n| a.entry(n)?.1.path),
                };
                let path = path.ok_or_else(|| live::on_field("id", "unknown entry"))?;
                // The file manager may take a moment; the analysis is free.
                drop(s);
                // A file is shown selected in its folder, never started.
                crate::folders::show(&path)?;
                Ok(json!(true))
            }
            "systems.cleanup.uninstall" => self.uninstall(params),
            other => Err(format!("unknown method {other:?}").into()),
        }
    }

    /// Runs a job in its own thread, one at a time.
    fn start(
        &self,
        job: &'static str,
        drive: &str,
        work: impl FnOnce(&Shared) + Send + 'static,
    ) -> Result<Value, Failure> {
        {
            let mut s = self.shared.lock();
            if s.job.is_some() {
                return Err("another cleanup is still running".into());
            }
            s.job = Some(job);
            s.drive = drive.into();
            s.progress = 0.0;
            s.error = None;
            self.shared.stop.store(false, Ordering::Relaxed);
        }
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            // Also ends the job if the work panics.
            struct End(Shared);
            impl Drop for End {
                fn drop(&mut self) {
                    self.0.lock().job = None;
                    self.0.tell();
                }
            }
            let end = End(shared);
            work(&end.0);
        });
        Ok(json!({ "started": true }))
    }

    fn result(&self, drive: &str) -> Value {
        let running = Running::now();
        let s = self.shared.lock();
        let mut out = json!({
            "job": s.job,
            "job_drive": s.drive,
            "progress": s.progress,
            "error": s.error,
            "analysis": null,
        });
        let Some(a) = s.analysis.as_ref().filter(|a| a.drive == drive) else {
            return out;
        };
        let mut groups: BTreeMap<&str, (u64, u64, u64, BTreeSet<String>)> = BTreeMap::new();
        for i in a.items.iter().flatten().filter(|i| i.group != "picked") {
            let g = groups.entry(i.group).or_default();
            let size = i.size.unwrap_or(0);
            match running.blocks(i) {
                Some(name) => {
                    g.2 += size;
                    g.3.insert(name);
                }
                None => g.0 += size,
            }
            g.1 += 1;
        }
        let groups: Vec<Value> = groups
            .into_iter()
            .map(|(id, (size, count, blocked, by))| {
                json!({ "id": id, "tier": tier(id), "size": size, "count": count, "blocked": blocked, "blocked_by": by })
            })
            .collect();
        let categories = shares(&a.categories, a.space.used);
        out["last"] = json!(s.last);
        out["analysis"] = json!({
            "id": a.id,
            "expired": a.used_at.elapsed() > FRESH,
            "mount": display(&a.mount),
            "total": a.space.total,
            "used": a.space.used,
            "free": a.space.free,
            "read_only": a.space.read_only,
            "categories": categories,
            "groups": groups,
            "compared": a.compared,
            // Files take less than their size on compressed drives.
            "listed": a.tree.totals().values().sum::<u64>(),
        });
        out
    }

    /// A page of the entries of one group.
    fn items(&self, params: &Value) -> Result<Value, Failure> {
        let running = Running::now();
        let mut s = self.shared.lock();
        let a = fresh(&mut s, params)?;
        let first = a.number(0);
        let group = params["group"].as_str().unwrap_or_default();
        let cat = category(params)?;
        let mut list: Vec<(usize, &Item)> = a
            .items
            .iter()
            .enumerate()
            .filter_map(|(n, i)| Some((n, i.as_ref()?)))
            .filter(|(_, i)| match cat {
                Some(c) => page(i) == Some(c),
                None => i.group == group,
            })
            .collect();
        match params["sort"].as_str().unwrap_or("size") {
            // Sets stay together, in the order of their gain.
            _ if group == "duplicates" => {}
            "used" => list.sort_by_key(|(_, i)| i.used.unwrap_or(0)),
            "name" => list.sort_by_key(|(_, i)| i.name.to_lowercase()),
            _ => list.sort_by_key(|(_, i)| std::cmp::Reverse(i.size)),
        }
        let total = list.len();
        let offset = usize::try_from(params["offset"].as_u64().unwrap_or(0)).unwrap_or(total);
        let items: Vec<Value> = list
            .into_iter()
            .skip(offset)
            .take(PAGE)
            .map(|(n, i)| {
                json!({
                    "id": first + n,
                    "group": i.group,
                    "name": i.name,
                    "hint": i.hint,
                    "path": i.path.as_deref().map(display),
                    "size": i.size,
                    "used": i.used,
                    "set": i.set,
                    "blocked": running.blocks(i),
                })
            })
            .collect();
        Ok(json!({ "total": total, "items": items }))
    }

    /// A folder of the tree: the way to it and what is inside. Without `id`
    /// the first folder with a choice.
    fn tree(&self, params: &Value) -> Result<Value, Failure> {
        let mut s = self.shared.lock();
        let a = fresh(&mut s, params)?;
        let filter = filter(params)?;
        let start = a.tree.start(filter);
        let id = match params["id"].as_u64() {
            Some(id) => node(a, id)?,
            None => start,
        };
        // `flat`: what the category consists of, wherever it is.
        let flat = params["flat"].as_bool() == Some(true);
        let (id, children) = if flat {
            let shelf = |p: &Path| tree::is_shelf(p, &a.places, &a.user_dirs, &a.libraries);
            (0, a.tree.units(filter, shelf))
        } else {
            (id, a.tree.children(id, filter))
        };
        let size = a.tree.get(id).map_or(0, |n| filter.size(&n.sizes));
        let shown: u64 = children.iter().take(PAGE).map(|c| c.1).sum();
        let way: Vec<Value> = (a.tree.above(id).into_iter())
            .map(|i| json!({ "id": i, "name": a.tree.get(i).map(|n| n.name.to_string_lossy()) }))
            .collect();
        let list: Vec<Value> = (children.iter().take(PAGE))
            .map(|(i, size)| a.node_json(*i, *size, filter))
            .collect();
        Ok(json!({
            "id": id, "start": start, "path": display(&a.tree.path(id)), "way": way, "size": size,
            "children": list, "rest": size.saturating_sub(shown),
        }))
    }

    /// The tiles of the map of a folder.
    fn map(&self, params: &Value) -> Result<Value, Failure> {
        let mut s = self.shared.lock();
        let a = fresh(&mut s, params)?;
        let filter = filter(params)?;
        let id = match params["id"].as_u64() {
            Some(id) => node(a, id)?,
            None => a.tree.start(filter),
        };
        let tiles: Vec<Value> = (a.tree.tiles(id, filter, TILES).into_iter())
            .map(|(i, size)| {
                let path = a.tree.path(i);
                json!({
                    "id": i, "size": size, "path": display(&path),
                    "name": path.file_name().map(|n| n.to_string_lossy()),
                    "cat": filter.cat.unwrap_or_else(|| a.tree.main_cat(i)),
                })
            })
            .collect();
        Ok(json!({ "id": id, "tiles": tiles }))
    }

    /// Searches the tree by name.
    fn find(&self, params: &Value) -> Result<Value, Failure> {
        let mut s = self.shared.lock();
        let a = fresh(&mut s, params)?;
        let filter = filter(params)?;
        let text = params["text"].as_str().unwrap_or_default().trim();
        if text.is_empty() || text.len() > 256 {
            return Err(live::on_field("text", "expected a short text"));
        }
        let list: Vec<Value> = (a.tree.find(text, filter, 100).into_iter())
            .map(|(i, size)| a.node_json(i, size, filter))
            .collect();
        Ok(json!({ "children": list }))
    }

    /// Makes a file or folder of the tree an entry that can be deleted.
    fn pick(&self, params: &Value) -> Result<Value, Failure> {
        let mut s = self.shared.lock();
        let a = fresh(&mut s, params)?;
        let id = node(a, params["id"].as_u64().unwrap_or(u64::MAX))?;
        let path = a.tree.path(id);
        if let Some(why) = a.protected(id, &path) {
            return Err(live::on_field("id", why));
        }
        let changed = || live::on_field("id", "this changed, analyze again");
        let m = std::fs::symlink_metadata(&path).map_err(|_| changed())?;
        let ident = fs::ident(&path, &m).ok_or_else(changed)?;
        let found = a.tree.get(id).ok_or_else(changed)?;
        if found.dir != m.is_dir() {
            return Err(changed());
        }
        let root = scan::Root {
            path: path.clone(),
            seen: (ident.dev, ident.ino),
        };
        let kind = if m.is_dir() {
            Kind::Folder(root)
        } else {
            Kind::File(ident)
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut item = scan::unit("picked", name.into_owned(), "", kind);
        item.size = Some(found.sizes.iter().sum());
        item.cat = (!found.dir).then(|| a.tree.main_cat(id));
        let keys = found.keys;
        item.path = Some(path.clone());
        let out = json!({
            "id": a.number(a.items.len()), "name": item.name, "path": display(&path),
            "size": item.size, "dir": m.is_dir(), "keys": keys, "used_by": tree::in_use(&path),
        });
        a.items.push(Some(item));
        Ok(out)
    }

    fn delete(&self, params: &Value) -> Result<Value, Failure> {
        let ids: BTreeSet<usize> = serde_json::from_value(params["ids"].clone())
            .ok()
            .filter(|i: &BTreeSet<usize>| !i.is_empty())
            .ok_or_else(|| live::on_field("ids", "expected a list of entries"))?;
        let (drive, mount, chosen, spare) = {
            let mut s = self.shared.lock();
            let a = fresh(&mut s, params)?;
            if a.space.read_only {
                return Err("this drive is read-only".into());
            }
            let mut chosen = Vec::new();
            for &n in &ids {
                let (n, item) = a
                    .entry(n)
                    .ok_or_else(|| live::on_field("ids", "unknown entry"))?;
                if item.group == "apps" {
                    return Err(live::on_field("ids", "apps are uninstalled one by one"));
                }
                chosen.push((n, item));
            }
            // For duplicates: the copies that stay.
            let spare: Vec<Item> = a
                .items
                .iter()
                .enumerate()
                .filter(|(n, _)| !ids.contains(&a.number(*n)))
                .filter_map(|(_, i)| i.clone().filter(|i| i.set.is_some()))
                .collect();
            (a.drive.clone(), a.mount.clone(), chosen, spare)
        };
        self.start("delete", &drive, move |shared| {
            let before = fs::space(&mount).unwrap_or_default();
            let report = remove(&mount, &chosen, spare, shared);
            let after = settle(&mount, before, report.freed);
            finish(shared, report, before, after);
        })
    }

    /// Apps are removed by the program that installed them.
    fn uninstall(&self, params: &Value) -> Result<Value, Failure> {
        let number = params["id"].as_u64().and_then(|n| usize::try_from(n).ok());
        let (drive, mount, n, item) = {
            let mut s = self.shared.lock();
            let a = fresh(&mut s, params)?;
            let found = number.and_then(|n| a.entry(n));
            let (n, item) = found.ok_or_else(|| live::on_field("id", "unknown entry"))?;
            (a.drive.clone(), a.mount.clone(), n, item)
        };
        if let Some(name) = Running::now().blocks(&item) {
            return Err(format!("{name} is still running").into());
        }
        match item.kind {
            Kind::Steam(app) => {
                if !testing() {
                    crate::platform::open_link(&format!("steam://uninstall/{app}"))?;
                }
                Ok(json!({ "opened": true }))
            }
            Kind::Installed => {
                if !testing() {
                    crate::platform::open_link("ms-settings:appsfeatures")?;
                }
                Ok(json!({ "opened": true }))
            }
            Kind::Flatpak { id, user } => self.start("uninstall", &drive, move |shared| {
                let before = fs::space(&mount).unwrap_or_default();
                let mut report = Report::default();
                match outside::remove_flatpak(&id, user) {
                    Ok(()) => report.done.push((n, item.size.unwrap_or(0))),
                    Err(e) => report.skip(&item.name, 1, e),
                }
                report.freed = report.done.iter().map(|d| d.1).sum();
                let after = settle(&mount, before, report.freed);
                finish(shared, report, before, after);
            }),
            _ => Err(live::on_field("id", "not an app")),
        }
    }
}

/// The category whose page lists an entry. Files and duplicates have lists
/// of their own.
fn page(i: &Item) -> Option<Cat> {
    match i.group {
        "apps" if matches!(i.kind, Kind::Steam(_)) || scan::is_game(&i.name) => Some(Cat::Games),
        "apps" => Some(Cat::Apps),
        "builds" => Some(Cat::Developer),
        "containers" => Some(Cat::Containers),
        "runtimes" | "system" => Some(Cat::System),
        "safe" | "caches" | "shaders" | "trash" => Some(Cat::Caches),
        _ => None,
    }
}

fn category(params: &Value) -> Result<Option<Cat>, Failure> {
    serde_json::from_value(params["cat"].clone())
        .map_err(|_| live::on_field("cat", "unknown category"))
}

fn filter(params: &Value) -> Result<Filter, Failure> {
    Ok(Filter {
        cat: category(params)?,
        min: params["min"].as_u64().unwrap_or(0),
    })
}

fn node(a: &Analysis, id: u64) -> Result<u32, Failure> {
    let id = u32::try_from(id).ok().filter(|i| a.tree.get(*i).is_some());
    id.ok_or_else(|| live::on_field("id", "unknown folder"))
}

impl Analysis {
    /// Why a file or folder of the tree stays.
    fn protected(&self, id: u32, path: &Path) -> Option<&'static str> {
        if self.tree.is_vm_part(id) {
            return Some("part");
        }
        let why = tree::protected(path, &self.places, &self.user_dirs, &self.libraries);
        if why.is_some() {
            return why;
        }
        match std::fs::symlink_metadata(path) {
            Ok(m) if fs::is_own(&m) && !fs::is_link(&m) => None,
            _ => Some("system"),
        }
    }

    fn node_json(&self, id: u32, size: u64, filter: Filter) -> Value {
        let path = self.tree.path(id);
        let node = self.tree.get(id);
        json!({
            "id": id,
            "name": path.file_name().map(|n| n.to_string_lossy()),
            "path": display(&path),
            "size": size,
            "cat": filter.cat.unwrap_or_else(|| self.tree.main_cat(id)),
            "dir": node.is_some_and(|n| n.dir),
            "open": !self.tree.children(id, filter).is_empty(),
            "protected": self.protected(id, &path),
        })
    }
}

/// The analysis a client means, if it is still fresh. Using it keeps it so.
fn fresh<'a>(s: &'a mut State, params: &Value) -> Result<&'a mut Analysis, Failure> {
    let a = s
        .analysis
        .as_mut()
        .filter(|a| params["scan_id"] == json!(a.id) && a.used_at.elapsed() <= FRESH)
        .ok_or_else(|| live::on_field("scan_id", "the analysis is too old, analyze again"))?;
    a.used_at = Instant::now();
    Ok(a)
}

fn add_duplicates(a: &mut Analysis, sets: Vec<Vec<PersonalFile>>) {
    for i in &mut a.items {
        if i.as_ref().is_some_and(|i| i.group == "duplicates") {
            *i = None;
        }
    }
    for (n, set) in sets.into_iter().take(1000).enumerate() {
        for f in set {
            let name = f.path.file_name().unwrap_or_default().to_string_lossy();
            let mut item = scan::unit("duplicates", name.into_owned(), "", Kind::File(f.ident));
            item.size = Some(f.size);
            item.used = Some(f.used);
            item.set = Some(n);
            item.cat = Some(if rules::is_media(&item.name) {
                Cat::Media
            } else {
                Cat::Documents
            });
            item.path = Some(f.path);
            a.items.push(Some(item));
        }
    }
    a.compared = true;
}

/// The parts of the bar. They add up to the used space: what could not be
/// read counts as system, and compressed drives use less than the files say.
fn shares(categories: &BTreeMap<Cat, u64>, used: u64) -> BTreeMap<Cat, u64> {
    let known: u64 = categories.values().sum();
    let mut out = categories.clone();
    if known > used {
        for size in out.values_mut() {
            *size = (*size as f64 / known as f64 * used as f64) as u64;
        }
    } else {
        *out.entry(Cat::System).or_default() += used - known;
    }
    out
}

/// Paths as people know them, without the `\\?\` of Windows.
fn display(p: &Path) -> String {
    let text = p.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

// ---------------------------------------------------------------- Deleting

#[derive(Default)]
struct Report {
    /// Number and size of entries that are gone.
    done: Vec<(usize, u64)>,
    /// Entries that were deleted in part: number and deleted bytes.
    partly: Vec<(usize, u64)>,
    freed: u64,
    skipped: Vec<Value>,
    /// The password dialog for the system's data was closed.
    declined: bool,
}

impl Report {
    /// What the page shows about the deletion; nothing when the only step
    /// was a password dialog that was closed: that is no failure.
    fn last(&self, freed: u64, cancelled: bool) -> Option<Value> {
        let nothing = self.done.is_empty() && self.partly.is_empty() && self.skipped.is_empty();
        if self.declined && nothing && !cancelled {
            return None;
        }
        Some(json!({
            "freed": freed,
            "expected": self.freed,
            "deleted": self.done.len(),
            "skipped": self.skipped,
            "cancelled": cancelled,
        }))
    }

    fn skip(&mut self, name: &str, count: u64, reason: impl Into<String>) {
        let reason: String = reason.into();
        self.skipped
            .push(json!({ "name": name, "count": count, "reason": reason }));
    }
}

fn remove(mount: &Path, chosen: &[(usize, Item)], mut spare: Vec<Item>, shared: &Shared) -> Report {
    let mut report = Report::default();
    let mut system = Vec::new();
    for (k, (n, item)) in chosen.iter().enumerate() {
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        shared.progress(k as f64 / chosen.len() as f64);
        if let Some(name) = Running::now_for(item).blocks(item) {
            report.skip(&item.name, 1, format!("running:{name}"));
            continue;
        }
        let size = item.size.unwrap_or(0);
        let result = match &item.kind {
            Kind::Tree {
                roots,
                whole,
                min_age,
            } => {
                let mut out = Outcome::default();
                for r in roots {
                    if *whole && !still_build(&r.path) {
                        out.skipped += 1;
                        out.reason = Some("changed".into());
                        continue;
                    }
                    fs::delete_tree(&r.path, r.seen, *whole, *min_age, &shared.stop, &mut out);
                }
                report.freed += out.freed;
                if let Some(reason) = out.reason {
                    report.skip(&item.name, out.skipped, reason);
                }
                if out.skipped > 0 || shared.stop.load(Ordering::Relaxed) {
                    report.partly.push((*n, out.freed));
                } else {
                    report.done.push((*n, size));
                }
                continue;
            }
            Kind::File(ident) => {
                let path = item.path.as_deref().unwrap_or(Path::new(""));
                if item.group == "picked"
                    && let Some(name) = tree::in_use(path)
                {
                    report.skip(&item.name, 1, format!("running:{name}"));
                    continue;
                }
                match spare_copy(item, path, ident, &spare, &shared.stop) {
                    Ok(true) => fs::delete_file(path, ident)
                        .map(|freed| report.freed += freed)
                        .map_err(|e| fs::code(&e).to_string()),
                    Ok(false) => {
                        // The last copy always stays and protects the rest.
                        spare.push(item.clone());
                        Err("last-copy".into())
                    }
                    Err(e) => Err(e),
                }
            }
            Kind::Folder(r) => {
                let mut out = Outcome::default();
                if let Some(name) = tree::in_use(&r.path) {
                    report.skip(&item.name, 1, format!("running:{name}"));
                    continue;
                }
                fs::delete_tree(&r.path, r.seen, true, None, &shared.stop, &mut out);
                report.freed += out.freed;
                if let Some(reason) = out.reason {
                    report.skip(&item.name, out.skipped, reason);
                }
                if out.skipped > 0 || shared.stop.load(Ordering::Relaxed) {
                    report.partly.push((*n, out.freed));
                } else {
                    report.done.push((*n, size));
                }
                continue;
            }
            Kind::System(action) => {
                system.push((*n, *action, item));
                continue;
            }
            Kind::Containers(engine) => outside::prune(engine).map(|()| report.freed += size),
            Kind::Runtimes => outside::remove_runtimes().map(|()| report.freed += size),
            Kind::RecycleBin => outside::empty_recycle_bin(mount).map(|()| report.freed += size),
            _ => Err("failed".into()),
        };
        match result {
            Ok(()) => report.done.push((*n, size)),
            Err(e) => report.skip(&item.name, 1, e),
        }
    }
    if !system.is_empty() && !shared.stop.load(Ordering::Relaxed) {
        let actions: Vec<&str> = system.iter().map(|s| s.1).collect();
        let result = outside::clean_system(&actions);
        for (n, action, item) in system {
            match &result {
                Ok(failed) if failed.contains(&action) => report.skip(&item.name, 1, "failed"),
                Ok(_) => {
                    report.freed += item.size.unwrap_or(0);
                    report.done.push((n, item.size.unwrap_or(0)));
                }
                Err(e) if e == crate::elevate::CANCELLED => report.declined = true,
                Err(e) => report.skip(&item.name, 1, e.clone()),
            }
        }
    }
    report
}

/// A build folder that can still be built again: its project is there.
fn still_build(path: &Path) -> bool {
    let Some(project) = path.parent() else {
        return false;
    };
    if path.ends_with("target") {
        path.join("CACHEDIR.TAG").is_file() && project.join("Cargo.toml").is_file()
    } else {
        project.join("package.json").is_file()
    }
}

/// Whether a file may go: always, unless it is a duplicate without another
/// copy that is still there and still the same.
fn spare_copy(
    item: &Item,
    path: &Path,
    ident: &fs::Ident,
    spare: &[Item],
    stop: &AtomicBool,
) -> Result<bool, String> {
    if item.set.is_none() {
        return Ok(true);
    }
    let unchanged = |p: &Path, seen: &fs::Ident| {
        std::fs::symlink_metadata(p)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|m| fs::ident(p, &m))
            .as_ref()
            == Some(seen)
    };
    if !unchanged(path, ident) {
        return Err("changed".into());
    }
    Ok(spare.iter().filter(|s| s.set == item.set).any(|s| {
        let (Some(p), Kind::File(seen)) = (&s.path, &s.kind) else {
            return false;
        };
        (seen.dev, seen.ino) != (ident.dev, ident.ino)
            && unchanged(p, seen)
            && duplicates::same_content(path, p, stop).unwrap_or(false)
    }))
}

/// Free space after a deletion; some file systems need a moment.
fn settle(mount: &Path, before: Space, expected: u64) -> Space {
    let mut now = before;
    for _ in 0..10 {
        fs::flush(mount);
        now = fs::space(mount).unwrap_or(before);
        if now.free.saturating_sub(before.free) >= expected / 10 * 9 {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    now
}

/// Takes what is gone out of the analysis and keeps the result.
fn finish(shared: &Shared, report: Report, before: Space, after: Space) {
    let mut s = shared.lock();
    s.last = report.last(
        after.free.saturating_sub(before.free),
        shared.stop.load(Ordering::Relaxed),
    );
    let Some(a) = s.analysis.as_mut() else {
        return;
    };
    a.space = after;
    let mut paths = std::collections::HashSet::new();
    let mut folders: Vec<PathBuf> = Vec::new();
    for (n, size) in report.done {
        if let Some(item) = a.items[n].take() {
            match &item.kind {
                Kind::File(_) => drop(item.path.as_deref().and_then(|p| a.tree.remove(p))),
                Kind::Folder(r) => {
                    for (c, gone) in Cat::ALL
                        .iter()
                        .zip(a.tree.remove(&r.path).unwrap_or_default())
                    {
                        let sum = a.categories.entry(*c).or_default();
                        *sum = sum.saturating_sub(gone);
                    }
                    folders.push(r.path.clone());
                }
                Kind::Containers(_) => {
                    if let Some(node) = a.tree.containers() {
                        let mut gone = [0; Cat::ALL.len()];
                        gone[Cat::Containers as usize] = size;
                        a.tree.shrink(node, gone);
                    }
                }
                Kind::Tree {
                    roots, whole: true, ..
                } => {
                    for r in roots {
                        a.tree.remove(&r.path);
                    }
                }
                _ => {}
            }
            if let Some(c) = item.cat.and_then(|c| a.categories.get_mut(&c)) {
                *c = c.saturating_sub(size);
            }
            if matches!(item.kind, Kind::File(_)) {
                paths.extend(item.path);
            }
        }
    }
    for (n, size) in report.partly {
        if let Some(item) = a.items[n].as_mut() {
            item.size = item.size.map(|s| s.saturating_sub(size));
            if let Some(c) = item.cat.and_then(|c| a.categories.get_mut(&c)) {
                *c = c.saturating_sub(size);
            }
        }
    }
    // The same file may be listed as large and as a duplicate.
    let inside = |p: &PathBuf| paths.contains(p) || folders.iter().any(|f| p.starts_with(f));
    let gone = |p: &Option<PathBuf>| p.as_ref().is_some_and(inside);
    for i in &mut a.items {
        if i.as_ref().is_some_and(|i| gone(&i.path)) {
            *i = None;
        }
    }
    a.candidates.retain(|c| !inside(&c.path));
    // A file without another copy is no duplicate any more.
    let mut copies: BTreeMap<usize, usize> = BTreeMap::new();
    for set in a.items.iter().flatten().filter_map(|i| i.set) {
        *copies.entry(set).or_default() += 1;
    }
    for i in &mut a.items {
        if i.as_ref()
            .and_then(|i| i.set)
            .is_some_and(|set| copies[&set] < 2)
        {
            *i = None;
        }
    }
}

// --------------------------------------------------------- Running programs

struct Process {
    name: String,
    /// First words of the command, without folders.
    words: Vec<String>,
    exe: Option<PathBuf>,
    /// Working folder, for build tools.
    cwd: Option<PathBuf>,
    flatpak: Option<String>,
}

/// Programs that run now, so nothing is deleted under them.
#[derive(Default)]
struct Running(Vec<Process>);

impl Running {
    fn now() -> Self {
        const TOOLS: [&str; 8] = [
            "cargo", "rustc", "node", "npm", "pnpm", "yarn", "bun", "deno",
        ];
        let own = |p: &crate::collect::procs::Proc| p.own;
        let list = crate::collect::procs::Tracker::new().scan(&[], false);
        Self(
            list.into_iter()
                .filter(own)
                .map(|p| {
                    let name = p.name.to_lowercase();
                    let name = name.strip_suffix(".exe").unwrap_or(&name).to_string();
                    // "npm run dev" and similar are named after the command.
                    let tool = TOOLS.iter().any(|t| name.starts_with(t));
                    let cwd = (cfg!(unix) && tool)
                        .then(|| std::fs::read_link(format!("/proc/{}/cwd", p.pid)).ok())
                        .flatten();
                    let words = p.cmd.split_whitespace().take(3);
                    let words = words
                        .filter_map(|w| w.rsplit(['/', '\\']).next())
                        .map(str::to_lowercase)
                        .collect();
                    // Scanned paths on Windows start with `\\?\`.
                    let long = if cfg!(windows) { r"\\?\" } else { "" };
                    Process {
                        name,
                        words,
                        exe: p.exe.map(|e| PathBuf::from(format!("{long}{e}"))),
                        cwd,
                        flatpak: p.flatpak,
                    }
                })
                .collect(),
        )
    }

    /// Files of the user are not bound to a program: no need to look.
    fn now_for(item: &Item) -> Self {
        if matches!(item.kind, Kind::File(_) | Kind::Folder(_)) {
            Self::default()
        } else {
            Self::now()
        }
    }

    /// The program that must be closed before this entry can go.
    fn blocks(&self, item: &Item) -> Option<String> {
        if item.block.iter().any(|b| b == "system-update") {
            return Some("system-update".into());
        }
        for p in &self.0 {
            let by_name = item.block.iter().any(|b| match &p.flatpak {
                Some(f) => f == b,
                None if b.starts_with("tool:") => {
                    let tool = &b["tool:".len()..];
                    // "pip3.14" and "npm-cli.js" as well, but not "npmfoo".
                    p.words.iter().any(|w| {
                        w.strip_prefix(tool)
                            .is_some_and(|rest| !rest.starts_with(char::is_alphabetic))
                    })
                }
                None => {
                    let b = b.to_lowercase();
                    let file = p.exe.as_deref().and_then(Path::file_stem);
                    p.name == b || file.is_some_and(|f| f.to_string_lossy().to_lowercase() == b)
                }
            });
            if by_name {
                return Some(if item.group == "safe" || item.group == "apps" {
                    item.name.clone()
                } else {
                    p.name.clone()
                });
            }
            if let Kind::Tree {
                roots, whole: true, ..
            } = &item.kind
            {
                let used = roots.iter().any(|r| {
                    let project = r.path.parent().unwrap_or(&r.path);
                    // Windows does not tell the working folder.
                    let tool = if r.path.ends_with("target") {
                        ["cargo", "rustc"].contains(&p.name.as_str())
                    } else {
                        p.name == "node"
                    };
                    (cfg!(windows) && tool)
                        || p.exe.as_ref().is_some_and(|e| e.starts_with(&r.path))
                        || p.cwd.as_ref().is_some_and(|c| c.starts_with(project))
                });
                if used {
                    return Some(p.name.clone());
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------- Analysis

/// Where a partition is mounted. Tests use a folder instead.
fn mount_of(drive: &str, partitions: &[Partition]) -> Option<PathBuf> {
    if testing() {
        return std::env::var_os("TUXHUB_SYSTEMS_TEST_DRIVE")
            .filter(|_| drive == "test")
            .map(PathBuf::from)
            .filter(|p| p.is_dir());
    }
    let p = partitions.iter().find(|p| p.id == drive)?;
    let mount = PathBuf::from(p.mount.as_ref()?);
    mount.is_dir().then_some(mount)
}

#[cfg(unix)]
mod mounts {
    use super::*;

    /// Mount points with their source (`/dev/…`), from `mountinfo`.
    pub fn parse(text: &str) -> Vec<(PathBuf, String)> {
        text.lines()
            .filter_map(|l| {
                let (left, right) = l.split_once(" - ")?;
                let point = left.split(' ').nth(4)?;
                let source = right.split(' ').nth(1)?;
                Some((PathBuf::from(unescape(point)), source.to_string()))
            })
            .collect()
    }

    /// `\040` is a space.
    fn unescape(s: &str) -> String {
        let mut out = s.to_string();
        for (code, c) in [
            ("\\040", " "),
            ("\\011", "\t"),
            ("\\012", "\n"),
            ("\\134", "\\"),
        ] {
            out = out.replace(code, c);
        }
        out
    }

    pub fn source<'m>(mounts: &'m [(PathBuf, String)], path: &Path) -> Option<&'m str> {
        mounts
            .iter()
            .filter(|(p, _)| path.starts_with(p))
            .max_by_key(|(p, _)| p.components().count())
            .map(|(_, s)| s.as_str())
    }

    /// Mount points of the system itself are not looked through. Other
    /// drives may be mounted in a home folder or in `/var/mnt`.
    pub fn is_system(p: &Path) -> bool {
        const WITH_CONTENT: [&str; 9] = [
            "/usr", "/boot", "/efi", "/nix", "/sysroot", "/ostree", "/etc", "/root", "/var",
        ];
        const ALONE: [&str; 7] = [
            "/",
            "/home",
            "/opt",
            "/tmp",
            "/srv",
            "/var/home",
            "/var/mnt",
        ];
        let data = p.starts_with("/var/mnt") || p.starts_with("/var/home");
        ALONE.iter().any(|s| p == Path::new(s))
            || (!data && WITH_CONTENT.iter().any(|s| p.starts_with(s)))
    }
}

/// The folders of a drive to look through, and what they count as.
fn folders(mount: &Path, places: &Places) -> Vec<(PathBuf, Cat)> {
    let mut out: Vec<(PathBuf, Cat)> = Vec::new();
    let mut add = |p: &Path, cat| {
        let dev = |p: &Path| std::fs::metadata(p).map(|m| fs::device(p, &m)).ok();
        // Another file system inside a folder is not entered from there.
        let covered = |o: &Path| p.starts_with(o) && dev(p) == dev(o);
        if p.is_dir() && !out.iter().any(|(o, _)| covered(o)) {
            out.push((p.to_path_buf(), cat));
        }
    };
    let bases = [
        (places.home.as_path(), Cat::Documents),
        (places.cache.as_path(), Cat::Caches),
        (places.data.as_path(), Cat::Apps),
    ];
    #[cfg(unix)]
    {
        let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mounts = mounts::parse(&text);
        let own = mounts::source(&mounts, mount);
        for (p, cat) in bases {
            if mounts::source(&mounts, p) == own {
                add(p, cat);
            }
        }
        if testing() {
            add(mount, Cat::Documents);
            return out;
        }
        for p in ["/var/lib/flatpak", "/var/lib/snapd/snaps", "/opt"] {
            if mounts::source(&mounts, Path::new(p)) == own {
                add(Path::new(p), Cat::Apps);
            }
        }
        // Only counted; nothing is offered there.
        for p in ["/usr", "/var", "/etc", "/srv", "/root"] {
            if mounts::source(&mounts, Path::new(p)) == own {
                add(Path::new(p), Cat::System);
            }
        }
        let mut seen = BTreeSet::new();
        for (p, source) in &mounts {
            use std::os::unix::fs::MetadataExt;
            let Ok(m) = std::fs::metadata(p) else {
                continue;
            };
            // The same folder may be mounted twice.
            if Some(source.as_str()) == own
                && !mounts::is_system(p)
                && !places.home.starts_with(p)
                && seen.insert((m.dev(), m.ino()))
            {
                add(p, Cat::Documents);
            }
        }
    }
    #[cfg(windows)]
    {
        let root = std::fs::canonicalize(mount).unwrap_or_else(|_| mount.to_path_buf());
        for (p, cat) in bases {
            if p.starts_with(&root) {
                add(p, cat);
            }
        }
        // Holds the folders above as well; "Users" is left out there.
        if !testing() || !places.home.starts_with(&root) {
            add(&root, Cat::Documents);
        }
    }
    out
}

/// Looks through a drive. `None` when cancelled.
fn analyze(
    mount: &Path,
    stop: &AtomicBool,
    mut progress: impl FnMut(f64),
) -> Result<Option<(Space, Found)>, String> {
    fs::low_priority();
    let space = fs::space(mount).map_err(|e| e.to_string())?;
    let used = space.used.max(1);
    let places = Places::current().map_err(|e| e.to_string())?;
    let folders = folders(mount, &places);
    let here = |p: &Path| folders.iter().any(|(f, _)| p.starts_with(f));
    // Folders inside another one are counted on their own.
    let mut skip: Vec<PathBuf> = folders.iter().map(|f| f.0.clone()).collect();
    #[cfg(unix)]
    let images = if testing() {
        None
    } else {
        // Podman counts its storage itself; parts of it are not readable.
        outside::podman_storage()
            .filter(|s| here(s))
            .and_then(|storage| {
                let found = outside::podman()?;
                skip.push(storage.clone());
                Some((storage, found))
            })
    };
    let mut scan = Scan::new(
        &places,
        rules::rules(&places, mount),
        std::mem::take(&mut skip),
        if cfg!(windows) {
            std::fs::canonicalize(mount).unwrap_or_else(|_| mount.to_path_buf())
        } else {
            PathBuf::from("/")
        },
    );
    #[cfg(unix)]
    if let Some((storage, (_, total))) = &images {
        scan.containers(storage, *total);
    }
    for (dir, cat) in &folders {
        let mut report = |counted: u64| progress(counted as f64 / used as f64);
        if !scan.walk(dir, *cat, stop, &mut report) {
            return Ok(None);
        }
    }
    let mut found = scan.finish();
    found.items.extend(outside::steam(&found.libraries));
    if testing() {
        return Ok(Some((space, found)));
    }
    #[cfg(unix)]
    {
        if let Some((_, (item, _))) = images {
            found.items.extend(item);
        }
        if here(&places.home) {
            found.items.extend(outside::docker());
        }
        if here(Path::new("/var/lib/flatpak")) || here(&places.data.join("flatpak")) {
            found.items.extend(outside::flatpak());
        }
        let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mounts = mounts::parse(&text);
        if mounts::source(&mounts, Path::new("/var/cache")) == mounts::source(&mounts, mount) {
            found.items.extend(outside::system());
        }
    }
    #[cfg(windows)]
    {
        found.items.extend(outside::recycle_bin(mount));
        if here(&places.home) {
            found.items.extend(outside::system());
            let name = "Installed apps".to_string();
            let item = scan::unit("apps", name, "installed", Kind::Installed);
            found.items.push(item);
        }
    }
    if stop.load(Ordering::Relaxed) {
        return Ok(None);
    }
    Ok(Some((space, found)))
}

/// What "Optimize" can free on the drive with the home folder.
pub(crate) struct Quick {
    mount: PathBuf,
    items: Vec<Item>,
}

impl Quick {
    pub fn look() -> Option<Self> {
        let mount = crate::paths::home().ok()?;
        let found = analyze(&mount, &AtomicBool::new(false), |_| {}).ok()??;
        let keep = |i: &Item| matches!(i.group, "safe" | "containers");
        let items = found.1.items.into_iter().filter(keep).collect();
        Some(Self { mount, items })
    }

    pub fn size(&self, group: &str) -> u64 {
        let mine = self.items.iter().filter(|i| i.group == group);
        mine.filter_map(|i| i.size).sum()
    }

    /// Caches that can go now; those of running programs stay.
    pub fn safe(&self) -> u64 {
        let running = Running::now();
        let free = |i: &&Item| i.group == "safe" && running.blocks(i).is_none();
        self.items.iter().filter(free).filter_map(|i| i.size).sum()
    }

    pub fn free(
        self,
        clients: &Clients,
        progress: Arc<dyn Fn(f64) + Send + Sync>,
    ) -> Result<(), String> {
        let safe = self.items.into_iter().filter(|i| i.group == "safe");
        let chosen: Vec<(usize, Item)> = safe.enumerate().collect();
        let mut shared = Cleanup::new(clients.clone()).shared.clone();
        shared.hook = Some(progress);
        shared.stop.store(false, Ordering::Relaxed);
        remove(&self.mount, &chosen, Vec::new(), &shared);
        Ok(())
    }
}

/// The analysis of the drive with the home folder, for the command line.
pub fn print() -> Result<(), String> {
    let mount = if cfg!(windows) {
        let home = crate::paths::home().map_err(|e| e.to_string())?;
        home.ancestors().last().unwrap_or(&home).to_path_buf()
    } else {
        crate::paths::home().map_err(|e| e.to_string())?
    };
    let stop = AtomicBool::new(false);
    let Some((space, found)) = analyze(&mount, &stop, |_| {})? else {
        return Ok(());
    };
    let gb = |n: u64| format!("{:>8.1} GiB", n as f64 / f64::from(1 << 30));
    println!("{}  free of {}", gb(space.free), gb(space.total).trim());
    for (c, size) in &shares(&found.categories, space.used) {
        println!("{}  {c:?}", gb(*size));
    }
    let running = Running::now();
    let mut items = found.items;
    items.sort_by_key(|i| (i.group, std::cmp::Reverse(i.size)));
    let mut last = "";
    for i in &items {
        if i.group != last {
            last = i.group;
            println!("\n{last}");
        }
        let path = i.path.as_deref().map(display).unwrap_or_default();
        let by = running.blocks(i).map(|b| format!("  [{b}]"));
        // Names of files and programs can hold anything, also control
        // characters.
        let text = format!("{}  {path}{}", i.name, by.unwrap_or_default());
        println!(
            "{}  {}",
            gb(i.size.unwrap_or(0)),
            text.replace(char::is_control, "?")
        );
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_closed_password_dialog_leaves_the_page_as_it_was() {
        let declined = Report {
            declined: true,
            ..Report::default()
        };
        assert_eq!(declined.last(0, false), None);
        // Other entries went: the page tells about them, not the dialog.
        let mut more = Report {
            declined: true,
            done: vec![(0, 10)],
            freed: 10,
            ..Report::default()
        };
        let last = more.last(10, false).unwrap();
        assert_eq!(
            (last["deleted"].clone(), last["skipped"].clone()),
            (json!(1), json!([]))
        );
        more.done.clear();
        more.skip("x", 1, "in-use");
        assert!(more.last(0, false).is_some());
        // Nothing done at all, without a dialog: the page says so.
        assert!(Report::default().last(0, false).is_some());
    }

    #[test]
    fn the_bar_adds_up_to_the_used_space() {
        let all = BTreeMap::from([(Cat::Games, 60), (Cat::Apps, 20)]);
        assert_eq!(shares(&all, 100)[&Cat::System], 20);
        let squeezed = shares(&all, 40);
        assert_eq!((squeezed[&Cat::Games], squeezed[&Cat::Apps]), (30, 10));
    }

    #[test]
    fn finds_the_drive_of_a_folder() {
        let text = "1 0 0:30 /root / rw - btrfs /dev/a rw\n2 1 0:30 /home /home rw shared:1 - btrfs /dev/a rw\n3 1 8:1 / /mnt/My\\040Games rw - ext4 /dev/b rw\n";
        let m = mounts::parse(text);
        assert_eq!(mounts::source(&m, Path::new("/home/x")), Some("/dev/a"));
        assert_eq!(
            mounts::source(&m, Path::new("/mnt/My Games/x")),
            Some("/dev/b")
        );
        assert!(
            mounts::is_system(Path::new("/var/lib")) && !mounts::is_system(Path::new("/mnt/x"))
        );
    }
}
