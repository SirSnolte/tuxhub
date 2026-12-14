//! The folders of an analyzed drive with their sizes, to look around in, and
//! which of them may be deleted from there.

use super::rules::Places;
use super::scan::Cat;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// Smaller files and folders are only counted in the folder they are in.
const MIN_NODE: u64 = 1 << 20;
const CATS: usize = Cat::ALL.len();
/// Space per category.
pub type Sizes = [u64; CATS];

#[derive(Debug)]
pub struct Node {
    parent: u32,
    pub name: OsString,
    pub sizes: Sizes,
    pub dir: bool,
    /// Holds keys, password databases or wallets.
    pub keys: bool,
    children: Vec<u32>,
}

#[derive(Debug)]
pub struct Tree {
    base: PathBuf,
    /// A parent comes before its children; 0 is the root.
    nodes: Vec<Node>,
}

impl Default for Tree {
    fn default() -> Self {
        Self::new(PathBuf::from("/"))
    }
}

/// What a list or the map shows.
#[derive(Debug, Clone, Copy, Default)]
pub struct Filter {
    pub cat: Option<Cat>,
    pub min: u64,
}

impl Filter {
    pub fn size(&self, sizes: &Sizes) -> u64 {
        match self.cat {
            Some(c) => sizes[c as usize],
            None => sizes.iter().sum(),
        }
    }
}

impl Tree {
    pub fn new(base: PathBuf) -> Self {
        let root = Node {
            parent: 0,
            name: OsString::new(),
            sizes: [0; CATS],
            dir: true,
            keys: false,
            children: Vec::new(),
        };
        Self {
            base,
            nodes: vec![root],
        }
    }

    pub fn add(&mut self, parent: u32, name: &OsStr, dir: bool) -> u32 {
        let Ok(id) = u32::try_from(self.nodes.len()) else {
            return parent;
        };
        self.nodes.push(Node {
            parent,
            name: name.to_os_string(),
            sizes: [0; CATS],
            dir,
            keys: false,
            children: Vec::new(),
        });
        id
    }

    /// Counts a file; larger ones are listed themselves.
    pub fn file(&mut self, folder: u32, name: &OsStr, size: u64, cat: Cat, key: bool) {
        let at = if size >= MIN_NODE {
            self.add(folder, name, false)
        } else {
            folder
        };
        let node = &mut self.nodes[at as usize];
        node.sizes[cat as usize] += size;
        node.keys |= key;
    }

    /// The node of a folder, with all folders above it.
    pub fn folder(&mut self, path: &Path) -> u32 {
        let mut at = 0;
        let inside = path.strip_prefix(&self.base).unwrap_or(path).to_path_buf();
        for part in inside.components() {
            let Component::Normal(name) = part else {
                continue;
            };
            // Only the few folders where a walk starts come through here.
            let found = (1..self.nodes.len())
                .find(|i| self.nodes[*i].parent == at && self.nodes[*i].name == name);
            at = match found {
                Some(i) => i as u32,
                None => self.add(at, name, true),
            };
        }
        at
    }

    /// Sums up the folders and forgets the small ones.
    pub fn finish(self) -> Self {
        let Self { base, mut nodes } = self;
        for i in (1..nodes.len()).rev() {
            let (above, here) = nodes.split_at_mut(i);
            let parent = &mut above[here[0].parent as usize];
            for (sum, size) in parent.sizes.iter_mut().zip(here[0].sizes) {
                *sum += size;
            }
            parent.keys |= here[0].keys;
        }
        let mut place = vec![0_u32; nodes.len()];
        let mut kept: Vec<Node> = Vec::new();
        for (i, mut n) in nodes.into_iter().enumerate() {
            if i > 0 {
                if n.sizes.iter().sum::<u64>() < MIN_NODE {
                    continue;
                }
                n.parent = place[n.parent as usize];
                let id = kept.len() as u32;
                kept[n.parent as usize].children.push(id);
            }
            place[i] = kept.len() as u32;
            kept.push(n);
        }
        kept.shrink_to_fit();
        Self { base, nodes: kept }
    }

    pub fn get(&self, id: u32) -> Option<&Node> {
        self.nodes.get(id as usize)
    }

    pub fn path(&self, id: u32) -> PathBuf {
        let names = self.above(id);
        names.iter().fold(self.base.clone(), |p, i| {
            p.join(&self.nodes[*i as usize].name)
        })
    }

    /// The folders from below the root down to `id`.
    pub fn above(&self, mut id: u32) -> Vec<u32> {
        let mut out = Vec::new();
        while id != 0 {
            out.push(id);
            id = self.nodes[id as usize].parent;
        }
        out.reverse();
        out
    }

    /// What is in a folder, the largest first.
    pub fn children(&self, id: u32, filter: Filter) -> Vec<(u32, u64)> {
        let Some(node) = self.get(id) else {
            return Vec::new();
        };
        let mut list: Vec<(u32, u64)> = (node.children.iter())
            .map(|c| (*c, filter.size(&self.nodes[*c as usize].sizes)))
            .filter(|(_, size)| *size >= filter.min.max(1))
            .collect();
        list.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        list
    }

    /// The first folder with more than one large thing in it: nobody wants
    /// to click through `/`, `home` and the own name.
    pub fn start(&self, filter: Filter) -> u32 {
        let mut at = 0;
        loop {
            let total = filter.size(&self.nodes[at as usize].sizes);
            match self.children(at, filter).first() {
                Some((c, size)) if self.nodes[*c as usize].dir && *size >= total / 100 * 99 => {
                    at = *c;
                }
                _ => return at,
            }
        }
    }

    /// What a category consists of: folders that only hold other things
    /// (`is_shelf`) are opened, the largest first.
    pub fn units(&self, filter: Filter, is_shelf: impl Fn(&Path) -> bool) -> Vec<(u32, u64)> {
        let mut out = Vec::new();
        let mut open = vec![0];
        while let Some(id) = open.pop() {
            for (c, size) in self.children(id, filter) {
                if self.nodes[c as usize].dir && is_shelf(&self.path(c)) {
                    open.push(c);
                } else {
                    out.push((c, size));
                }
            }
        }
        // Hundreds of small ones help nobody.
        let least = filter.size(&self.nodes[0].sizes) / 200;
        out.retain(|(_, size)| *size >= least);
        out.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        out
    }

    /// Whether a file is one of several that make up a virtual machine.
    pub fn is_vm_part(&self, id: u32) -> bool {
        let part = |i: &u32| {
            let n = &self.nodes[*i as usize];
            !n.dir && super::rules::is_vm_part(&n.name.to_string_lossy())
        };
        let Some(node) = self.get(id).filter(|_| part(&id)) else {
            return false;
        };
        let siblings = &self.nodes[node.parent as usize].children;
        siblings.iter().filter(|i| part(i)).count() > 1
    }

    /// The tiles of the map below `id`: opens the largest folder again and
    /// again until there are `count`. What has no tile of its own is in the
    /// tile of its folder.
    pub fn tiles(&self, id: u32, filter: Filter, count: usize) -> Vec<(u32, u64)> {
        let size = |i: u32| self.get(i).map_or(0, |n| filter.size(&n.sizes));
        let mut open = std::collections::BinaryHeap::from([(size(id), id)]);
        let mut done: Vec<(u32, u64)> = Vec::new();
        while let Some((total, i)) = open.pop() {
            let children = self.children(i, filter);
            // The disks of a virtual machine are one tile.
            let machine = children.iter().any(|c| self.is_vm_part(c.0));
            if children.is_empty() || machine || open.len() + done.len() + children.len() > count {
                done.push((i, total));
                continue;
            }
            let rest = total.saturating_sub(children.iter().map(|c| c.1).sum());
            if rest >= filter.min.max(1) {
                done.push((i, rest));
            }
            open.extend(children.into_iter().map(|(c, s)| (s, c)));
        }
        done.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        done
    }

    /// Files and folders whose name holds `text`, the largest first.
    pub fn find(&self, text: &str, filter: Filter, count: usize) -> Vec<(u32, u64)> {
        let text = text.to_lowercase();
        let mut list: Vec<(u32, u64)> = (1..self.nodes.len() as u32)
            .filter(|i| {
                let name = self.nodes[*i as usize].name.to_string_lossy();
                name.to_lowercase().contains(&text)
            })
            .map(|i| (i, filter.size(&self.nodes[i as usize].sizes)))
            .filter(|(_, size)| *size >= filter.min.max(1))
            .collect();
        list.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        list.truncate(count);
        list
    }

    /// The category most of a folder belongs to.
    pub fn main_cat(&self, id: u32) -> Cat {
        let sizes = self.get(id).map_or([0; CATS], |n| n.sizes);
        let most = Cat::ALL.iter().max_by_key(|c| sizes[**c as usize]);
        *most.unwrap_or(&Cat::System)
    }

    /// Takes a deleted file or folder out and returns what it used.
    pub fn remove(&mut self, path: &Path) -> Option<Sizes> {
        let mut at = 0_u32;
        for part in path.strip_prefix(&self.base).ok()?.components() {
            let children = &self.nodes[at as usize].children;
            at = *children
                .iter()
                .find(|c| self.nodes[**c as usize].name == part.as_os_str())?;
        }
        if at == 0 {
            return None;
        }
        let gone = self.nodes[at as usize].sizes;
        let parent = self.nodes[at as usize].parent;
        self.nodes[parent as usize].children.retain(|c| *c != at);
        self.shrink(parent, gone);
        Some(gone)
    }

    /// Takes space from a folder and all above it.
    pub fn shrink(&mut self, mut id: u32, by: Sizes) {
        loop {
            let node = &mut self.nodes[id as usize];
            for (size, gone) in node.sizes.iter_mut().zip(by) {
                *size = size.saturating_sub(gone);
            }
            if id == 0 {
                return;
            }
            id = node.parent;
        }
    }

    /// The node whose space a deleted container image was counted in.
    pub fn containers(&self) -> Option<u32> {
        let only = |i: &u32| {
            let n = &self.nodes[*i as usize];
            !n.dir && n.sizes[Cat::Containers as usize] > 0
        };
        (1..self.nodes.len() as u32).find(only)
    }

    pub fn totals(&self) -> BTreeMap<Cat, u64> {
        let sizes = self.nodes[0].sizes;
        Cat::ALL.iter().map(|c| (*c, sizes[*c as usize])).collect()
    }
}

// ------------------------------------------------------------- What may go

/// Folders in a home that others are in, or that are needed to log in.
const NEEDED: [&str; 27] = [
    ".bash_profile",
    ".bashrc",
    ".cache",
    ".config",
    ".config/autostart",
    ".config/dconf",
    ".config/systemd",
    ".dbus",
    ".local",
    ".local/bin",
    ".local/share",
    ".local/share/applications",
    ".local/state",
    ".pam_environment",
    ".profile",
    ".var",
    ".var/app",
    ".zshrc",
    "AppData",
    "AppData/Local",
    "AppData/Local/Microsoft",
    "AppData/Local/Packages",
    "AppData/LocalLow",
    "AppData/Roaming",
    "AppData/Roaming/Microsoft",
    "NTUSER.DAT",
    "snap",
];
/// Nothing inside these is offered: keys, passwords and the desktop.
const CLOSED: [&str; 12] = [
    ".gnupg",
    ".pki",
    ".ssh",
    ".config/dconf",
    ".config/systemd",
    ".local/share/keyrings",
    ".local/share/kwalletd",
    ".password-store",
    "AppData/Local/Microsoft",
    "AppData/Local/Packages",
    "AppData/Roaming/Microsoft",
    ".local/share/io.github.sirsnolte.tuxhub",
];
/// Their programs keep lists of what is inside.
const MANAGED: [&str; 4] = [
    ".local/share/containers",
    ".local/share/docker",
    ".local/share/flatpak",
    ".local/share/Trash",
];
const SYSTEM: [&str; 20] = [
    "/bin", "/boot", "/dev", "/efi", "/etc", "/lib", "/lib64", "/nix", "/opt", "/ostree", "/proc",
    "/root", "/run", "/sbin", "/snap", "/srv", "/sys", "/sysroot", "/usr", "/var",
];
const SYSTEM_WINDOWS: [&str; 11] = [
    "windows",
    "programdata",
    "program files",
    "program files (x86)",
    "$recycle.bin",
    "system volume information",
    "recovery",
    "$winreagent",
    "perflogs",
    "pagefile.sys",
    "hiberfil.sys",
];

/// Why a file or folder cannot be deleted from the tree: `system`,
/// `managed` (by Steam, Flatpak, Podman …) or `needed`. `user_dirs` are the
/// folders such as "Documents"; `libraries` those of Steam.
pub fn protected(
    path: &Path,
    places: &Places,
    user_dirs: &[PathBuf],
    libraries: &[PathBuf],
) -> Option<&'static str> {
    if path.parent().is_none() || (places.home != path && places.home.starts_with(path)) {
        return Some("system");
    }
    let base = path.strip_prefix(&places.home).is_ok_and(|inside| {
        inside.as_os_str().is_empty() || NEEDED.iter().any(|n| Path::new(n) == inside)
    });
    if base {
        return Some("needed");
    }
    let touches = |p: &Path| p.starts_with(path) || path.starts_with(p);
    // The folder of Steam itself holds saved games next to the library.
    let steam = |l: &PathBuf| {
        let parent = l.parent()?;
        let name = parent.file_name()?.to_string_lossy().to_lowercase();
        name.contains("steam").then(|| touches(parent))
    };
    let store = ["/var/lib/flatpak", "/var/lib/snapd"];
    if libraries
        .iter()
        .any(|l| touches(l) || steam(l) == Some(true))
        || (cfg!(unix) && store.iter().any(|s| path.starts_with(s)))
    {
        return Some("managed");
    }
    if places.own.iter().any(|o| touches(o)) {
        return Some("needed");
    }
    let Ok(inside) = path.strip_prefix(&places.home) else {
        let top = path
            .components()
            .find_map(|c| match c {
                Component::Normal(n) => Some(n.to_string_lossy().to_lowercase()),
                _ => None,
            })
            .unwrap_or_default();
        let system = if cfg!(windows) {
            SYSTEM_WINDOWS.contains(&top.as_str()) || path.components().count() < 3
        } else {
            // Other drives may be mounted in `/var/mnt` or `/run/media`.
            let data = ["/var/mnt", "/run/media"];
            let drive = data
                .iter()
                .any(|d| path.starts_with(d) && path != Path::new(d));
            !drive && SYSTEM.iter().any(|s| path.starts_with(s))
        };
        // Homes of other people are theirs.
        let other = places.home.parent().is_some_and(|h| path.starts_with(h));
        return (system || other).then_some("system");
    };
    if inside.as_os_str().is_empty() || user_dirs.iter().any(|d| d.starts_with(path)) {
        return Some("needed");
    }
    let is = |list: &[&str], test: &dyn Fn(&Path) -> bool| list.iter().any(|l| test(Path::new(l)));
    if is(&MANAGED, &|l| inside.starts_with(l)) {
        return Some("managed");
    }
    let needed = is(&NEEDED, &|l| l.starts_with(inside)) || is(&CLOSED, &|l| inside.starts_with(l));
    let holds = is(&CLOSED, &|l| l.starts_with(inside)) || is(&MANAGED, &|l| l.starts_with(inside));
    if needed || holds || super::rules::is_sensitive(&path.file_name()?.to_string_lossy()) {
        return Some("needed");
    }
    None
}

/// Folders that only hold the things people know, such as `.local/share`.
pub fn is_shelf(
    path: &Path,
    places: &Places,
    user_dirs: &[PathBuf],
    libraries: &[PathBuf],
) -> bool {
    const SHELVES: [&str; 13] = [
        "/home",
        "/media",
        "/mnt",
        "/opt",
        "/run",
        "/run/media",
        "/var",
        "/var/cache",
        "/var/lib",
        "/var/lib/flatpak",
        "/var/lib/flatpak/app",
        "/var/lib/snapd",
        "/var/mnt",
    ];
    let library = |l: &PathBuf| l.starts_with(path) || path == l.join("common");
    if places.home.starts_with(path)
        || libraries.iter().any(library)
        || user_dirs.iter().any(|d| d.starts_with(path))
        || (cfg!(unix) && SHELVES.iter().any(|s| path == Path::new(s)))
    {
        return true;
    }
    path.strip_prefix(&places.home).is_ok_and(|inside| {
        let flatpak = [".local/share/flatpak", ".local/share/flatpak/app"];
        // `.local/share` holds others, `.local/bin` does not.
        let holds = |l: &&str| Path::new(l).starts_with(inside) && Path::new(l) != inside;
        let empty = [".cache", ".config", ".local/share", ".var/app", "vmware"];
        NEEDED.iter().any(holds) || (empty.iter().chain(&flatpak)).any(|l| Path::new(l) == inside)
    })
}

/// "Documents", "Downloads" … in the language of the user.
pub fn user_dirs(home: &Path) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(home.join(".config/user-dirs.dirs")).unwrap_or_default();
    let named = text.lines().filter_map(|l| {
        let value = l.strip_prefix("XDG_")?.split_once('=')?.1.trim_matches('"');
        Some(home.join(value.strip_prefix("$HOME/")?))
    });
    let usual = [
        "Desktop",
        "Documents",
        "Downloads",
        "Music",
        "OneDrive",
        "Pictures",
        "Public",
        "Saved Games",
        "Templates",
        "Videos",
    ];
    named.chain(usual.map(|n| home.join(n))).collect()
}

/// A running program that has something at `path` open.
#[cfg(unix)]
pub fn in_use(path: &Path) -> Option<String> {
    let inside = |link: PathBuf| std::fs::read_link(link).is_ok_and(|t| t.starts_with(path));
    for e in std::fs::read_dir("/proc").ok()?.flatten() {
        let dir = e.path();
        let is_process = e.file_name().to_string_lossy().parse::<u32>().is_ok();
        let files = || {
            std::fs::read_dir(dir.join("fd"))
                .into_iter()
                .flatten()
                .flatten()
        };
        if is_process
            && (inside(dir.join("exe"))
                || inside(dir.join("cwd"))
                || files().any(|f| inside(f.path())))
        {
            let name = std::fs::read_to_string(dir.join("comm")).unwrap_or_default();
            return Some(name.trim().to_string());
        }
    }
    None
}

/// Windows itself refuses to delete files that are open.
#[cfg(windows)]
pub fn in_use(_path: &Path) -> Option<String> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const M: u64 = 1 << 20;

    /// /home/me with a game, a movie and many small files.
    fn tree() -> Tree {
        let mut t = Tree::default();
        let home = t.folder(Path::new("/home/me"));
        let games = t.add(home, OsStr::new("Games"), true);
        t.file(games, OsStr::new("a.pak"), 60 * M, Cat::Games, false);
        t.file(games, OsStr::new("b.pak"), 20 * M, Cat::Games, false);
        let docs = t.add(home, OsStr::new("Docs"), true);
        t.file(docs, OsStr::new("film.mkv"), 30 * M, Cat::Media, false);
        let small = t.add(docs, OsStr::new("small"), true);
        for _ in 0..3 {
            t.file(small, OsStr::new("x"), 1000, Cat::Documents, true);
        }
        t.finish()
    }

    fn names(t: &Tree, list: &[(u32, u64)]) -> Vec<(String, u64)> {
        let name = |i: u32| t.get(i).unwrap().name.to_string_lossy().into_owned();
        list.iter().map(|(i, s)| (name(*i), *s)).collect()
    }

    #[test]
    fn folders_hold_the_sum_of_what_is_inside() {
        let t = tree();
        let all = Filter::default();
        // Straight to the first folder with a choice.
        let home = t.start(all);
        assert_eq!(t.path(home), Path::new("/home/me"));
        assert_eq!(
            names(&t, &t.children(home, all)),
            [("Games".into(), 80 * M), ("Docs".into(), 30 * M + 3000)]
        );
        // Small folders count, but are not listed; the keys in them are known.
        let docs = t.children(home, all)[1].0;
        assert_eq!(t.children(docs, all).len(), 1);
        assert!(t.get(docs).unwrap().keys);
        assert_eq!(t.totals()[&Cat::Documents], 3000);
    }

    #[test]
    fn filters_and_search_find_the_largest_first() {
        let t = tree();
        let media = Filter {
            cat: Some(Cat::Media),
            min: 0,
        };
        assert_eq!(
            names(&t, &t.children(t.start(media), media)),
            [("film.mkv".into(), 30 * M)]
        );
        let big = Filter {
            cat: None,
            min: 50 * M,
        };
        assert_eq!(
            names(&t, &t.find("PAK", big, 9)),
            [("a.pak".into(), 60 * M)]
        );
        assert!(t.find("nothing", big, 9).is_empty());
    }

    /// The tiles of the map add up to the folder they show.
    #[test]
    fn tiles_cover_everything_once() {
        let t = tree();
        let all = Filter::default();
        for count in [1, 2, 3, 100] {
            let tiles = t.tiles(0, all, count);
            assert!(tiles.len() <= count.max(1) + 3, "{count}: {tiles:?}");
            assert_eq!(tiles.iter().map(|x| x.1).sum::<u64>(), 110 * M + 3000);
        }
        assert_eq!(t.tiles(99_999, all, 5), [(99_999, 0)]);
    }

    #[test]
    fn deleted_folders_leave_the_sums() {
        let mut t = tree();
        let gone = t.remove(Path::new("/home/me/Games")).unwrap();
        assert_eq!(gone[Cat::Games as usize], 80 * M);
        assert_eq!(t.totals()[&Cat::Games], 0);
        assert!(t.remove(Path::new("/home/me/Games")).is_none());
        assert!(t.remove(Path::new("/")).is_none());
    }

    #[test]
    fn only_own_data_may_go() {
        let home = PathBuf::from("/home/me");
        let places = Places {
            cache: home.join(".cache"),
            data: home.join(".local/share"),
            own: vec![home.join(".config/tuxhub-systems")],
            home: home.clone(),
        };
        let dirs = [home.join("Dokumente"), home.join("Work/Bilder")];
        let libraries = [
            PathBuf::from("/mnt/Games/Lib/steamapps"),
            home.join(".local/share/Steam/steamapps"),
        ];
        let why = |p: &str| protected(Path::new(p), &places, &dirs, &libraries);
        for free in [
            "/home/me/vmware",
            "/home/me/Dokumente/old",
            "/home/me/.AffinityLinux",
            "/home/me/.config/Claude",
            "/home/me/.local/share/baloo",
            "/home/me/.var/app/org.example.App",
            "/mnt/Games/backup.zip",
            "/run/media/me/stick/film.mkv",
            "/var/mnt/data/film.mkv",
        ] {
            assert_eq!(why(free), None, "{free}");
        }
        for (path, reason) in [
            ("/", "system"),
            ("/home", "system"),
            ("/home/other/film.mkv", "system"),
            ("/usr/lib", "system"),
            ("/var/lib/flatpak/repo", "managed"),
            ("/var/mnt", "system"),
            ("/home/me", "needed"),
            ("/home/me/Dokumente", "needed"),
            ("/home/me/Work", "needed"),
            ("/home/me/.config", "needed"),
            ("/home/me/.config/tuxhub-systems/scripts", "needed"),
            ("/home/me/.local/share", "needed"),
            ("/home/me/.ssh/config", "needed"),
            ("/home/me/.local/share/keyrings/login.keyring", "needed"),
            ("/home/me/passwords.kdbx", "needed"),
            ("/home/me/.local/share/containers/storage", "managed"),
            ("/mnt/Games/Lib", "managed"),
            ("/home/me/.local/share/Steam/userdata", "managed"),
            ("/mnt/Games/Lib/steamapps/common/Doom", "managed"),
        ] {
            assert_eq!(why(path), Some(reason), "{path}");
        }
    }

    /// A category lists what people know, not the folders on the way.
    #[test]
    fn units_skip_the_folders_on_the_way() {
        let home = PathBuf::from("/home/me");
        let places = Places {
            cache: home.join(".cache"),
            data: home.join(".local/share"),
            own: Vec::new(),
            home: home.clone(),
        };
        let libraries = [home.join(".local/share/Steam/steamapps")];
        let mut t = Tree::default();
        for (path, cat) in [
            ("/home/me/vmware/Win/a.vmdk", Cat::Vms),
            ("/home/me/vmware/Win/b.vmdk", Cat::Vms),
            (
                "/home/me/.local/share/Steam/steamapps/common/Doom/d.wad",
                Cat::Games,
            ),
            ("/home/me/Documents/Taxes/a.pdf", Cat::Documents),
            ("/usr/lib/x.so", Cat::System),
        ] {
            let path = Path::new(path);
            let node = t.folder(path.parent().unwrap());
            t.file(node, path.file_name().unwrap(), 2 * M, cat, false);
        }
        let t = t.finish();
        let dirs = [home.join("Documents")];
        let units = |cat| {
            let filter = Filter {
                cat: Some(cat),
                min: 0,
            };
            let list = t.units(filter, |p| is_shelf(p, &places, &dirs, &libraries));
            names(&t, &list)
        };
        assert_eq!(units(Cat::Vms), [("Win".into(), 4 * M)]);
        assert_eq!(units(Cat::Games), [("Doom".into(), 2 * M)]);
        assert_eq!(units(Cat::Documents), [("Taxes".into(), 2 * M)]);
        assert_eq!(units(Cat::System), [("usr".into(), 2 * M)]);
        // Parts of one machine only go together.
        let a = t.find("a.vmdk", Filter::default(), 1)[0].0;
        assert!(t.is_vm_part(a) && !t.is_vm_part(0));
    }

    #[test]
    fn open_files_are_noticed() {
        let dir = std::env::temp_dir().join(format!("tsy-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = std::fs::canonicalize(dir).unwrap();
        assert_eq!(in_use(&dir), None);
        let file = std::fs::File::create(dir.join("disk.vmdk")).unwrap();
        assert!(in_use(&dir).is_some());
        drop(file);
        assert_eq!(in_use(&dir), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
