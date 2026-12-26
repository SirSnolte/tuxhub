//! Path placeholders of the `paths` method and the rules for touching files.
//!
//! | Placeholder | Linux                 | Windows          |
//! |-------------|-----------------------|------------------|
//! | `{config}`  | `$XDG_CONFIG_HOME`    | `%APPDATA%`      |
//! | `{data}`    | `$XDG_DATA_HOME`      | `%LOCALAPPDATA%` |
//! | `{home}`    | `$HOME`               | `%USERPROFILE%`  |
//! | `{flatpak}` | `~/.var/app/<id>`     | –                |
//!
//! A path is a placeholder followed by plain components. Files are read and
//! written only below the root of their placeholder, and never through a
//! symbolic link: restoring writes nowhere else.

use super::{BackupError, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Root {
    Config,
    Data,
    Home,
    Flatpak,
    /// tuxhub's own configuration folder; for the hub's files only, never in
    /// the registry.
    Hub,
}

impl Root {
    /// The placeholder and the folder name inside a backup group.
    pub fn name(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Data => "data",
            Self::Home => "home",
            Self::Flatpak => "flatpak",
            Self::Hub => "hub",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        [
            Self::Config,
            Self::Data,
            Self::Home,
            Self::Flatpak,
            Self::Hub,
        ]
        .into_iter()
        .find(|r| r.name() == s)
    }
}

/// A checked path: a root and plain components below it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RootPath {
    pub root: Root,
    /// `/`-separated, may be empty (the root itself).
    pub rel: String,
}

impl RootPath {
    /// Parses `{root}/a/b`.
    pub fn parse(pattern: &str) -> Option<Self> {
        let rest = pattern.strip_prefix('{')?;
        let (name, rest) = rest.split_once('}')?;
        let root = Root::from_name(name).filter(|r| *r != Root::Hub)?;
        let rel = match rest {
            "" => "",
            r => r.strip_prefix('/')?,
        };
        let rel = rel.trim_end_matches('/');
        safe_rel(rel).then(|| Self {
            root,
            rel: rel.to_string(),
        })
    }

    /// The folder inside a backup group: `<root>/<rel>`.
    pub fn archive_dir(&self) -> String {
        if self.rel.is_empty() {
            self.root.name().to_string()
        } else {
            format!("{}/{}", self.root.name(), self.rel)
        }
    }
}

/// Plain relative components: no `..`, `.`, empty parts, backslashes or
/// drive letters. Empty is the root itself.
pub fn safe_rel(rel: &str) -> bool {
    rel.is_empty()
        || (rel.len() <= 1024
            && !rel.contains('\\')
            && !rel.contains('\0')
            && rel
                .split('/')
                .all(|c| !c.is_empty() && c != "." && c != ".." && !c.contains(':')))
}

/// The roots of this user, from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    pub config: PathBuf,
    pub data: PathBuf,
    pub home: PathBuf,
    /// `~/.var/app`; Linux only.
    pub flatpak: Option<PathBuf>,
    /// tuxhub's configuration folder.
    pub hub: Option<PathBuf>,
}

impl Roots {
    /// The roots of the running system. `None` without a home folder.
    pub fn from_env() -> Option<Self> {
        let abs = |v: &str| {
            std::env::var_os(v)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        if cfg!(windows) {
            Some(Self {
                config: abs("APPDATA")?,
                data: abs("LOCALAPPDATA")?,
                home: abs("USERPROFILE")?,
                flatpak: None,
                hub: None,
            })
        } else {
            let home = abs("HOME")?;
            Some(Self {
                config: abs("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
                data: abs("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")),
                flatpak: Some(home.join(".var/app")),
                hub: None,
                home,
            })
        }
    }

    /// The folder a root stands for. `{flatpak}` needs the Flatpak id.
    pub fn base(&self, root: Root, flatpak_id: Option<&str>) -> Option<PathBuf> {
        match root {
            Root::Config => Some(self.config.clone()),
            Root::Data => Some(self.data.clone()),
            Root::Home => Some(self.home.clone()),
            Root::Flatpak => {
                let id = flatpak_id.filter(|id| super::format::valid_package(id))?;
                Some(self.flatpak.as_ref()?.join(id))
            }
            Root::Hub => self.hub.clone(),
        }
    }

    /// The absolute path of `p`.
    pub fn resolve(&self, p: &RootPath, flatpak_id: Option<&str>) -> Option<PathBuf> {
        let mut out = self.base(p.root, flatpak_id)?;
        for c in p.rel.split('/').filter(|c| !c.is_empty()) {
            out.push(c);
        }
        Some(out)
    }
}

/// Simple glob of one path component: `*` matches any run of characters.
fn glob(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((head, tail)) => {
            let Some(rest) = name.strip_prefix(head) else {
                return false;
            };
            // Try every split of the remainder against the rest of the pattern.
            (0..=rest.len())
                .filter(|&i| rest.is_char_boundary(i))
                .any(|i| glob(tail, &rest[i..]))
        }
    }
}

/// Whether `rel` (below a group path) is left out by one of `excludes`,
/// each a relative path whose components may contain `*`. An exclude also
/// leaves out everything below it.
pub fn excluded(rel: &str, excludes: &[String]) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    excludes.iter().any(|ex| {
        let pat: Vec<&str> = ex.trim_matches('/').split('/').collect();
        pat.len() <= parts.len() && pat.iter().zip(&parts).all(|(p, n)| glob(p, n))
    })
}

/// A regular file found below a group path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Below the group path, `/`-separated.
    pub rel: String,
    pub path: PathBuf,
    pub bytes: u64,
}

/// Every regular file below `start` that is not excluded. `prefix` is the
/// path of `start` below its root; excludes are matched against
/// `prefix/<file>`. Symbolic links are skipped, never followed. A missing
/// `start` is an empty list.
pub fn walk(start: &Path, prefix: &str, excludes: &[String]) -> Result<Vec<Found>> {
    let full = |rel: &str| {
        if prefix.is_empty() {
            rel.to_string()
        } else {
            format!("{prefix}/{rel}")
        }
    };
    let mut out = vec![];
    let meta = match std::fs::symlink_metadata(start) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(BackupError::io(e)),
    };
    if meta.is_file() {
        let name = start
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| BackupError::new("backup.io", "a file name is not UTF-8"))?;
        out.push(Found {
            rel: name.to_string(),
            path: start.to_path_buf(),
            bytes: meta.len(),
        });
        return Ok(out);
    }
    if !meta.is_dir() {
        return Ok(out);
    }
    let mut stack = vec![(start.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            // A folder the user cannot read is left out, like a cache.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => continue,
            Err(e) => return Err(BackupError::io(e)),
        };
        for entry in entries {
            let entry = entry.map_err(BackupError::io)?;
            // Names that are not UTF-8 cannot be stored portably.
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if excluded(&full(&rel), excludes) {
                continue;
            }
            let ty = entry.file_type().map_err(BackupError::io)?;
            if ty.is_dir() {
                stack.push((entry.path(), rel));
            } else if ty.is_file() {
                let bytes = entry.metadata().map_err(BackupError::io)?.len();
                out.push(Found {
                    rel,
                    path: entry.path(),
                    bytes,
                });
            }
        }
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

/// Writes `data` to `base/rel` atomically (temporary file, then rename).
/// Refuses when any existing part of the way below `base` is a symbolic
/// link or not a folder, so nothing is written outside `base`.
pub fn write_below(base: &Path, rel: &str, src: &Path) -> Result<()> {
    write(base, rel, src, true)
}

/// Like [`write_below`], but the file is never executable.
pub fn write_data_below(base: &Path, rel: &str, src: &Path) -> Result<()> {
    write(base, rel, src, false)
}

/// The path through which the system reaches an open file or folder itself,
/// whatever its name points to by now.
#[cfg(target_os = "linux")]
fn by_handle(f: &std::fs::File) -> PathBuf {
    use std::os::fd::AsRawFd;
    format!("/proc/self/fd/{}", f.as_raw_fd()).into()
}

/// Opens `path` and makes sure that this very file was reached without a
/// symbolic link. Checking the name before is not enough: a sandboxed app
/// owns its folder and can put a link there in between.
fn open_exact(path: &Path) -> Result<std::fs::File> {
    let f = std::fs::File::open(path).map_err(BackupError::io)?;
    #[cfg(target_os = "linux")]
    if std::fs::read_link(by_handle(&f)).map_err(BackupError::io)? != path {
        return Err(BackupError::new(
            "backup.unsafe-path",
            format!("{} is or was a link", path.display()),
        ));
    }
    Ok(f)
}

/// Copies the regular file `rel` below `base` to the new file `target`.
pub fn copy_from(base: &Path, rel: &str, target: &Path) -> Result<()> {
    let base = std::fs::canonicalize(base).map_err(BackupError::io)?;
    let mut from = open_exact(&base.join(rel))?;
    let meta = from.metadata().map_err(BackupError::io)?;
    if !meta.is_file() {
        return Err(BackupError::new(
            "backup.unsafe-path",
            format!("{rel} is not a regular file"),
        ));
    }
    let mut to = std::fs::File::create_new(target).map_err(BackupError::io)?;
    std::io::copy(&mut from, &mut to).map_err(BackupError::io)?;
    to.set_permissions(meta.permissions())
        .map_err(BackupError::io)
}

/// The folder `dirs` below `base`, created where missing. On Linux the
/// returned path belongs to the open folder in the second value, so nobody
/// can put another one in its place while that is open.
fn enter(base: &Path, dirs: &[&str]) -> Result<(PathBuf, Option<std::fs::File>)> {
    let step = |dir: &Path| match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(BackupError::new(
            "backup.unsafe-path",
            format!("{} is not a folder", dir.display()),
        )),
        Err(_) => std::fs::create_dir(dir).map_err(BackupError::io),
    };
    #[cfg(target_os = "linux")]
    {
        let mut real = std::fs::canonicalize(base).map_err(BackupError::io)?;
        let mut dir = open_exact(&real)?;
        for d in dirs {
            step(&by_handle(&dir).join(d)).map_err(|mut e| {
                if e.code == "backup.unsafe-path" {
                    e.message = format!("{} is not a folder", real.join(d).display());
                }
                e
            })?;
            real.push(d);
            dir = open_exact(&real)?;
        }
        Ok((by_handle(&dir), Some(dir)))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut dir = base.to_path_buf();
        for d in dirs {
            dir.push(d);
            step(&dir)?;
        }
        Ok((dir, None))
    }
}

fn write(base: &Path, rel: &str, src: &Path, executable: bool) -> Result<()> {
    if rel.is_empty() || !safe_rel(rel) {
        return Err(BackupError::new("backup.unsafe-path", "unsafe path"));
    }
    let parts: Vec<&str> = rel.split('/').collect();
    let (name, dirs) = parts.split_last().expect("not empty");
    if std::fs::symlink_metadata(base).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(BackupError::new(
            "backup.unsafe-path",
            "the target folder is a link",
        ));
    }
    std::fs::create_dir_all(base).map_err(BackupError::io)?;
    let (dir, _open) = enter(base, dirs)?;
    let target = dir.join(name);
    if std::fs::symlink_metadata(&target).is_ok_and(|m| !m.is_file()) {
        return Err(BackupError::new(
            "backup.unsafe-path",
            format!("{} is not a regular file", base.join(rel).display()),
        ));
    }
    let tmp = dir.join(format!(".{name}.tuxhub-restore"));
    let _ = std::fs::remove_file(&tmp);
    let mut from = std::fs::File::open(src).map_err(BackupError::io)?;
    // Only a new file: a link that appeared here is not followed.
    let mut to = std::fs::File::create_new(&tmp).map_err(BackupError::io)?;
    // A file that is there keeps its permissions; a new one has the
    // source's (as it was backed up).
    let old = std::fs::symlink_metadata(&target)
        .ok()
        .filter(|m| m.is_file());
    let mode = match old {
        Some(m) => m,
        None => from.metadata().map_err(BackupError::io)?,
    }
    .permissions();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        let mask = if executable { 0o777 } else { 0o666 };
        std::fs::Permissions::from_mode(mode.mode() & mask)
    };
    #[cfg(not(unix))]
    let _ = executable;
    std::io::copy(&mut from, &mut to).map_err(BackupError::io)?;
    to.set_permissions(mode).map_err(BackupError::io)?;
    drop(to);
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        BackupError::io(e)
    })
}

/// Whether `path` lies below `base` without passing a symbolic link (for
/// folders the user adds by hand).
pub fn inside_without_links(base: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(base) else {
        return false;
    };
    let mut cur = base.to_path_buf();
    for c in rel.components() {
        let std::path::Component::Normal(c) = c else {
            return false;
        };
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if !m.file_type().is_symlink() => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::backup::archive::tests::temp;

    fn roots(dir: &Path) -> Roots {
        Roots {
            config: dir.join("cfg"),
            data: dir.join("dat"),
            home: dir.join("home"),
            flatpak: Some(dir.join("home/.var/app")),
            hub: Some(dir.join("cfg/tuxhub")),
        }
    }

    #[test]
    fn placeholders_parse_and_resolve() {
        let r = roots(Path::new("/h"));
        let p = RootPath::parse("{config}/MangoHud").unwrap();
        assert_eq!(p.archive_dir(), "config/MangoHud");
        assert_eq!(r.resolve(&p, None).unwrap(), Path::new("/h/cfg/MangoHud"));
        let p = RootPath::parse("{flatpak}/config").unwrap();
        assert_eq!(
            r.resolve(&p, Some("com.core447.StreamController")).unwrap(),
            Path::new("/h/home/.var/app/com.core447.StreamController/config")
        );
        // `{flatpak}` without an id, or on Windows, has no folder.
        assert!(r.resolve(&p, None).is_none());
        let win = Roots {
            flatpak: None,
            ..r.clone()
        };
        assert!(win.resolve(&p, Some("a.b")).is_none());
        assert_eq!(RootPath::parse("{home}").unwrap().archive_dir(), "home");
    }

    #[test]
    fn patterns_that_leave_their_root_are_refused() {
        for p in [
            "{config}/../x",
            "{config}/a/../../x",
            "/etc/passwd",
            "{config}x",
            "{nope}/a",
            "{config}/a\\..\\b",
            "{config}/C:/x",
            "{hub}/hub.json",
            "{config}//a",
            "config/a",
            "{flatpak}/./a",
        ] {
            assert!(RootPath::parse(p).is_none(), "{p}");
        }
        // A Flatpak id that is not a plain name has no folder.
        let r = roots(Path::new("/h"));
        let p = RootPath::parse("{flatpak}/data").unwrap();
        assert!(r.resolve(&p, Some("../../etc")).is_none());
    }

    #[test]
    fn excludes_match_components_and_everything_below() {
        let ex = vec![
            "cache".to_string(),
            "data/*/steamapps".into(),
            "*.log".into(),
        ];
        assert!(excluded("cache", &ex));
        assert!(excluded("cache/x/y", &ex));
        assert!(excluded("data/Steam/steamapps/common/x", &ex));
        assert!(excluded("debug.log", &ex));
        assert!(!excluded("config/cache", &ex));
        assert!(!excluded("data/Steam/userdata", &ex));
        assert!(!excluded("log", &ex));
        assert!(glob("a*b*c", "aXXbYc"));
        assert!(!glob("a*b", "ab_"));
    }

    #[cfg(unix)]
    #[test]
    fn walk_skips_links_and_excludes() {
        let dir = temp("walk");
        let start = dir.join("app");
        std::fs::create_dir_all(start.join("cache")).unwrap();
        std::fs::create_dir_all(start.join("sub")).unwrap();
        std::fs::write(start.join("a.json"), b"1").unwrap();
        std::fs::write(start.join("sub/b.json"), b"22").unwrap();
        std::fs::write(start.join("cache/c"), b"3").unwrap();
        std::os::unix::fs::symlink("/etc", start.join("etc-link")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", start.join("file-link")).unwrap();
        let found = walk(&start, "", &["cache".into()]).unwrap();
        let rels: Vec<_> = found.iter().map(|f| (f.rel.as_str(), f.bytes)).collect();
        assert_eq!(rels, [("a.json", 1), ("sub/b.json", 2)]);
        assert!(walk(&dir.join("missing"), "", &[]).unwrap().is_empty());
        // Excludes count from the root: `app/cache` with the prefix `app`.
        let found = walk(&start, "app", &["app/sub".into()]).unwrap();
        assert!(found.iter().all(|f| !f.rel.starts_with("sub")));
        assert!(found.iter().any(|f| f.rel == "cache/c"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_below_never_follows_links() {
        let dir = temp("writebelow");
        let base = dir.join("base");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let src = dir.join("src");
        std::fs::write(&src, b"new").unwrap();

        write_below(&base, "a/b/c.json", &src).unwrap();
        assert_eq!(std::fs::read(base.join("a/b/c.json")).unwrap(), b"new");

        // A folder on the way is a link to elsewhere.
        std::os::unix::fs::symlink(&outside, base.join("evil")).unwrap();
        assert_eq!(
            write_below(&base, "evil/x", &src).unwrap_err().code,
            "backup.unsafe-path"
        );
        // The file itself is a link.
        std::os::unix::fs::symlink(outside.join("t"), base.join("lnk")).unwrap();
        assert_eq!(
            write_below(&base, "lnk", &src).unwrap_err().code,
            "backup.unsafe-path"
        );
        // The base itself is a link.
        let linked_base = dir.join("linked");
        std::os::unix::fs::symlink(&outside, &linked_base).unwrap();
        assert!(write_below(&linked_base, "x", &src).is_err());
        assert!(
            std::fs::read_dir(&outside).unwrap().next().is_none(),
            "wrote outside"
        );
        for bad in ["../x", "/abs", "", "a/../../x"] {
            assert!(write_below(&base, bad, &src).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An existing file keeps its permissions; a new one takes the
    /// source's.
    #[cfg(unix)]
    #[test]
    fn write_below_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("perm");
        let base = dir.join("base");
        std::fs::create_dir_all(&base).unwrap();
        let src = dir.join("src");
        std::fs::write(&src, b"x").unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_below(&base, "new.sh", &src).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&base.join("new.sh")), 0o755);
        let old = base.join("old.conf");
        std::fs::write(&old, b"old").unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_below(&base, "old.conf", &src).unwrap();
        assert_eq!(mode(&old), 0o640);
        assert_eq!(std::fs::read(&old).unwrap(), b"x");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What a sandboxed app may do between the check and the copy: any part
    /// of the way is a link by then.
    #[cfg(target_os = "linux")]
    #[test]
    fn links_on_the_way_are_noticed_when_opening() {
        let dir = temp("swap");
        let (base, out) = (dir.join("base"), dir.join("out"));
        std::fs::create_dir_all(base.join("real")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(base.join("real/f"), b"mine").unwrap();
        std::fs::write(out.join("f"), b"secret").unwrap();
        std::os::unix::fs::symlink(&out, base.join("dir")).unwrap();
        std::os::unix::fs::symlink(out.join("f"), base.join("file")).unwrap();
        let target = dir.join("copy");
        for rel in ["dir/f", "file"] {
            let e = copy_from(&base, rel, &target).unwrap_err();
            assert_eq!(e.code, "backup.unsafe-path", "{rel}");
            assert!(!target.exists());
        }
        copy_from(&base, "real/f", &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"mine");

        // The folder is swapped after it was entered: the write stays in it.
        let (path, _open) = enter(&base, &["real"]).unwrap();
        std::fs::rename(base.join("real"), base.join("old")).unwrap();
        std::os::unix::fs::symlink(&out, base.join("real")).unwrap();
        std::fs::write(path.join("f"), b"new").unwrap();
        assert_eq!(std::fs::read(out.join("f")).unwrap(), b"secret");
        assert_eq!(std::fs::read(base.join("old/f")).unwrap(), b"new");

        // A home folder behind a link of the system is fine.
        std::os::unix::fs::symlink(&dir, dir.join("home")).unwrap();
        write_below(&dir.join("home/base"), "a/b", &target).unwrap();
        assert_eq!(std::fs::read(base.join("a/b")).unwrap(), b"mine");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn added_folders_must_stay_below_home_without_links() {
        let dir = temp("inside");
        let home = dir.join("home");
        std::fs::create_dir_all(home.join("Games/saves")).unwrap();
        std::os::unix::fs::symlink("/etc", home.join("etc")).unwrap();
        assert!(inside_without_links(&home, &home.join("Games/saves")));
        assert!(!inside_without_links(&home, &home.join("etc")));
        assert!(!inside_without_links(&home, Path::new("/etc")));
        assert!(!inside_without_links(&home, &home.join("missing")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
