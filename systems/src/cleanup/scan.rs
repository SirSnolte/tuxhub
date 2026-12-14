//! The analysis: what uses the space of a drive. It only reads.

use super::fs;
use super::rules::{self, Places, Rule};
use super::tree::Tree;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;
/// Smaller caches and build folders are not listed.
const MIN_UNIT: u64 = 10 * MIB;
const LARGE: u64 = 100 * MIB;
const MIN_OLD: u64 = 10 * MIB;
const OLD_MS: i64 = 365 * 86_400_000;
const MIN_DUPLICATE: u64 = MIB;
const MAX_FILES: usize = 2000;
const MAX_CANDIDATES: usize = 200_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
#[derive(serde::Deserialize)]
pub enum Cat {
    Vms,
    Games,
    Apps,
    Containers,
    Developer,
    Documents,
    Media,
    Caches,
    System,
}

impl Cat {
    pub const ALL: [Cat; 9] = [
        Cat::Vms,
        Cat::Games,
        Cat::Apps,
        Cat::Containers,
        Cat::Developer,
        Cat::Documents,
        Cat::Media,
        Cat::Caches,
        Cat::System,
    ];
}

/// A file of the user that can be looked through.
#[derive(Debug, Clone)]
pub struct PersonalFile {
    pub path: PathBuf,
    pub ident: fs::Ident,
    pub size: u64,
    pub used: i64,
}

/// A folder as the analysis saw it: path, device and inode.
#[derive(Debug, Clone)]
pub struct Root {
    pub path: PathBuf,
    pub seen: (u64, u64),
}

/// How an entry is deleted. Each system has some of them only.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum Kind {
    Tree {
        roots: Vec<Root>,
        /// Delete the folder too, not only what is inside.
        whole: bool,
        min_age: Option<Duration>,
    },
    File(fs::Ident),
    /// A folder someone chose in the tree, with everything in it.
    Folder(Root),
    /// Unused images; the program that manages them.
    Containers(&'static str),
    Runtimes,
    /// Needs administrator rights: `packages`, `journal`, `snaps` or
    /// `components`.
    System(&'static str),
    RecycleBin,
    Steam(u64),
    Flatpak {
        id: String,
        user: bool,
    },
    /// Opens the list of installed apps of the system.
    Installed,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub group: &'static str,
    pub name: String,
    pub hint: &'static str,
    pub path: Option<PathBuf>,
    /// `None` when the system does not say how much it is.
    pub size: Option<u64>,
    pub used: Option<i64>,
    pub kind: Kind,
    pub block: Vec<String>,
    /// Part of the bar this space is counted in.
    pub cat: Option<Cat>,
    /// Duplicates with the same number have the same content.
    pub set: Option<usize>,
}

#[derive(Debug, Default)]
pub struct Found {
    pub items: Vec<Item>,
    pub categories: BTreeMap<Cat, u64>,
    /// Files to compare when looking for duplicates.
    pub candidates: Vec<PersonalFile>,
    pub libraries: Vec<PathBuf>,
    pub tree: Tree,
}

#[derive(Debug, Clone, Copy)]
struct Ctx {
    cat: Cat,
    unit: Option<usize>,
    /// Files here belong to the user, not to a program.
    personal: bool,
    duplicates: bool,
    builds: bool,
    /// The folder in the tree.
    node: u32,
}

const DEVELOPER: [&str; 14] = [
    ".cargo", ".rustup", ".gradle", ".npm", ".m2", ".android", ".vscode", ".nvm", ".bun", ".deno",
    ".pyenv", ".docker", ".java", ".dotnet",
];
const GAMES: [&str; 10] = [
    "steam",
    "prismlauncher",
    "minecraft",
    "lutris",
    "heroic",
    "bottles",
    "retroarch",
    "dolphin-emu",
    "ryujinx",
    "umu",
];
/// Folders of Windows itself, at the top of a drive.
const WINDOWS_SYSTEM: [&str; 8] = [
    "windows",
    "programdata",
    "$recycle.bin",
    "system volume information",
    "recovery",
    "users",
    "$winreagent",
    "perflogs",
];

/// A disk of a virtual machine.
fn is_vm(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    rules::is_vm_part(&name) || name.ends_with(".vmx")
}

pub fn is_game(name: &str) -> bool {
    let n = name.to_lowercase();
    GAMES.iter().any(|g| n.contains(g))
}

pub struct Scan<'a> {
    places: &'a Places,
    rules: HashMap<PathBuf, usize>,
    /// Folders on the way to a known folder.
    parents: HashSet<PathBuf>,
    skip: HashSet<PathBuf>,
    seen: HashSet<(u64, u64)>,
    files: Vec<Item>,
    found: Found,
    counted: u64,
    now: i64,
    last_report: Instant,
}

impl<'a> Scan<'a> {
    pub fn new(places: &'a Places, rules: Vec<Rule>, skip: Vec<PathBuf>, base: PathBuf) -> Self {
        let mut scan = Self {
            places,
            rules: HashMap::new(),
            parents: HashSet::new(),
            skip: skip.into_iter().chain(places.own.iter().cloned()).collect(),
            seen: HashSet::new(),
            files: Vec::new(),
            found: Found {
                tree: Tree::new(base),
                ..Found::default()
            },
            counted: 0,
            now: crate::collect::now_ms(),
            last_report: Instant::now(),
        };
        for r in rules {
            let i = scan.found.items.len();
            for root in r.roots {
                scan.parents
                    .extend(root.ancestors().skip(1).map(Path::to_path_buf));
                scan.rules.insert(root, i);
            }
            let kind = Kind::Tree {
                roots: Vec::new(),
                whole: false,
                min_age: r.min_age,
            };
            let mut item = unit(r.group, r.name, r.hint, kind);
            item.block = r.block;
            scan.found.items.push(item);
        }
        scan
    }

    /// Adds everything below `root`. Returns false when cancelled.
    pub fn walk(
        &mut self,
        root: &Path,
        cat: Cat,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(root) else {
            return true;
        };
        if !meta.is_dir() || fs::is_link(&meta) {
            return true;
        }
        let dev = fs::device(root, &meta);
        let personal = cat == Cat::Documents;
        let ctx = Ctx {
            cat,
            unit: None,
            personal,
            duplicates: personal,
            builds: personal,
            node: self.found.tree.folder(root),
        };
        let mut stack = vec![(root.to_path_buf(), ctx)];
        while let Some((dir, ctx)) = stack.pop() {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            self.folder(&dir, ctx, dev, &mut stack);
            if self.last_report.elapsed() > Duration::from_millis(300) {
                self.last_report = Instant::now();
                progress(self.counted);
            }
        }
        true
    }

    fn folder(&mut self, dir: &Path, mut ctx: Ctx, dev: u64, stack: &mut Vec<(PathBuf, Ctx)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name(), e.metadata().ok()?)))
            .filter(|(_, m)| !fs::is_link(m))
            .collect();
        let has = |name: &str| entries.iter().any(|(n, _)| n == name);
        if ctx.cat == Cat::Documents && entries.iter().any(|(n, _)| is_vm(n)) {
            ctx.cat = Cat::Vms;
        }
        let cargo = has("Cargo.toml");
        let node = has("package.json")
            && [
                "package-lock.json",
                "yarn.lock",
                "pnpm-lock.yaml",
                "bun.lock",
                "bun.lockb",
            ]
            .iter()
            .any(|l| has(l));
        if has(".git") {
            // Equal files in a project are there on purpose.
            ctx.duplicates = false;
            if ctx.cat == Cat::Documents {
                ctx.cat = Cat::Developer;
            }
        }
        if ctx.personal && is_program_folder(dir, entries.iter().map(|(n, _)| n.to_string_lossy()))
        {
            ctx.personal = false;
            ctx.duplicates = false;
        }
        // Flatpak links the files of its apps into `repo`. Looked at last, they
        // count for the apps.
        if dir.ends_with("flatpak") {
            entries.sort_by_key(|(n, _)| n != "repo");
        }
        for (name, m) in entries {
            let path = dir.join(&name);
            if m.is_dir() {
                if fs::device(&path, &m) == dev
                    && !self.skip.contains(&path)
                    && let Some(mut next) = self.enter(dir, &path, &m, ctx, (cargo, node))
                {
                    next.node = self.found.tree.add(ctx.node, &name, true);
                    stack.push((path, next));
                }
            } else if m.is_file() {
                self.file(path, &name.to_string_lossy(), &m, ctx);
            }
        }
    }

    /// What the files of a subfolder count as, `None` to leave it out.
    fn enter(
        &mut self,
        dir: &Path,
        path: &Path,
        m: &std::fs::Metadata,
        ctx: Ctx,
        (cargo, node): (bool, bool),
    ) -> Option<Ctx> {
        let raw = path.file_name()?;
        let name = raw.to_string_lossy();
        let mut next = ctx;
        if ctx.unit.is_some() {
            return Some(next);
        }
        if let Some(&i) = self.rules.get(path) {
            self.root(i, path, m);
            return Some(inside(i, Cat::Caches));
        }
        let top = dir == self.places.home;
        if cfg!(windows) && dir.parent().is_none() {
            if WINDOWS_SYSTEM.contains(&name.to_lowercase().as_str()) {
                return None;
            }
            if name.starts_with("Program Files") {
                next = foreign(Cat::Apps);
            }
        }
        if dir == self.places.data && (name == "containers" || name == "docker") {
            return Some(foreign(Cat::Containers));
        }
        // What all Flatpak apps share; Flatpak removes it when none needs it.
        if cfg!(unix) && dir.ends_with("flatpak") && (name == "runtime" || name == "repo") {
            return Some(foreign(Cat::System));
        }
        if name.eq_ignore_ascii_case("steamapps") {
            // Games keep copies of Steam inside their library.
            if !self.found.libraries.iter().any(|l| path.starts_with(l)) {
                self.found.libraries.push(path.to_path_buf());
            }
            return Some(foreign(Cat::Games));
        }
        if name == "shadercache"
            && dir
                .file_name()
                .is_some_and(|d| d.eq_ignore_ascii_case("steamapps"))
        {
            let mut item = unit("shaders", "Steam".into(), "shaders", tree(false));
            item.block = vec!["steam".into(), "com.valvesoftware.Steam".into()];
            return Some(self.add(item, path, m, Cat::Caches));
        }
        let build = ctx.builds
            && ((name == "target" && cargo && path.join("CACHEDIR.TAG").is_file())
                || (name == "node_modules" && node));
        if build {
            let project = dir.file_name().unwrap_or_default().to_string_lossy();
            let hint = if name == "target" {
                "build"
            } else {
                "packages"
            };
            let item = unit("builds", format!("{project}/{name}"), hint, tree(true));
            return Some(self.add(item, path, m, Cat::Developer));
        }
        // Caches of single apps, unless a known folder is inside.
        let sandbox = self.places.home.join(".var").join("app");
        let app = if cfg!(unix) && dir == self.places.cache {
            Some(name.to_string())
        } else if cfg!(unix) && name == "cache" && dir.parent() == Some(&sandbox) {
            dir.file_name().map(|n| n.to_string_lossy().into_owned())
        } else {
            None
        };
        if let Some(app) = app {
            if rules::keeps_data(&app) || self.parents.contains(path) {
                return Some(foreign(Cat::Caches));
            }
            let mut item = unit("caches", app.clone(), rules::cache_hint(&app), tree(false));
            item.block = vec![app];
            return Some(self.add(item, path, m, Cat::Caches));
        }
        if path == self.places.cache && cfg!(unix) {
            return Some(foreign(Cat::Caches));
        }
        if fs::is_hidden(raw, m) {
            next.personal = false;
            next.duplicates = false;
            if top {
                next.builds = false;
                next.cat = if DEVELOPER.contains(&&*name) {
                    Cat::Developer
                } else {
                    Cat::Apps
                };
            } else if name == ".git" {
                next.builds = false;
                next.cat = Cat::Developer;
            }
        }
        if !next.personal && next.cat == Cat::Apps && is_game(&name) {
            next.cat = Cat::Games;
        }
        Some(next)
    }

    fn add(&mut self, item: Item, path: &Path, m: &std::fs::Metadata, cat: Cat) -> Ctx {
        let i = self.found.items.len();
        self.found.items.push(item);
        self.root(i, path, m);
        inside(i, cat)
    }

    /// Adds a folder to an entry.
    fn root(&mut self, i: usize, path: &Path, m: &std::fs::Metadata) {
        let (Some(id), true) = (fs::ident(path, m), fs::is_own(m)) else {
            return;
        };
        let item = &mut self.found.items[i];
        item.path.get_or_insert_with(|| path.to_path_buf());
        item.used = item.used.max(Some(fs::last_used(m)));
        if let Kind::Tree { roots, .. } = &mut item.kind {
            roots.push(Root {
                path: path.to_path_buf(),
                seen: (id.dev, id.ino),
            });
        }
    }

    fn file(&mut self, path: PathBuf, name: &str, m: &std::fs::Metadata, ctx: Ctx) {
        if fs::is_placeholder(m) || fs::shared_inode(m).is_some_and(|i| !self.seen.insert(i)) {
            return;
        }
        let size = fs::allocated(m);
        self.counted += size;
        let cat = if ctx.cat == Cat::Documents && rules::is_media(name) {
            Cat::Media
        } else {
            ctx.cat
        };
        *self.found.categories.entry(cat).or_default() += size;
        let key = rules::is_sensitive(name);
        let raw = path.file_name().unwrap_or_default();
        self.found.tree.file(ctx.node, raw, size, cat, key);
        if let Some(i) = ctx.unit {
            let item = &mut self.found.items[i];
            if let Kind::Tree {
                min_age: Some(age), ..
            } = item.kind
                && !fs::is_older(m, age)
            {
                return;
            }
            item.cat = Some(cat);
            *item.size.get_or_insert(0) += size;
            return;
        }
        if !ctx.personal
            || size < MIN_DUPLICATE
            || !fs::is_own(m)
            || fs::is_hidden(name.as_ref(), m)
            || rules::is_sensitive(name)
        {
            return;
        }
        let used = fs::last_used(m);
        let listed = size >= LARGE || (size >= MIN_OLD && self.now - used > OLD_MS);
        let compare = ctx.duplicates && self.found.candidates.len() < MAX_CANDIDATES;
        if !listed && !compare {
            return;
        }
        let Some(ident) = fs::ident(&path, m) else {
            return;
        };
        if listed {
            let hint = if rules::is_vm_part(name) {
                "vm"
            } else if self.now - used > OLD_MS {
                "old"
            } else {
                ""
            };
            let mut item = unit("files", name.into(), hint, Kind::File(ident));
            item.path = Some(path.clone());
            item.size = Some(size);
            item.used = Some(used);
            item.cat = Some(cat);
            self.files.push(item);
            if self.files.len() >= MAX_FILES * 4 {
                self.cap_files();
            }
        }
        if compare {
            self.found.candidates.push(PersonalFile {
                path,
                ident,
                size,
                used,
            });
        }
    }

    fn cap_files(&mut self) {
        self.files.sort_by_key(|i| std::cmp::Reverse(i.size));
        self.files.truncate(MAX_FILES);
    }

    /// The storage of Podman, which only Podman can read.
    #[cfg(unix)]
    pub fn containers(&mut self, storage: &Path, size: u64) {
        let node = self.found.tree.folder(storage);
        let name = std::ffi::OsStr::new("images");
        self.found
            .tree
            .file(node, name, size, Cat::Containers, false);
        *self.found.categories.entry(Cat::Containers).or_default() += size;
    }

    pub fn finish(mut self) -> Found {
        self.cap_files();
        self.found.items.retain(|i| {
            let min = match i.group {
                "safe" | "trash" => 1,
                _ => MIN_UNIT,
            };
            let deletable = matches!(&i.kind, Kind::Tree { roots, .. } if !roots.is_empty());
            deletable && i.size.unwrap_or(0) >= min
        });
        self.found.items.append(&mut self.files);
        self.found.tree = self.found.tree.finish();
        self.found
    }
}

fn tree(whole: bool) -> Kind {
    Kind::Tree {
        roots: Vec::new(),
        whole,
        min_age: None,
    }
}

pub fn unit(group: &'static str, name: String, hint: &'static str, kind: Kind) -> Item {
    Item {
        group,
        name,
        hint,
        path: None,
        size: None,
        used: None,
        kind,
        block: Vec::new(),
        cat: None,
        set: None,
    }
}

/// Files that belong to entry `i`.
fn inside(i: usize, cat: Cat) -> Ctx {
    Ctx {
        unit: Some(i),
        ..foreign(cat)
    }
}

/// Files that are counted but not offered one by one.
fn foreign(cat: Cat) -> Ctx {
    Ctx {
        cat,
        unit: None,
        personal: false,
        duplicates: false,
        builds: false,
        node: 0,
    }
}

/// Whether a program lives here: its files are no personal files. Installers
/// in the downloads are.
fn is_program_folder<'n>(
    dir: &Path,
    names: impl Iterator<Item = std::borrow::Cow<'n, str>>,
) -> bool {
    let downloads = dir.components().any(|c| c.as_os_str() == "Downloads");
    for n in names {
        let n = n.to_lowercase();
        if n.ends_with(".dll")
            || n.ends_with(".so")
            || n.contains(".so.")
            || n == "apprun"
            || (n.ends_with(".exe") && !downloads)
        {
            return true;
        }
    }
    false
}
