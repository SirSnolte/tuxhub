//! The curated lists of the backup: `registry/backup.json` (what to back up
//! of apps and tools without a live backup) and `registry/app-map.json`
//! (which app is which on the other operating system). Both are maintained
//! like the workshop and read leniently: an invalid entry is left out, the
//! rest still counts.

use super::format::{self, LinuxInstall, Method, WindowsInstall};
use super::paths::RootPath;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub const BACKUP_PATH: &str = "registry/backup.json";
pub const APP_MAP_PATH: &str = "registry/app-map.json";
pub const BACKUP_BUNDLED: &str = include_str!("../../../registry/backup.json");
pub const APP_MAP_BUNDLED: &str = include_str!("../../../registry/app-map.json");

/// What identifies an app or tool in the registry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Match {
    #[serde(default)]
    pub flatpak: Option<String>,
    #[serde(default)]
    pub desktop_id: Option<String>,
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub winget: Option<String>,
    /// Id of a workshop tool.
    #[serde(default)]
    pub tool: Option<String>,
}

impl Match {
    fn any(&self) -> bool {
        self.flatpak.is_some()
            || self.desktop_id.is_some()
            || self.package.is_some()
            || self.winget.is_some()
            || self.tool.is_some()
    }

    /// Whether the registry entry `self` names one of the ids of `app`.
    fn hits(&self, app: &Match) -> bool {
        let eq = |a: &Option<String>, b: &Option<String>| a.is_some() && a == b;
        eq(&self.flatpak, &app.flatpak)
            || eq(&self.desktop_id, &app.desktop_id)
            || eq(&self.package, &app.package)
            || eq(&self.winget, &app.winget)
            || eq(&self.tool, &app.tool)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RegistryGroup {
    pub id: String,
    #[serde(default)]
    pub label: BTreeMap<String, String>,
    #[serde(default)]
    pub description: BTreeMap<String, String>,
    #[serde(default = "paths_method")]
    pub method: Method,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub portable: bool,
    #[serde(default = "yes")]
    pub default: bool,
    /// Keys of `settings.get` that are left out (caches).
    #[serde(default)]
    pub skip_keys: Vec<String>,
}

fn paths_method() -> Method {
    Method::Paths
}

fn yes() -> bool {
    true
}

impl RegistryGroup {
    /// The checked paths of the group.
    pub fn root_paths(&self) -> Vec<RootPath> {
        self.paths
            .iter()
            .filter_map(|p| RootPath::parse(p))
            .collect()
    }

    fn valid(&self, m: &Match) -> bool {
        format::valid_group_id(&self.id)
            && match self.method {
                Method::Paths => {
                    !self.paths.is_empty()
                        && self.paths.iter().all(|p| RootPath::parse(p).is_some())
                        && self
                            .exclude
                            .iter()
                            .all(|e| super::paths::safe_rel(e.trim_matches('/')) && !e.is_empty())
                }
                // Only a tool has a socket.
                Method::SocketSettings => m.tool.is_some() && self.paths.is_empty(),
                // Live groups come from the tool itself.
                Method::Live => false,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RegistryApp {
    #[serde(rename = "match")]
    pub matches: Match,
    pub groups: Vec<RegistryGroup>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BackupRegistry {
    pub apps: Vec<RegistryApp>,
}

impl BackupRegistry {
    pub fn parse(s: &str) -> Result<Self, String> {
        let v: Value =
            serde_json::from_str(s).map_err(|e| format!("invalid backup registry: {e}"))?;
        let list = v
            .get("apps")
            .and_then(Value::as_array)
            .ok_or("the backup registry has no `apps` list")?;
        let apps = list
            .iter()
            .filter_map(|a| match serde_json::from_value::<RegistryApp>(a.clone()) {
                Ok(app)
                    if app.matches.any()
                        && !app.groups.is_empty()
                        && app.groups.iter().all(|g| g.valid(&app.matches)) =>
                {
                    Some(app)
                }
                _ => {
                    eprintln!("skipping backup registry entry: {a}");
                    None
                }
            })
            .collect();
        Ok(Self { apps })
    }

    /// The groups the registry lists for `app`.
    pub fn groups_for(&self, app: &Match) -> Option<&[RegistryGroup]> {
        self.apps
            .iter()
            .find(|a| a.matches.hits(app))
            .map(|a| a.groups.as_slice())
    }
}

/// One app on both systems.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct MapEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub flatpak: Option<String>,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub desktop_id: Option<String>,
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub winget: Option<String>,
}

impl MapEntry {
    fn valid(&self) -> bool {
        let pkg = [&self.flatpak, &self.remote, &self.desktop_id, &self.package];
        pkg.iter()
            .all(|v| v.as_deref().is_none_or(format::valid_package))
            && self.winget.as_deref().is_none_or(format::valid_winget)
            && self.winget.is_some()
            && (self.flatpak.is_some() || self.desktop_id.is_some() || self.package.is_some())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppMap {
    pub apps: Vec<MapEntry>,
}

impl AppMap {
    pub fn parse(s: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(s).map_err(|e| format!("invalid app map: {e}"))?;
        let list = v
            .get("apps")
            .and_then(Value::as_array)
            .ok_or("the app map has no `apps` list")?;
        Ok(Self {
            apps: list
                .iter()
                .filter_map(|a| serde_json::from_value::<MapEntry>(a.clone()).ok())
                .filter(MapEntry::valid)
                .collect(),
        })
    }

    /// The Windows counterpart of a Linux installation. Never guessed:
    /// unknown is `None`.
    pub fn windows_for(&self, linux: &LinuxInstall) -> Option<WindowsInstall> {
        let eq = |a: &Option<String>, b: &Option<String>| a.is_some() && a == b;
        self.apps
            .iter()
            .find(|e| {
                eq(&e.flatpak, &linux.flatpak)
                    || eq(&e.desktop_id, &linux.desktop_id)
                    || eq(&e.package, &linux.package)
            })
            .map(|e| WindowsInstall {
                winget: e.winget.clone(),
            })
    }

    /// The Linux counterpart of a winget id: its Flatpak when the map has
    /// one, else the package.
    pub fn linux_for(&self, windows: &WindowsInstall) -> Option<LinuxInstall> {
        let id = windows.winget.as_ref()?;
        let e = self.apps.iter().find(|e| e.winget.as_ref() == Some(id))?;
        if let Some(f) = &e.flatpak {
            return Some(LinuxInstall {
                flatpak: Some(f.clone()),
                remote: Some(e.remote.clone().unwrap_or_else(|| "flathub".into())),
                scope: Some("user".into()),
                ..Default::default()
            });
        }
        e.package.as_ref().map(|p| LinuxInstall {
            package: Some(p.clone()),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_registries_are_valid_and_complete() {
        let raw: Value = serde_json::from_str(BACKUP_BUNDLED).unwrap();
        let r = BackupRegistry::parse(BACKUP_BUNDLED).unwrap();
        assert_eq!(
            r.apps.len(),
            raw["apps"].as_array().unwrap().len(),
            "an entry of registry/backup.json is invalid"
        );
        let raw: Value = serde_json::from_str(APP_MAP_BUNDLED).unwrap();
        let m = AppMap::parse(APP_MAP_BUNDLED).unwrap();
        assert_eq!(
            m.apps.len(),
            raw["apps"].as_array().unwrap().len(),
            "an entry of registry/app-map.json is invalid"
        );
        // Fliq goes through its socket.
        let fliq = r
            .groups_for(&Match {
                tool: Some("fliq".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(fliq[0].method, Method::SocketSettings);
    }

    #[test]
    fn invalid_entries_are_left_out() {
        let s = r#"{"apps":[
          {"match":{"flatpak":"a.b"},"groups":[{"id":"config","paths":["{flatpak}/config"]}]},
          {"match":{"flatpak":"c.d"},"groups":[{"id":"config","paths":["/etc/passwd"]}]},
          {"match":{"flatpak":"e.f"},"groups":[{"id":"config","paths":["{home}/../x"]}]},
          {"match":{"flatpak":"g.h"},"groups":[{"id":"Bad Id","paths":["{home}/x"]}]},
          {"match":{},"groups":[{"id":"config","paths":["{home}/x"]}]},
          {"match":{"flatpak":"i.j"},"groups":[{"id":"s","method":"socket-settings"}]},
          {"match":{"flatpak":"k.l"},"groups":[{"id":"c","paths":["{home}/x"],"exclude":["../y"]}]},
          {"match":{"nope":"x"},"groups":[{"id":"config","paths":["{home}/x"]}]},
          {"match":{"tool":"fliq"},"groups":[{"id":"settings","method":"socket-settings"}]}
        ]}"#;
        let r = BackupRegistry::parse(s).unwrap();
        let keys: Vec<_> = r
            .apps
            .iter()
            .map(|a| {
                a.matches
                    .flatpak
                    .clone()
                    .or(a.matches.tool.clone())
                    .unwrap()
            })
            .collect();
        assert_eq!(keys, ["a.b", "fliq"]);
    }

    #[test]
    fn lookup_by_any_id() {
        let s = r#"{"apps":[{"match":{"desktop_id":"dosbox-staging.desktop","package":"dosbox-staging"},
          "groups":[{"id":"config","paths":["{config}/dosbox"]}]}]}"#;
        let r = BackupRegistry::parse(s).unwrap();
        let by_pkg = Match {
            package: Some("dosbox-staging".into()),
            ..Default::default()
        };
        assert!(r.groups_for(&by_pkg).is_some());
        assert!(r.groups_for(&Match::default()).is_none());
    }

    #[test]
    fn counterparts_are_looked_up_never_guessed() {
        let m = AppMap::parse(
            r#"{"apps":[{"name":"Discord","flatpak":"com.discordapp.Discord","winget":"Discord.Discord"},
                       {"name":"Bad","flatpak":"x.y","winget":"no spaces allowed"}]}"#,
        )
        .unwrap();
        assert_eq!(m.apps.len(), 1);
        let linux = LinuxInstall {
            flatpak: Some("com.discordapp.Discord".into()),
            ..Default::default()
        };
        assert_eq!(
            m.windows_for(&linux).unwrap().winget.as_deref(),
            Some("Discord.Discord")
        );
        let back = m
            .linux_for(&WindowsInstall {
                winget: Some("Discord.Discord".into()),
            })
            .unwrap();
        assert_eq!(back.flatpak.as_deref(), Some("com.discordapp.Discord"));
        assert_eq!(back.remote.as_deref(), Some("flathub"));
        // Edge case 11: unknown counterpart.
        let unknown = LinuxInstall {
            flatpak: Some("org.example.Unknown".into()),
            ..Default::default()
        };
        assert!(m.windows_for(&unknown).is_none());
        assert!(
            m.linux_for(&WindowsInstall {
                winget: Some("Example.Unknown".into())
            })
            .is_none()
        );
    }
}
