//! What can be cleaned up: a fixed list of known folders.
//!
//! A folder named "cache" is not harmless by itself: Spotify keeps offline
//! music there and other apps their downloaded models. Only the entries with
//! the group `safe` are part of the one-click cleanup; every other cache is
//! listed on its own and never preselected.

use crate::paths;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Base folders, without links in their paths.
#[derive(Debug, Clone)]
pub struct Places {
    pub home: PathBuf,
    /// `~/.cache`; on Windows the folder for local app data.
    pub cache: PathBuf,
    pub data: PathBuf,
    /// Folders of Systems and tuxhub, never offered.
    pub own: Vec<PathBuf>,
}

impl Places {
    pub fn current() -> std::io::Result<Self> {
        let real = |p: PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
        let home = real(paths::home()?);
        let data = real(paths::data_home()?);
        let cache = if cfg!(windows) {
            data.clone()
        } else {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map_or_else(|| home.join(".cache"), real)
        };
        let config = real(paths::config_home()?);
        let own = [&config, &data, &cache]
            .iter()
            .flat_map(|b| ["tuxhub", paths::APP_DIR].map(|n| b.join(n)))
            .collect();
        Ok(Self {
            home,
            cache,
            data,
            own,
        })
    }
}

/// Known folders that belong together as one entry.
#[derive(Debug)]
pub struct Rule {
    pub group: &'static str,
    pub name: String,
    /// What deleting it means, as a key of the interface texts.
    pub hint: &'static str,
    /// Only what is inside is deleted.
    pub roots: Vec<PathBuf>,
    pub min_age: Option<Duration>,
    /// Programs (names or Flatpak ids) that must be closed first. `tool:`
    /// also finds scripts such as `npm install` and `python -m pip`.
    pub block: Vec<String>,
}

fn rule(group: &'static str, name: &str, hint: &'static str, roots: Vec<PathBuf>) -> Rule {
    Rule {
        group,
        name: name.into(),
        hint,
        roots,
        min_age: None,
        block: Vec::new(),
    }
}

fn subfolders(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

/// The page and code caches of every profile, never the profiles themselves.
fn browser(name: &str, base: &Path, folders: [&str; 2], block: &[&str]) -> Rule {
    let roots = subfolders(base)
        .iter()
        .flat_map(|p| folders.map(|f| p.join(f)))
        .filter(|p| p.is_dir())
        .collect();
    Rule {
        block: block.iter().map(|b| b.to_string()).collect(),
        ..rule("safe", name, "browser", roots)
    }
}

const CHROMIUM: [&str; 2] = ["Cache", "Code Cache"];
const FIREFOX: [&str; 2] = ["cache2", "startupCache"];

#[cfg(unix)]
pub fn rules(p: &Places, mount: &Path) -> Vec<Rule> {
    // Name, folder below the cache folder, process, Flatpak id.
    const BROWSERS: [(&str, &str, &str, &str); 5] = [
        (
            "Google Chrome",
            "google-chrome",
            "chrome",
            "com.google.Chrome",
        ),
        ("Chromium", "chromium", "chromium", "org.chromium.Chromium"),
        (
            "Brave",
            "BraveSoftware/Brave-Browser",
            "brave",
            "com.brave.Browser",
        ),
        (
            "Microsoft Edge",
            "microsoft-edge",
            "msedge",
            "com.microsoft.Edge",
        ),
        (
            "Firefox",
            "mozilla/firefox",
            "firefox",
            "org.mozilla.firefox",
        ),
    ];
    let mut out = Vec::new();
    for (name, folder, process, flatpak) in BROWSERS {
        let folders = if name == "Firefox" { FIREFOX } else { CHROMIUM };
        out.push(browser(name, &p.cache.join(folder), folders, &[process]));
        let sandbox = p.home.join(".var/app").join(flatpak).join("cache");
        out.push(browser(name, &sandbox.join(folder), folders, &[flatpak]));
    }
    out.push(rule(
        "safe",
        "Thumbnails",
        "thumbnails",
        vec![p.cache.join("thumbnails")],
    ));
    let mut pip = rule("safe", "pip", "downloads", vec![p.cache.join("pip")]);
    pip.block = vec!["tool:pip".into()];
    out.push(pip);
    let mut npm = rule(
        "safe",
        "npm",
        "downloads",
        vec![p.home.join(".npm/_cacache")],
    );
    npm.block = vec!["tool:npm".into()];
    out.push(npm);
    let shaders = ["mesa_shader_cache", "mesa_shader_cache_db", "nvidia"];
    let shaders = shaders.map(|s| p.cache.join(s)).to_vec();
    out.push(rule("shaders", "Graphics driver", "shaders", shaders));
    let mut gradle = rule(
        "builds",
        "Gradle",
        "downloads",
        vec![p.home.join(".gradle/caches")],
    );
    gradle.block = vec!["java".into()];
    out.push(gradle);
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let trash = [
        p.data.join("Trash"),
        mount.join(format!(".Trash-{uid}")),
        mount.join(format!(".Trash/{uid}")),
    ];
    let trash = trash
        .iter()
        .flat_map(|t| ["files", "info", "expunged"].map(|f| t.join(f)))
        .collect();
    out.push(rule("trash", "Trash", "trash", trash));
    out
}

#[cfg(windows)]
pub fn rules(p: &Places, _mount: &Path) -> Vec<Rule> {
    let l = &p.data;
    let chromium = |name, folder: &str, process| {
        browser(
            name,
            &l.join(folder).join("User Data"),
            CHROMIUM,
            &[process],
        )
    };
    let mut out = vec![
        chromium("Google Chrome", r"Google\Chrome", "chrome"),
        chromium("Microsoft Edge", r"Microsoft\Edge", "msedge"),
        chromium("Brave", r"BraveSoftware\Brave-Browser", "brave"),
        browser(
            "Firefox",
            &l.join(r"Mozilla\Firefox\Profiles"),
            FIREFOX,
            &["firefox"],
        ),
    ];
    let mut temp = rule("safe", "Temporary files", "temp", vec![l.join("Temp")]);
    temp.min_age = Some(Duration::from_secs(7 * 86400));
    out.push(temp);
    let mut pip = rule("safe", "pip", "downloads", vec![l.join(r"pip\Cache")]);
    pip.block = vec!["tool:pip".into()];
    out.push(pip);
    let mut npm = rule(
        "safe",
        "npm",
        "downloads",
        vec![l.join(r"npm-cache\_cacache")],
    );
    npm.block = vec!["node".into()];
    out.push(npm);
    let shaders = [
        "D3DSCache",
        r"NVIDIA\DXCache",
        r"NVIDIA\GLCache",
        r"AMD\DxCache",
    ];
    let shaders = shaders.map(|s| l.join(s)).to_vec();
    out.push(rule("shaders", "Graphics driver", "shaders", shaders));
    let mut gradle = rule(
        "builds",
        "Gradle",
        "downloads",
        vec![p.home.join(r".gradle\caches")],
    );
    gradle.block = vec!["java".into()];
    out.push(gradle);
    out
}

/// Caches with data that exists nowhere else yet, such as files rclone still
/// has to upload. They are never offered.
pub fn keeps_data(name: &str) -> bool {
    matches!(name, "rclone" | "org.rclone.rclone")
}

/// What an app cache with downloads inside means for the user.
pub fn cache_hint(name: &str) -> &'static str {
    let n = name.to_lowercase();
    if n.contains("spotify") {
        "music"
    } else if ["speechnote", "huggingface", "whisper", "torch"]
        .iter()
        .any(|m| n.contains(m))
    {
        "models"
    } else {
        "cache"
    }
}

/// Files that are never offered: keys, password databases and wallets.
pub fn is_sensitive(name: &str) -> bool {
    let n = name.to_lowercase();
    let ext = n.rsplit_once('.').map_or("", |(_, e)| e);
    matches!(
        ext,
        "kdbx" | "kdb" | "key" | "pem" | "p12" | "pfx" | "gpg" | "asc" | "keystore" | "jks"
    ) || n.starts_with("id_")
        || n.contains("wallet")
}

/// Files that only work together as a virtual machine.
pub fn is_vm_part(name: &str) -> bool {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
    matches!(
        ext.as_str(),
        "vmdk" | "vmem" | "vmsn" | "vdi" | "vhd" | "vhdx" | "qcow2"
    )
}

pub fn is_media(name: &str) -> bool {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
    matches!(
        ext.as_str(),
        "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "heic"
            | "avif"
            | "tif"
            | "tiff"
            | "raw"
            | "dng"
            | "cr2"
            | "cr3"
            | "nef"
            | "arw"
            | "mp4"
            | "mkv"
            | "mov"
            | "avi"
            | "webm"
            | "m4v"
            | "mp3"
            | "flac"
            | "wav"
            | "ogg"
            | "opus"
            | "m4a"
            | "aac"
    )
}

/// A value of a Steam manifest (`"name"  "Half-Life"`).
pub fn acf(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut parts = l.trim().split('"');
        (parts.nth(1)? == key).then(|| parts.nth(1).map(str::to_string))?
    })
}

/// Runtimes of Steam that games need; Steam manages them itself.
pub fn is_steam_tool(name: &str) -> bool {
    name.starts_with("Proton ")
        || name.starts_with("Steam Linux Runtime")
        || name.starts_with("Steamworks Common")
}

/// `539.3 MB` (Flatpak, decimal units, comma or dot) in bytes.
#[cfg_attr(windows, allow(dead_code))]
pub fn parse_size(text: &str) -> Option<u64> {
    let t = text
        .replace(['\u{a0}', '\u{202f}', ' '], "")
        .replace(',', ".");
    let split = t.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let unit = match t[split..].to_lowercase().chars().next()? {
        'k' => 1e3,
        'm' => 1e6,
        'g' => 1e9,
        't' => 1e12,
        'b' => 1.0,
        _ => return None,
    };
    Some((t[..split].parse::<f64>().ok()? * unit) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_manifests_and_sizes() {
        let text = "\"AppState\"\n{\n\t\"appid\"\t\t\"70\"\n\t\"name\"\t\t\"Half-Life\"\n}";
        assert_eq!(acf(text, "name").as_deref(), Some("Half-Life"));
        assert_eq!(acf(text, "SizeOnDisk"), None);
        assert!(is_steam_tool("Proton 9.0") && !is_steam_tool("Protonaut"));
        assert_eq!(parse_size("539,3\u{a0}MB"), Some(539_300_000));
        assert_eq!(parse_size("1.5 GB"), Some(1_500_000_000));
        assert_eq!(parse_size("12 bytes"), Some(12));
        assert_eq!(parse_size("?"), None);
    }

    #[test]
    fn keys_and_caches_with_downloads_are_known() {
        for f in ["a.kdbx", "id_ed25519", "wallet.dat", "x.PEM"] {
            assert!(is_sensitive(f), "{f}");
        }
        assert!(!is_sensitive("movie.mkv"));
        assert_eq!(cache_hint("com.spotify.Client"), "music");
        assert_eq!(cache_hint("net.mkiol.SpeechNote"), "models");
        assert_eq!(cache_hint("drkonqi"), "cache");
    }
}
