//! Where a program keeps its files: the program itself, its settings, data
//! and cache. Clients open a folder only if it is in this list.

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

    #[test]
    fn names_match_without_spaces_and_endings() {
        assert_eq!(plain("Google Chrome"), plain("google-chrome"));
        assert_eq!(stem(r"C:\Games\Doom.EXE"), "Doom");
        assert_eq!(stem("/opt/x/prog"), "prog");
        assert_eq!(stem("ä"), "ä");
        assert!(open(Path::new("relative")).is_err());
    }
}
