//! Apps installed on this PC: list, update, start and remove.

use crate::*;

/// An app of the start menu with what tuxhub knows about it.
#[derive(Serialize)]
pub(crate) struct LocalAppView {
    pub(crate) app: local_apps::LocalApp,
    /// The id it has in tuxhub: the catalog's id, or its own `local.…` id.
    pub(crate) tool_id: String,
    pub(crate) in_sidebar: bool,
    /// A newer version, found by the update check.
    pub(crate) update: Option<String>,
    /// Where it runs; `stopped` for apps that are not in the sidebar.
    pub(crate) run_state: RunState,
    /// How deeply tuxhub integrates it; none when the catalog does not say.
    pub(crate) integration: Option<tools::Integration>,
}

/// The catalog the installed apps are matched with. It is the bundled
/// index: opening the workshop's installed apps needs no network.
pub(crate) fn local_catalog() -> Vec<Entry> {
    parse_workshop(WORKSHOP_BUNDLED).unwrap_or_default()
}

/// The id an app of this computer has in tuxhub: the id of its record when
/// it already is in the sidebar (also through another start menu entry or
/// the catalog), otherwise the catalog's or its own.
pub(crate) fn local_tool_id(
    app: &local_apps::LocalApp,
    catalog: &[Entry],
    records: &[Installed],
) -> String {
    if let Some(r) = records.iter().find(|r| local_apps::same_app(&r.entry, app)) {
        return r.entry.id.clone();
    }
    match local_apps::catalog_entry(catalog, &app.source) {
        Some(i) => catalog[i].id.clone(),
        None => local_apps::local_id(&app.desktop_id),
    }
}

/// Whether the start menu entry starts a tool tuxhub installed: such tools
/// write their own entries, but they already are tuxhub's tools. A path with
/// `.` or `..` in it never counts as inside the tools folder.
pub(crate) fn is_own_tool(hub: &Hub, app: &local_apps::LocalApp) -> bool {
    use std::path::Component;
    app.command.first().is_some_and(|p| {
        let path = Path::new(p);
        path.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
            && path.starts_with(&hub.tools_dir)
    })
}

/// The apps with their state in tuxhub; `in_hub`: tools shown in an xpra
/// session.
pub(crate) async fn local_app_views(
    hub: &Hub,
    apps: Vec<local_apps::LocalApp>,
    catalog: &[Entry],
    in_hub: &std::collections::HashSet<String>,
) -> Vec<LocalAppView> {
    let records = tools::load_all(&hub.tools_dir);
    let pinned = sidebar_state(hub, &records).1;
    let pinned = &pinned;
    let updates = hub.updates.lock().unwrap().clone();
    let local = hub.local_updates.lock().unwrap().versions.clone();
    let apps = apps.into_iter().filter(|a| !is_own_tool(hub, a));
    let views = apps.map(|app| {
        let tool_id = local_tool_id(&app, catalog, &records);
        let record = records.iter().find(|r| r.entry.id == tool_id);
        let update = updates
            .get(&tool_id)
            .or_else(|| local.get(&app.desktop_id))
            .cloned();
        let integration = match catalog.iter().find(|e| e.id == tool_id) {
            Some(entry) => workshop_integration(&hub.tools_dir, entry, record),
            // Without a manifest an app runs inside tuxhub or in its own window.
            None => Some(record.map_or(tools::Integration::Embedded, |inst| {
                tools::integration_of(&inst.manifest(&hub.tools_dir))
            })),
        };
        async move {
            let run_state = match record {
                Some(inst) => run_state(hub, in_hub.contains(&tool_id), inst).await,
                None => RunState::Stopped,
            };
            LocalAppView {
                app,
                in_sidebar: record.is_some_and(|r| pinned.contains(&r.entry.id)),
                tool_id,
                update,
                run_state,
                integration,
            }
        }
    });
    futures_util::future::join_all(views).await
}

#[tauri::command]
pub(crate) async fn local_apps_list(app: AppHandle) -> Vec<LocalAppView> {
    let hub = app.state::<Hub>();
    let catalog = local_catalog();
    let apps = local_apps::list_cached(&hub.local_apps, &hub.programs, &catalog).await;
    let mut in_hub = std::collections::HashSet::new();
    for inst in tools::load_all(&hub.tools_dir) {
        if embed::status(&app, inst.id()).await.is_some() {
            in_hub.insert(inst.entry.id);
        }
    }
    local_app_views(&hub, apps, &catalog, &in_hub).await
}

#[tauri::command]
pub(crate) async fn local_updates_check(
    app: AppHandle,
) -> std::collections::BTreeMap<String, String> {
    updates::check_local(&app).await
}

#[derive(Clone, Serialize)]
pub(crate) struct LocalUpdateProgress<'a> {
    pub(crate) desktop_id: &'a str,
    pub(crate) stage: &'a str,
}

/// Updates the apps of the start menu `desktop_ids` names: all packages with
/// one password prompt, Flatpaks per installation. Apps must be quit first
/// (the user interface asks once for all running ones).
#[tauri::command]
pub(crate) async fn local_apps_update(
    app: AppHandle,
    desktop_ids: Vec<String>,
) -> Vec<local_updates::UpdateResult> {
    let hub = app.state::<Hub>();
    let catalog = local_catalog();
    let apps = local_apps::list_cached(&hub.local_apps, &hub.programs, &catalog).await;
    let results = local_updates::update(&hub.programs, &apps, &desktop_ids, |d, stage| {
        let _ = app.emit(
            "local-update-progress",
            LocalUpdateProgress {
                desktop_id: d,
                stage,
            },
        );
    })
    .await;
    let done: Vec<String> = results
        .iter()
        .filter(|r| r.ok)
        .map(|r| r.desktop_id.clone())
        .collect();
    updates::forget_local(&app, &done);
    // A tool that is one of these apps has the new version too.
    let records = tools::load_all(&hub.tools_dir);
    for d in &done {
        if let Some(a) = apps.iter().find(|a| a.desktop_id == *d)
            && let Some(r) = records.iter().find(|r| local_apps::same_app(&r.entry, a))
        {
            updates::forget(&app, &r.entry.id);
        }
    }
    let _ = app.emit("tools-changed", ());
    results
}

/// The record of `app` in tuxhub, if it has one.
pub(crate) fn record_of(hub: &Hub, app: &local_apps::LocalApp) -> Option<Installed> {
    tools::load_all(&hub.tools_dir)
        .into_iter()
        .find(|r| local_apps::same_app(&r.entry, app))
}

/// Whether `app` is a tool tuxhub installed: it is uninstalled like one.
pub(crate) fn is_tuxhub_tool(hub: &Hub, app: &local_apps::LocalApp) -> Option<String> {
    record_of(hub, app)
        .filter(|r| !r.adopted && has_record(hub, r.id()))
        .map(|r| r.entry.id)
}

/// The app of the current list with this desktop id.
pub(crate) async fn listed_app(
    hub: &Hub,
    desktop_id: &str,
) -> Result<local_apps::LocalApp, String> {
    let catalog = local_catalog();
    let apps = local_apps::list_cached(&hub.local_apps, &hub.programs, &catalog).await;
    (desktop_id.len() <= MAX_DESKTOP_ID)
        .then(|| apps.into_iter().find(|a| a.desktop_id == desktop_id))
        .flatten()
        .filter(|a| !is_own_tool(hub, a))
        .ok_or_else(|| "this is not an app on this computer".to_string())
}

/// How a tool tuxhub installed is removed.
pub(crate) async fn tool_preview(hub: &Hub, id: &str) -> local_remove::RemovePreview {
    let root = match tools::load(&hub.tools_dir, id) {
        Ok(inst) => {
            let dir = Path::new(local_remove::PROTECTED_DIR);
            tools::root_removal(&hub.programs, &inst, dir).await
        }
        Err(_) => None,
    };
    root.unwrap_or_else(local_remove::RemovePreview::tool)
}

#[tauri::command]
pub(crate) async fn tool_remove_preview(
    app: AppHandle,
    id: String,
) -> Result<local_remove::RemovePreview, String> {
    let hub = app.state::<Hub>();
    tools::load(&hub.tools_dir, &id)?;
    Ok(tool_preview(&hub, &id).await)
}

pub(crate) async fn remove_preview(
    hub: &Hub,
    app: &local_apps::LocalApp,
) -> local_remove::RemovePreview {
    let home = local_remove::home();
    let env = local_remove::Env {
        programs: &hub.programs,
        home: &home,
        protected_dir: Path::new(local_remove::PROTECTED_DIR),
    };
    if let Some(id) = is_tuxhub_tool(hub, app) {
        return tool_preview(hub, &id).await;
    }
    local_remove::preview(&env, app).await
}

/// After an app was removed: its record and sidebar place go, its pending
/// updates are forgotten and the app list is read again.
pub(crate) fn forget_removed(hub: &Hub, app: &local_apps::LocalApp) {
    if let Some(r) = record_of(hub, app) {
        let id = r.entry.id.clone();
        if has_record(hub, &id) {
            let _ = std::fs::remove_dir_all(hub.tools_dir.join(&id));
            remove_tool_data(hub, &id);
        }
        hub.updates.lock().unwrap().remove(&id);
        let _lock = hub.sidebar_lock.lock().unwrap();
        let records = tools::load_all(&hub.tools_dir);
        let (mut saved, order) = sidebar_state(hub, &records);
        saved.order = order;
        let _ = sidebar::save(&sidebar_file(hub), &saved);
    }
    {
        let mut pending = hub.local_updates.lock().unwrap();
        pending.versions.remove(&app.desktop_id);
        pending.what.remove(&app.desktop_id);
    }
    *hub.local_apps.lock().unwrap() = None;
}

/// Starts an app of the start menu: through its record when it has one,
/// otherwise with the command of its entry (never through a shell).
pub(crate) async fn launch_local(hub: &Hub, local: &local_apps::LocalApp) -> Result<(), String> {
    if let Some(r) = record_of(hub, local) {
        return launch_tool(hub, &r).await.map(|_| ());
    }
    let inst = Installed {
        adopted: true,
        ..Installed::new(local_apps::local_entry(local))
    };
    tools::launch(&hub.tools_dir, &inst)
}

#[tauri::command]
pub(crate) async fn local_app_launch(app: AppHandle, desktop_id: String) -> Result<(), String> {
    let hub = app.state::<Hub>();
    let local = listed_app(&hub, &desktop_id).await?;
    launch_local(&hub, &local).await
}

#[tauri::command]
pub(crate) async fn local_app_remove_preview(
    app: AppHandle,
    desktop_id: String,
) -> Result<local_remove::RemovePreview, String> {
    let hub = app.state::<Hub>();
    let local = listed_app(&hub, &desktop_id).await?;
    Ok(remove_preview(&hub, &local).await)
}

/// Uninstalls an app of the start menu after checking the preview again.
/// The user interface quits a running app first.
#[tauri::command]
pub(crate) async fn local_app_remove(
    app: AppHandle,
    desktop_id: String,
    keep_data: bool,
    packages: Vec<String>,
) -> Result<(), String> {
    let hub = app.state::<Hub>();
    let local = listed_app(&hub, &desktop_id).await?;
    if let Some(id) = is_tuxhub_tool(&hub, &local) {
        tool_uninstall(app.clone(), id, packages).await?;
    } else {
        let home = local_remove::home();
        let env = local_remove::Env {
            programs: &hub.programs,
            home: &home,
            protected_dir: Path::new(local_remove::PROTECTED_DIR),
        };
        local_remove::remove(&env, &local, keep_data, &packages).await?;
        // A game is removed by its store later; it stays listed until then.
        if matches!(local.source, local_apps::LocalSource::Game { .. }) {
            return Ok(());
        }
        if let Some(r) = record_of(&hub, &local) {
            hub.runtime.stop(r.id()).await;
            embed::stop(&app, r.id()).await;
        }
        forget_removed(&hub, &local);
    }
    let tools_updates = hub.updates.lock().unwrap().clone();
    updates::set(&app, tools_updates);
    updates::forget_local(&app, std::slice::from_ref(&desktop_id));
    shortcuts::rebind(app.clone());
    let _ = app.emit("tools-changed", ());
    Ok(())
}

/// Lets the user choose the folder a program is moved to; `None` when they
/// closed the dialog.
#[cfg(target_os = "linux")]
#[tauri::command]
pub(crate) async fn local_app_move_folder(title: String) -> Result<Option<String>, String> {
    use ashpd::desktop::ResponseError;
    use ashpd::desktop::file_chooser::SelectedFiles;
    let answer = SelectedFiles::open_file()
        .title(title.as_str())
        .directory(true)
        .modal(true)
        .send()
        .await
        .and_then(|request| request.response());
    match answer {
        Ok(files) => Ok(files
            .uris()
            .first()
            .and_then(|uri| tauri::Url::parse(uri.as_str()).ok()?.to_file_path().ok())
            .map(|path| path.to_string_lossy().into_owned())),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// There are no AppImages to move on other systems.
#[cfg(not(target_os = "linux"))]
#[tauri::command]
pub(crate) async fn local_app_move_folder(title: String) -> Result<Option<String>, String> {
    let _ = title;
    Ok(None)
}

/// Moves an AppImage into `folder`, for example on another drive. Steam moves
/// its games itself: tuxhub opens the game's properties there. Fails with a
/// code of [`local_move`] the interface words.
#[tauri::command]
pub(crate) async fn local_app_move(
    app: AppHandle,
    desktop_id: String,
    folder: Option<String>,
) -> Result<(), String> {
    let hub = app.state::<Hub>();
    let local = listed_app(&hub, &desktop_id).await?;
    let path = match &local.source {
        local_apps::LocalSource::Game { store, game } if store == "steam" => {
            return local_move::open_in_steam(&hub.programs, game).await;
        }
        local_apps::LocalSource::Appimage { path } if is_tuxhub_tool(&hub, &local).is_none() => {
            path.clone()
        }
        _ => return Err(local_move::NOT_MOVABLE.into()),
    };
    let folder = folder.ok_or(local_move::BAD_FOLDER)?;
    let record = record_of(&hub, &local);
    if let Some(r) = &record {
        hub.runtime.stop(r.id()).await;
        embed::stop(&app, r.id()).await;
    }
    let target = local_move::move_appimage(
        &local,
        &path,
        Path::new(&folder),
        &local_remove::home(),
        &local_apps::autostart_dir(),
    )
    .await?;
    // The sidebar starts it by the command it was added with.
    if let Some(mut r) = record
        && let Source::Launcher { command, .. } = &mut r.entry.source
        && let Some(program) = command.iter_mut().find(|c| **c == path)
    {
        *program = target.to_string_lossy().into_owned();
        tools::save(&hub.tools_dir, &r)?;
    }
    *hub.local_apps.lock().unwrap() = None;
    let _ = app.emit("tools-changed", ());
    Ok(())
}
