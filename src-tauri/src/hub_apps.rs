//! `hub.apps`: tools with `[hub] apps = true` (Systems) get the apps of the
//! sidebar after `hello` and again whenever the sidebar changes. They keep
//! the list themselves, so they also work without tuxhub.

use crate::Hub;
use crate::tools::{self, Installed, Source};
use serde_json::{Value, json};
use std::path::Path;
use tauri::{AppHandle, Manager};

/// The apps of the sidebar in its order:
/// `{apps:[{key, name, icon, source, command}]}`.
pub fn list(records: &[Installed], order: &[String], tools_dir: &Path) -> Value {
    let apps: Vec<Value> = order
        .iter()
        .filter_map(|id| records.iter().find(|r| &r.entry.id == id))
        .filter_map(|inst| {
            let key = crate::backup::collect::item_key(inst)?;
            let source = match &inst.entry.source {
                Source::GithubRelease { .. } => "github-release",
                Source::Flatpak { .. } => "flatpak",
                Source::SystemPackage { .. } => "system-package",
                Source::Local { .. } => "local",
                Source::External { .. } => "external",
                Source::DistroPackage { .. } => "distro-package",
                Source::Launcher { .. } => "launcher",
                Source::Builtin => "builtin",
            };
            let command: Vec<String> = tools::launch_cmd(tools_dir, inst)
                .map(|c| {
                    std::iter::once(c.program.display().to_string())
                        .chain(c.args)
                        .collect()
                })
                .unwrap_or_default();
            Some(json!({
                "key": key,
                "name": inst.entry.name,
                "icon": inst.entry.icon,
                "source": source,
                "command": command,
            }))
        })
        .collect();
    json!({ "apps": apps })
}

/// Whether tool `id` asks for the apps.
fn wants(hub: &Hub, id: &str) -> bool {
    tools::load(&hub.tools_dir, id).is_ok_and(|t| t.manifest(&hub.tools_dir).wants_apps())
}

fn current(hub: &Hub) -> Value {
    let records = tools::load_all(&hub.tools_dir);
    let (_, order) = crate::sidebar_state(hub, &records);
    list(&records, &order, &hub.tools_dir)
}

/// Sends the apps to `id` when it asks for them.
pub fn send_to(app: &AppHandle, id: &str) {
    let app = app.clone();
    let id = id.to_string();
    tauri::async_runtime::spawn(async move {
        let hub = app.state::<Hub>();
        if !wants(&hub, &id) {
            return;
        }
        if let Err(e) = hub.live.call(&id, "hub.apps", current(&hub)).await {
            eprintln!("{id}: hub.apps: {}", e.message);
        }
    });
}

/// Sends the apps to every running tool that asks for them (after a change
/// of the sidebar).
pub fn send_all(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let hub = app.state::<Hub>();
        let ids: Vec<String> = tools::load_all(&hub.tools_dir)
            .into_iter()
            .filter(|t| t.manifest(&hub.tools_dir).wants_apps())
            .map(|t| t.entry.id)
            .collect();
        for id in ids {
            // Only a running tool; it gets the list after its next hello anyway.
            if hub.live.running(&id).await
                && let Err(e) = hub.live.call(&id, "hub.apps", current(&hub)).await
            {
                eprintln!("{id}: hub.apps: {}", e.message);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::collect::tests::installed;

    #[test]
    fn apps_in_sidebar_order_with_their_keys() {
        let dir = std::env::temp_dir().join(format!("tuxhub-hubapps-{}", std::process::id()));
        let records = [
            installed(
                "local.discord",
                Source::Flatpak {
                    flatpak_id: "com.discordapp.Discord".into(),
                    remote: "flathub".into(),
                },
                true,
            ),
            installed(
                "local.steam",
                Source::Launcher {
                    desktop_id: "steam.desktop".into(),
                    command: vec!["/usr/bin/steam".into(), "%U".into()],
                },
                true,
            ),
            installed(
                "hidden",
                Source::Launcher {
                    desktop_id: "x.desktop".into(),
                    command: vec!["/usr/bin/x".into()],
                },
                true,
            ),
        ];
        let order = [
            "local.steam".to_string(),
            "local.discord".to_string(),
            "gone".to_string(),
        ];
        let v = list(&records, &order, &dir);
        let apps = v["apps"].as_array().unwrap();
        let keys: Vec<&str> = apps.iter().map(|a| a["key"].as_str().unwrap()).collect();
        assert_eq!(
            keys,
            [
                "app.desktop.steam.desktop",
                "app.flatpak.com.discordapp.Discord"
            ]
        );
        assert_eq!(apps[0]["source"], "launcher");
        assert_eq!(apps[0]["name"], "local.steam");
        assert_eq!(apps[0]["command"][0], "/usr/bin/steam");
        assert_eq!(apps[1]["source"], "flatpak");
    }
}
