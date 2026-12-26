//! `manifest.json` of a backup (format 1) and its checks.
//!
//! Everything in an opened backup is external input: the manifest is read
//! with fixed limits, and every name that ends up in a path or a command is
//! checked here before anything else sees it.

use super::{BackupError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The format this tuxhub writes and reads.
pub const FORMAT: u32 = 1;
/// Name of the manifest inside the archive.
pub const MANIFEST: &str = "manifest.json";
/// Folder of the item files inside the archive.
pub const ITEMS: &str = "items";

/// Largest `manifest.json` that is read.
pub const MAX_MANIFEST: u64 = 8 * 1024 * 1024;
const MAX_ITEMS: usize = 2000;
const MAX_GROUPS: usize = 64;
const MAX_FILES: usize = 200_000;
const MAX_NAME: usize = 120;
const MAX_TEXT: usize = 500;
const MAX_KEY: usize = 300;
const MAX_VERSION: usize = 64;
const MAX_PATH: usize = 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// RFC 3339, UTC.
    pub created: String,
    pub creator: Creator,
    pub source: SourceSystem,
    pub items: Vec<Item>,
    /// Path inside the archive -> `sha256:<hex>`.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Creator {
    pub hub: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceSystem {
    /// `linux` or `windows`.
    pub os: String,
    pub arch: String,
    pub host: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Hub,
    Tool,
    App,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// `hub`, `tool.<id>` or `app.<source>.<id>`; stable between backups.
    pub key: String,
    pub kind: Kind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Install::is_empty")]
    pub install: Install,
    /// Systems the item runs on; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub groups: Vec<Group>,
    /// Why the item could not be backed up completely (for example the
    /// tool did not answer); the backup still holds the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Install {
    /// Id of the workshop entry that installs the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workshop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux: Option<LinuxInstall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<WindowsInstall>,
}

impl Install {
    pub fn is_empty(&self) -> bool {
        self.workshop.is_none() && self.linux.is_none() && self.windows.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LinuxInstall {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flatpak: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// `user` or `system` (Flatpak).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// A package of the distribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// `rpm` or `deb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manager: Option<String>,
    /// Desktop id of an app tuxhub cannot install (AppImage, own program).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowsInstall {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winget: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Method {
    /// The tool exports and imports itself over its live interface.
    Live,
    /// tuxhub copies files.
    Paths,
    /// Every value through `settings.get` / `settings.set` (Fliq).
    SocketSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    /// Language code -> text.
    #[serde(default)]
    pub label: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub description: BTreeMap<String, String>,
    pub method: Method,
    /// May be restored on the other operating system.
    #[serde(default)]
    pub portable: bool,
    /// Selected when restoring, unless the user unticks it.
    #[serde(default = "yes")]
    pub default: bool,
    #[serde(default)]
    pub files: u64,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `paths` groups: the paths the files come from (`{config}/…`). A
    /// restore writes nothing outside them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
}

fn yes() -> bool {
    true
}

impl Item {
    pub fn group(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
}

impl Manifest {
    pub fn item(&self, key: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.key == key)
    }

    /// Reads and checks a manifest from an opened backup.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err(BackupError::corrupt("the manifest is too large"));
        }
        // The format is read first, so a newer backup is told apart from a
        // broken one even when its fields changed.
        let value: serde_json::Value = serde_json::from_slice(bytes)
            .map_err(|_| BackupError::corrupt("the manifest is not valid JSON"))?;
        match value.get("format").and_then(serde_json::Value::as_u64) {
            Some(f) if f > u64::from(FORMAT) => {
                let hub = value
                    .pointer("/creator/hub")
                    .and_then(serde_json::Value::as_str)
                    .filter(|v| valid_version(v))
                    .unwrap_or("a newer version");
                return Err(BackupError::new(
                    "backup.too-new",
                    format!("created by tuxhub {hub}, please update"),
                ));
            }
            Some(f) if f == u64::from(FORMAT) => {}
            _ => return Err(BackupError::corrupt("the manifest has no valid format")),
        }
        let m: Manifest = serde_json::from_value(value)
            .map_err(|e| BackupError::corrupt(format!("invalid manifest: {e}")))?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(BackupError::corrupt(m));
        if self.items.len() > MAX_ITEMS || self.files.len() > MAX_FILES {
            return bad("the manifest lists too many entries".into());
        }
        if !matches!(self.source.os.as_str(), "linux" | "windows") {
            return bad("unknown source system".into());
        }
        for text in [&self.created, &self.source.arch, &self.source.host] {
            if text.chars().count() > MAX_NAME {
                return bad("a text of the manifest is too long".into());
            }
        }
        if !valid_version(&self.creator.hub) {
            return bad("invalid creator version".into());
        }
        let mut keys = std::collections::BTreeSet::new();
        for item in &self.items {
            if !valid_key(&item.key) || !keys.insert(item.key.as_str()) {
                return bad(format!(
                    "invalid or repeated item key {:?}",
                    short(&item.key)
                ));
            }
            let kind_ok = match item.kind {
                Kind::Hub => item.key == "hub",
                Kind::Tool => item.key.starts_with("tool."),
                Kind::App => item.key.starts_with("app."),
            };
            if !kind_ok {
                return bad(format!("item {:?} has the wrong kind", item.key));
            }
            if item.name.chars().count() > MAX_NAME
                || item.version.as_deref().is_some_and(|v| !valid_version(v))
                || item
                    .error
                    .as_deref()
                    .is_some_and(|e| e.chars().count() > MAX_TEXT)
                || item
                    .platforms
                    .iter()
                    .any(|p| !matches!(p.as_str(), "linux" | "windows"))
            {
                return bad(format!("item {:?} has an invalid field", item.key));
            }
            item.install
                .validate()
                .map_err(|e| BackupError::corrupt(format!("item {:?}: {e}", item.key)))?;
            if !item.install.fits(&item.key) {
                return bad(format!("item {:?} installs something else", item.key));
            }
            if item.groups.len() > MAX_GROUPS {
                return bad(format!("item {:?} has too many groups", item.key));
            }
            let mut ids = std::collections::BTreeSet::new();
            for g in &item.groups {
                if !valid_group_id(&g.id) || !ids.insert(g.id.as_str()) {
                    return bad(format!("item {:?}: invalid or repeated group", item.key));
                }
                let texts_ok = |m: &BTreeMap<String, String>, max: usize| {
                    m.len() <= 16
                        && m.iter()
                            .all(|(k, v)| k.len() <= 8 && v.chars().count() <= max)
                };
                if g.paths.len() > 32
                    || g.paths
                        .iter()
                        .any(|p| super::paths::RootPath::parse(p).is_none())
                {
                    return bad(format!("group {:?} has an invalid path", g.id));
                }
                if !texts_ok(&g.label, MAX_NAME)
                    || !texts_ok(&g.description, MAX_TEXT)
                    || g.error
                        .as_deref()
                        .is_some_and(|e| e.chars().count() > MAX_TEXT)
                {
                    return bad(format!("group {:?} has an invalid text", g.id));
                }
            }
        }
        for (path, sum) in &self.files {
            let Some((key, group, _)) = split_item_path(path) else {
                return bad(format!("invalid file path {:?}", short(path)));
            };
            if !self.item(key).is_some_and(|i| i.group(group).is_some()) {
                return bad(format!("file {:?} belongs to no group", short(path)));
            }
            if !valid_checksum(sum) {
                return bad(format!("invalid checksum for {:?}", short(path)));
            }
        }
        Ok(())
    }
}

impl Install {
    /// Whether the item's key names what is installed, so the preview never
    /// speaks of one app while another one is meant.
    fn fits(&self, key: &str) -> bool {
        let same = |have: Option<&String>, want: &str| have.is_none_or(|h| h == want);
        let linux = self.linux.as_ref();
        if let Some(id) = key.strip_prefix("tool.") {
            return same(self.workshop.as_ref(), id);
        }
        let Some((source, id)) = key.strip_prefix("app.").and_then(|r| r.split_once('.')) else {
            return self.is_empty();
        };
        let (flatpak, package, desktop) = match linux {
            Some(l) => (
                l.flatpak.as_ref(),
                l.package.as_ref(),
                l.desktop_id.as_ref(),
            ),
            None => (None, None, None),
        };
        self.workshop.is_none()
            && match source {
                "flatpak" => same(flatpak, id) && package.is_none() && desktop.is_none(),
                "package" => same(package, id) && flatpak.is_none() && desktop.is_none(),
                "desktop" => same(desktop, id) && flatpak.is_none() && package.is_none(),
                _ => linux.is_none(),
            }
    }

    fn validate(&self) -> std::result::Result<(), String> {
        if let Some(id) = &self.workshop
            && !crate::manifest::valid_id(id)
        {
            return Err("invalid workshop id".into());
        }
        if let Some(l) = &self.linux {
            let checks = [
                (l.flatpak.as_deref(), valid_package as fn(&str) -> bool),
                (l.remote.as_deref(), valid_package),
                (l.package.as_deref(), valid_package),
                (l.desktop_id.as_deref(), valid_package),
            ];
            if checks.iter().any(|(v, ok)| v.is_some_and(|v| !ok(v))) {
                return Err("invalid package name".into());
            }
            if l.scope
                .as_deref()
                .is_some_and(|s| !matches!(s, "user" | "system"))
                || l.manager
                    .as_deref()
                    .is_some_and(|m| !matches!(m, "rpm" | "deb"))
            {
                return Err("invalid installation".into());
            }
        }
        if let Some(w) = &self.windows
            && w.winget.as_deref().is_some_and(|id| !valid_winget(id))
        {
            return Err("invalid winget id".into());
        }
        Ok(())
    }
}

fn short(s: &str) -> String {
    s.chars().take(80).collect()
}

/// `hub`, `tool.<id>` or `app.<source>.<id>`: a single path component.
pub fn valid_key(key: &str) -> bool {
    if key == "hub" {
        return true;
    }
    let ok_chars = key.len() <= MAX_KEY
        && !key.contains("..")
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c));
    if !ok_chars {
        return false;
    }
    if let Some(id) = key.strip_prefix("tool.") {
        return crate::manifest::valid_id(id);
    }
    key.strip_prefix("app.")
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(source, id)| !source.is_empty() && !id.is_empty())
}

/// `[a-z0-9][a-z0-9-]*`, at most 64 characters.
pub fn valid_group_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= MAX_VERSION
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+-_~".contains(c))
}

/// Flatpak ids, package names, remotes: `^[A-Za-z0-9._+-]+$`, not starting
/// with `-` (never an option).
pub fn valid_package(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && name != "."
        && name.len() <= 255
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// winget ids: `^[A-Za-z0-9.+-]+$`, not starting with `-`.
pub fn valid_winget(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c))
}

fn valid_checksum(s: &str) -> bool {
    s.strip_prefix("sha256:")
        .is_some_and(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// `items/<key>/<group>/<rest>` -> (key, group, rest), for safe paths only.
pub fn split_item_path(path: &str) -> Option<(&str, &str, &str)> {
    if path.len() > MAX_PATH || path.contains('\\') || path.contains('\0') {
        return None;
    }
    let rest = path.strip_prefix(ITEMS)?.strip_prefix('/')?;
    let (key, rest) = rest.split_once('/')?;
    let (group, rest) = rest.split_once('/')?;
    let parts_ok = rest
        .split('/')
        .all(|c| !c.is_empty() && c != "." && c != "..");
    (valid_key(key) && valid_group_id(group) && parts_ok).then_some((key, group, rest))
}

/// Whether Windows takes every component of `path` as a plain name: no drive
/// or stream (`D:x`, `a:b`), no device (`COM1`), nothing it cuts off.
pub fn windows_name_ok(path: &str) -> bool {
    path.split('/').all(|c| {
        let stem = c.split('.').next().unwrap_or_default().trim_end();
        let stem = stem.to_ascii_uppercase();
        let device = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|d| {
            stem.strip_prefix(d).is_some_and(|n| {
                n.chars().count() == 1 && n.chars().all(|n| "0123456789¹²³".contains(n))
            })
        });
        !device && !c.contains(':') && !c.ends_with(['.', ' '])
    })
}

/// `sha256:<hex>` of `bytes`.
#[cfg(test)]
pub fn checksum(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("sha256:{:x}", sha2::Sha256::digest(bytes))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn names_windows_reads_differently() {
        for ok in ["items/hub/settings/a.json", "com10", "console", "a b/c"] {
            assert!(windows_name_ok(ok), "{ok}");
        }
        for bad in [
            "a/D:x",
            "f:stream",
            "COM1",
            "a/nul.txt",
            "lpt9.a.b",
            "a.",
            "a /b",
            "aux ",
        ] {
            assert!(!windows_name_ok(bad), "{bad}");
        }
    }

    /// An item cannot show one app and install another.
    #[test]
    fn keys_name_what_is_installed() {
        let mut m = sample();
        let app = m.items.iter().position(|i| i.kind == Kind::App).unwrap();
        m.items[app].install.linux.as_mut().unwrap().flatpak = Some("org.other.App".into());
        assert!(m.validate().is_err());
        let mut m = sample();
        let tool = m.items.iter().position(|i| i.kind == Kind::Tool).unwrap();
        m.items[tool].install.workshop = Some("other".into());
        assert!(m.validate().is_err());
    }

    pub(crate) fn sample() -> Manifest {
        let mut files = BTreeMap::new();
        files.insert(
            "items/tool.push-to-mute/settings/config.json".to_string(),
            checksum(b"{}"),
        );
        Manifest {
            format: FORMAT,
            created: "2026-12-05T14:03:00Z".into(),
            creator: Creator {
                hub: "0.15.0".into(),
            },
            source: SourceSystem {
                os: "linux".into(),
                arch: "x86_64".into(),
                host: "fedora".into(),
            },
            items: vec![
                Item {
                    key: "tool.push-to-mute".into(),
                    kind: Kind::Tool,
                    name: "Push-to-Mute".into(),
                    version: Some("0.5.0".into()),
                    install: Install {
                        workshop: Some("push-to-mute".into()),
                        ..Default::default()
                    },
                    platforms: vec!["linux".into()],
                    groups: vec![Group {
                        id: "settings".into(),
                        label: [("en".to_string(), "Settings".to_string())].into(),
                        description: BTreeMap::new(),
                        method: Method::Live,
                        portable: true,
                        default: true,
                        files: 1,
                        bytes: 2,
                        error: None,
                        paths: vec![],
                    }],
                    error: None,
                },
                Item {
                    key: "app.flatpak.com.discordapp.Discord".into(),
                    kind: Kind::App,
                    name: "Discord".into(),
                    version: None,
                    install: Install {
                        workshop: None,
                        linux: Some(LinuxInstall {
                            flatpak: Some("com.discordapp.Discord".into()),
                            remote: Some("flathub".into()),
                            scope: Some("user".into()),
                            ..Default::default()
                        }),
                        windows: Some(WindowsInstall {
                            winget: Some("Discord.Discord".into()),
                        }),
                    },
                    platforms: vec![],
                    groups: vec![],
                    error: None,
                },
            ],
            files,
        }
    }

    fn parse(m: &Manifest) -> Result<Manifest> {
        Manifest::parse(&serde_json::to_vec(m).unwrap())
    }

    #[test]
    fn round_trip_of_a_valid_manifest() {
        let m = sample();
        assert_eq!(parse(&m).unwrap(), m);
    }

    #[test]
    fn the_example_of_the_spec_parses() {
        let json = r#"{
          "format": 1, "created": "2026-12-05T14:03:00Z", "creator": { "hub": "0.15.0" },
          "source": { "os": "linux", "arch": "x86_64", "host": "fedora" },
          "items": [
            { "key": "tool.push-to-mute", "kind": "tool", "name": "Push-to-Mute", "version": "0.5.0",
              "install": { "workshop": "push-to-mute" }, "platforms": ["linux"],
              "groups": [ { "id": "settings", "label": { "en": "Settings", "de": "Einstellungen" },
                  "method": "live", "portable": true, "files": 1, "bytes": 812 } ] },
            { "key": "app.flatpak.com.discordapp.Discord", "kind": "app", "name": "Discord",
              "install": { "linux": { "flatpak": "com.discordapp.Discord", "remote": "flathub", "scope": "user" },
                           "windows": { "winget": "Discord.Discord" } },
              "groups": [ { "id": "config", "method": "paths", "portable": false, "files": 3, "bytes": 20480 } ] }
          ],
          "files": {}
        }"#;
        let m = Manifest::parse(json.as_bytes()).unwrap();
        assert_eq!(m.items[1].groups[0].method, Method::Paths);
        assert!(m.items[1].groups[0].default);
    }

    #[test]
    fn format_2_is_too_new_and_names_the_version() {
        let json = r#"{"format":2,"creator":{"hub":"0.20.0"},"whatever":true}"#;
        let e = Manifest::parse(json.as_bytes()).unwrap_err();
        assert_eq!(e.code, "backup.too-new");
        assert!(e.message.contains("0.20.0"), "{}", e.message);
    }

    #[test]
    fn missing_or_zero_format_is_corrupt() {
        for json in [
            r#"{}"#,
            r#"{"format":0}"#,
            r#"{"format":"1"}"#,
            "not json",
            "",
        ] {
            let e = Manifest::parse(json.as_bytes()).unwrap_err();
            assert_eq!(e.code, "backup.corrupt", "{json}");
        }
    }

    #[test]
    fn keys_that_could_leave_their_folder_are_refused() {
        for key in [
            "tool.../x",
            "tool.a/b",
            "app..",
            "app.flatpak.",
            "app.x",
            "tool.",
            "../hub",
            "tool.A b",
            "app.flatpak.a/../../b",
            "x.y",
        ] {
            assert!(!valid_key(key), "{key}");
        }
        for key in [
            "hub",
            "tool.push-to-mute",
            "app.flatpak.com.discordapp.Discord",
            "app.package.dosbox-staging",
        ] {
            assert!(valid_key(key), "{key}");
        }
    }

    #[test]
    fn invalid_names_in_the_manifest_are_corrupt() {
        let mut m = sample();
        m.items[0].key = "tool.../evil".into();
        assert_eq!(parse(&m).unwrap_err().code, "backup.corrupt");

        let mut m = sample();
        m.items[0].groups[0].id = "../x".into();
        assert_eq!(parse(&m).unwrap_err().code, "backup.corrupt");

        let mut m = sample();
        m.items[1].install.linux.as_mut().unwrap().flatpak = Some("--from=evil".into());
        assert_eq!(parse(&m).unwrap_err().code, "backup.corrupt");

        let mut m = sample();
        m.items[1].install.windows.as_mut().unwrap().winget = Some("a;b".into());
        assert_eq!(parse(&m).unwrap_err().code, "backup.corrupt");

        let mut m = sample();
        m.items[0].kind = Kind::App;
        assert_eq!(parse(&m).unwrap_err().code, "backup.corrupt");

        let mut m = sample();
        m.items.push(m.items[0].clone());
        assert_eq!(parse(&m).unwrap_err().code, "backup.corrupt");
    }

    #[test]
    fn files_must_belong_to_a_listed_group_and_stay_inside() {
        for path in [
            "items/tool.push-to-mute/other/x",
            "items/tool.push-to-mute/settings/../../x",
            "items/tool.push-to-mute/settings/",
            "/items/tool.push-to-mute/settings/x",
            "items/hub/settings/x",
            "items\\tool.push-to-mute\\settings\\x",
        ] {
            let mut m = sample();
            m.files.insert(path.into(), checksum(b""));
            assert_eq!(parse(&m).unwrap_err().code, "backup.corrupt", "{path}");
        }
        let mut m = sample();
        m.files
            .insert("items/tool.push-to-mute/settings/x".into(), "md5:00".into());
        assert_eq!(parse(&m).unwrap_err().code, "backup.corrupt");
    }

    #[test]
    fn names_of_dots_are_no_package() {
        for bad in [".", "..", "a..b", "..."] {
            assert!(!valid_package(bad), "{bad}");
        }
        assert!(valid_package("com.discordapp.Discord"));
    }

    #[test]
    fn package_names_follow_the_spec() {
        assert!(valid_package("com.discordapp.Discord"));
        assert!(valid_package("gcc-c++"));
        assert!(!valid_package("-rf"));
        assert!(!valid_package("a b"));
        assert!(!valid_package("a/b"));
        assert!(valid_winget("Discord.Discord"));
        assert!(!valid_winget("Discord_Discord"));
        assert!(!valid_winget("--silent"));
    }

    #[test]
    fn checksum_is_sha256() {
        assert_eq!(
            checksum(b"abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
