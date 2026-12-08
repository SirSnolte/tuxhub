//! Where a program keeps its files: the program itself, its settings, data
//! and cache. Clients open a folder only if it is in this list.

use crate::collect::procs::{self, Proc};
use crate::paths;
use crate::programs::Detection;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Folder {
    /// `program`, `settings`, `data` or `cache`.
    pub kind: &'static str,
    pub path: PathBuf,
}

/// Folders every program shares say nothing about a single one.
#[cfg(unix)]
const SHARED: [&str; 9] = [
    "/usr/bin",
    "/usr/sbin",
    "/usr/local/bin",
    "/usr/libexec",
    "/usr/lib64",
    "/usr/lib",
    "/bin",
    "/sbin",
    "/app/bin",
];

/// The existing folders of a program. `exes` are files of its processes.
pub fn of(name: &str, rule: Option<&Detection>, exes: &[String]) -> Vec<Folder> {
    let mut out: Vec<Folder> = Vec::new();
    let mut add = |kind, path: PathBuf| {
        if path.is_absolute() && path.is_dir() && !out.iter().any(|f| f.path == path) {
            out.push(Folder { kind, path });
        }
    };
    #[cfg(unix)]
    if let Some(Detection::Flatpak(id)) = rule {
        for base in paths::data_home()
            .into_iter()
            .chain([PathBuf::from("/var/lib")])
        {
            add("program", base.join("flatpak/app").join(id));
        }
        if let Ok(home) = paths::home() {
            let own = home.join(".var/app").join(id);
            add("data", own.clone());
            add("settings", own.join("config"));
            add("cache", own.join("cache"));
        }
        return out;
    }
    let mut names = vec![plain(name)];
    let rule = match rule {
        Some(Detection::Exe(p)) => Some(p),
        Some(Detection::ExeName(n) | Detection::Name { name: n, .. }) => {
            names.push(plain(&stem(n)));
            None
        }
        _ => None,
    };
    for exe in rule.into_iter().chain(exes) {
        names.push(plain(&stem(exe)));
        let Some(dir) = Path::new(exe).parent() else {
            continue;
        };
        #[cfg(unix)]
        if SHARED.iter().any(|s| dir == Path::new(s)) {
            continue;
        }
        add("program", dir.to_path_buf());
    }
    names.retain(|n| n.len() > 1);
    let cache = if cfg!(windows) {
        None
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(paths::home().ok()?.join(".cache")))
    };
    for (kind, base) in [
        ("settings", paths::config_home().ok()),
        ("data", paths::data_home().ok()),
        ("cache", cache),
    ] {
        for e in base
            .and_then(|b| std::fs::read_dir(b).ok())
            .into_iter()
            .flatten()
            .flatten()
        {
            if names.contains(&plain(&e.file_name().to_string_lossy())) {
                add(kind, e.path());
            }
        }
    }
    out
}

/// File name without folder and `.exe`, for paths of both systems.
fn stem(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let end = file.len().saturating_sub(4);
    match file.get(end..) {
        Some(e) if e.eq_ignore_ascii_case(".exe") => file[..end].to_string(),
        _ => file.to_string(),
    }
}

/// "Google Chrome" and "google-chrome" are the same name.
fn plain(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Where a program is installed: its program file, or its folder for
/// Flatpaks and Steam games. `running` are its processes.
pub fn location(rule: Option<&Detection>, running: &[&Proc]) -> Option<PathBuf> {
    #[cfg(unix)]
    match rule {
        Some(Detection::Flatpak(id)) => {
            let user = paths::data_home().ok();
            let bases = user.into_iter().chain([PathBuf::from("/var/lib")]);
            let mut dirs = bases.map(|b| b.join("flatpak/app").join(id));
            return dirs.find(|d| d.is_dir());
        }
        Some(Detection::Steam(id)) => return steam_game(&paths::home().ok()?, id),
        // A Windows program under Wine; `Z:` is the whole file system.
        Some(Detection::Name { args: Some(a), .. }) if a.starts_with("Z:\\") => {
            return Some(PathBuf::from(a[2..].replace('\\', "/"))).filter(|p| p.exists());
        }
        _ => {}
    }
    // A start script runs in a shell: then the program file that most of
    // its processes have.
    let files = || {
        let files = running.iter().filter_map(|p| p.exe.as_ref());
        files.filter(|f| !crate::active::is_runner(f))
    };
    let direct = running
        .iter()
        .filter(|p| rule.is_some_and(|r| procs::matches(r, p)))
        .filter_map(|p| p.exe.as_ref())
        .find(|f| !crate::active::is_runner(f));
    let process = direct
        .or_else(|| files().max_by_key(|f| files().filter(|g| g == f).count()))
        .cloned();
    let file = match rule {
        Some(Detection::Exe(p)) => Some(p.clone()),
        Some(Detection::ExeName(n)) => process.or_else(|| {
            let found = crate::collect::apps::find_in_path(n)?;
            let found = std::fs::canonicalize(&found).unwrap_or(found);
            found.to_str().map(str::to_string)
        }),
        _ => process,
    };
    file.map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.exists())
}

/// The folder of an installed Steam game.
#[cfg(unix)]
fn steam_game(home: &Path, id: &str) -> Option<PathBuf> {
    use crate::cleanup::rules::acf;
    let roots = [
        ".local/share/Steam",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    ];
    let lists = roots.iter().filter_map(|r| {
        std::fs::read_to_string(home.join(r).join("steamapps/libraryfolders.vdf")).ok()
    });
    let libraries: Vec<PathBuf> = lists
        .flat_map(|text| {
            let paths = text.lines().filter_map(|l| acf(l, "path"));
            paths.map(PathBuf::from).collect::<Vec<_>>()
        })
        .collect();
    libraries.iter().find_map(|l| {
        let apps = l.join("steamapps");
        let text = std::fs::read_to_string(apps.join(format!("appmanifest_{id}.acf"))).ok()?;
        let dir = apps.join("common").join(acf(&text, "installdir")?);
        dir.is_dir().then_some(dir)
    })
}

/// Shows a program file in its folder, or opens a folder.
pub fn show(path: &Path) -> Result<(), String> {
    if path.is_dir() {
        return open(path);
    }
    if !path.is_absolute() || !path.exists() {
        return Err("this file no longer exists".into());
    }
    if std::env::var_os("TUXHUB_SYSTEMS_TEST_HELPER").is_none() {
        crate::platform::show_file(path);
    }
    Ok(())
}

/// Shows a folder in the file manager.
pub fn open(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !path.is_dir() {
        return Err("this folder no longer exists".into());
    }
    // Tests do not open windows.
    if std::env::var_os("TUXHUB_SYSTEMS_TEST_HELPER").is_none() {
        let text = path.to_str().ok_or("this folder cannot be opened")?;
        crate::platform::open_link(text.strip_prefix(r"\\?\").unwrap_or(text));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn finds_where_a_program_is_installed() {
        let at = |rule: Detection| location(Some(&rule), &[]);
        assert_eq!(
            at(Detection::Exe("/usr/bin/env".into())),
            Some("/usr/bin/env".into())
        );
        assert_eq!(at(Detection::Exe("/nowhere/x".into())), None);
        // Started by a script: the shell is not the program.
        let proc = |name: &str, exe: &str| Proc {
            name: name.into(),
            exe: Some(exe.into()),
            ..Proc::default()
        };
        let list = [
            proc("app", "/usr/bin/bash"),
            proc("x", "/usr/bin/cat"),
            proc("y", "/usr/bin/env"),
            proc("y", "/usr/bin/true"),
            proc("y", "/usr/bin/true"),
        ];
        let rule = Detection::ExeName("app".into());
        assert_eq!(
            location(Some(&rule), &list.iter().collect::<Vec<_>>()),
            Some("/usr/bin/true".into())
        );
        let wine = |a: &str| Detection::Name {
            name: "x".into(),
            args: Some(a.into()),
        };
        assert_eq!(at(wine(r"Z:\usr\bin\env")), Some("/usr/bin/env".into()));

        let home = std::env::temp_dir().join(format!("tsy-steam-{}", std::process::id()));
        let (apps, library) = (
            home.join(".local/share/Steam/steamapps"),
            home.join("My Games"),
        );
        let game = library.join("steamapps/common/Half Life");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(&game).unwrap();
        let list = format!("\"0\"\n{{\n\t\"path\"\t\t\"{}\"\n}}", library.display());
        std::fs::write(apps.join("libraryfolders.vdf"), list).unwrap();
        let manifest = library.join("steamapps/appmanifest_70.acf");
        std::fs::write(manifest, "\t\"installdir\"\t\t\"Half Life\"\n").unwrap();
        assert_eq!(steam_game(&home, "70"), Some(game));
        assert_eq!(steam_game(&home, "71"), None);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn names_match_without_spaces_and_endings() {
        assert_eq!(plain("Google Chrome"), plain("google-chrome"));
        assert_eq!(stem(r"C:\Games\Doom.EXE"), "Doom");
        assert_eq!(stem("/opt/x/prog"), "prog");
        assert_eq!(stem("ä"), "ä");
        assert!(open(Path::new("relative")).is_err());
    }
}
