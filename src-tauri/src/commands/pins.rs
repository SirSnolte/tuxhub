//! The sidebar: pinned tools and their order.

use crate::*;

/// Longest desktop file id accepted from the user interface.
pub(crate) const MAX_DESKTOP_ID: usize = 255;

/// Adds an app of `apps` to the sidebar, found by its desktop file id: an
/// app the catalog knows the way the workshop adds it, any other with the
/// command of its desktop entry. An app that starts at login opens in its
/// own window, as it already runs.
pub(crate) async fn add_local_app(
    hub: &Hub,
    apps: &[local_apps::LocalApp],
    catalog: Vec<Entry>,
    desktop_id: &str,
) -> Result<Installed, String> {
    let app = (desktop_id.len() <= MAX_DESKTOP_ID)
        .then(|| apps.iter().find(|a| a.desktop_id == desktop_id))
        .flatten()
        .filter(|a| !is_own_tool(hub, a))
        .ok_or("this is not an app on this computer")?;
    if let Some(r) = tools::load_all(&hub.tools_dir)
        .iter()
        .find(|r| local_apps::same_app(&r.entry, app))
    {
        return Err(format!("{} is already in tuxhub", r.entry.name));
    }
    let mut inst = match local_apps::catalog_entry(&catalog, &app.source) {
        Some(i) => {
            let id = catalog[i].id.clone();
            adopt_entry(hub, catalog, &id).await?
        }
        None => {
            let entry = local_apps::local_entry(&with_origin(hub, app).await?);
            if tools::load(&hub.tools_dir, &entry.id).is_ok() {
                return Err(format!("{} is already in tuxhub", entry.name));
            }
            tools::adopt(&hub.tools_dir, &hub.programs, &entry).await?
        }
    };
    // An app that starts at login already runs; one whose run state tuxhub
    // can't tell (a script or shared launcher) can't start in the hub.
    if app.autostart || tools::script_program(&inst) || tools::shared_launcher(&inst) {
        inst.window = tools::WindowMode::Own;
        tools::save(&hub.tools_dir, &inst)?;
    }
    Ok(inst)
}

/// `app` with the remote of its Flatpak, asked again when flatpak did not
/// name it when the list was read. A Flatpak that is installed but whose
/// remote flatpak still does not name is refused: added as a program tuxhub
/// only starts, it would never be updated.
pub(crate) async fn with_origin(
    hub: &Hub,
    app: &local_apps::LocalApp,
) -> Result<local_apps::LocalApp, String> {
    let mut app = app.clone();
    if let local_apps::LocalSource::Flatpak {
        flatpak_id,
        installations,
        origin: origin @ None,
    } = &mut app.source
        && let Some(&installation) = installations.first()
    {
        match hub.programs.flatpak_origin(flatpak_id, installation).await {
            Some((true, Some(remote))) => *origin = Some(remote),
            Some((true, None)) => {
                return Err(format!(
                    "flatpak did not tell where {} was installed from; try again",
                    app.name
                ));
            }
            // Not there or no answer: it is only started, as before.
            _ => {}
        }
    }
    Ok(app)
}

/// Prefix of a sidebar id that names a start menu entry, not a tool.
pub(crate) const DESKTOP_PREFIX: &str = "desktop:";

pub(crate) fn sidebar_file(hub: &Hub) -> PathBuf {
    sidebar::path(hub.hub_settings_path.parent().unwrap_or(Path::new(".")))
}

/// Whether a record has a `tool.json` of tuxhub; announced tools have none.
pub(crate) fn has_record(hub: &Hub, id: &str) -> bool {
    hub.tools_dir.join(id).join("tool.json").is_file()
}

/// The saved sidebar and the ids of the pinned tools in their order.
pub(crate) fn sidebar_state(hub: &Hub, records: &[Installed]) -> (sidebar::Sidebar, Vec<String>) {
    let saved = sidebar::load(&sidebar_file(hub));
    let base = saved.clone().unwrap_or_default();
    let pinned: Vec<(String, String)> = records
        .iter()
        .filter(|r| r.pinned && !base.hidden.contains(&r.entry.id))
        // Tools shipped with tuxhub have their own place (System).
        .filter(|r| !matches!(r.entry.source, Source::Builtin))
        .map(|r| (r.entry.id.clone(), r.entry.name.clone()))
        .collect();
    let order = sidebar::arrange(saved.as_ref().map(|s| s.order.as_slice()), &pinned);
    (base, order)
}

/// The pinned tools, top first.
#[cfg(all(test, unix))]
pub(crate) fn current_order(hub: &Hub) -> Vec<String> {
    sidebar_state(hub, &tools::load_all(&hub.tools_dir)).1
}

/// What a sidebar id from the user interface stands for, checked against the
/// current records and apps before anything changes.
pub(crate) enum PinTarget<'a> {
    Tool(String),
    App(&'a local_apps::LocalApp),
}

pub(crate) fn pin_target<'a>(
    hub: &Hub,
    apps: &'a [local_apps::LocalApp],
    records: &[Installed],
    id: &str,
) -> Result<PinTarget<'a>, String> {
    if let Some(desktop_id) = id.strip_prefix(DESKTOP_PREFIX) {
        let app = (desktop_id.len() <= MAX_DESKTOP_ID)
            .then(|| apps.iter().find(|a| a.desktop_id == desktop_id))
            .flatten()
            .filter(|a| !is_own_tool(hub, a))
            .ok_or("this is not an app on this computer")?;
        // Already in tuxhub, also through another start menu entry.
        return Ok(
            match records.iter().find(|r| local_apps::same_app(&r.entry, app)) {
                Some(r) => PinTarget::Tool(r.entry.id.clone()),
                None => PinTarget::App(app),
            },
        );
    }
    let record = records
        .iter()
        .find(|r| r.entry.id == id)
        .ok_or_else(|| "unknown tool".to_string())?;
    if matches!(record.entry.source, Source::Builtin) {
        return Err(format!("{} is part of tuxhub", record.entry.name));
    }
    Ok(PinTarget::Tool(record.entry.id.clone()))
}

/// Pins tools (by id) and apps of this computer (`desktop:<desktop id>`, a
/// record is made the way the installed apps add one) at `at`, in the given
/// order. Pinned ones stay where they are. All ids are checked first: one
/// that is not known changes nothing. Returns the new order.
pub(crate) async fn pin_tools(
    hub: &Hub,
    apps: &[local_apps::LocalApp],
    catalog: Vec<Entry>,
    ids: &[String],
    at: Option<usize>,
) -> Result<Vec<String>, String> {
    let records = tools::load_all(&hub.tools_dir);
    let targets = ids
        .iter()
        .map(|id| pin_target(hub, apps, &records, id))
        .collect::<Result<Vec<_>, _>>()?;
    let before = sidebar_state(hub, &records).1;
    let mut pinned = Vec::new();
    let mut unhide = Vec::new();
    for target in targets {
        let id = match target {
            PinTarget::Tool(id) => id,
            PinTarget::App(app) => {
                // Two entries of one app in one call: the first made the record.
                let now = tools::load_all(&hub.tools_dir);
                match now.iter().find(|r| local_apps::same_app(&r.entry, app)) {
                    Some(r) => r.entry.id.clone(),
                    None => {
                        add_local_app(hub, apps, catalog.clone(), &app.desktop_id)
                            .await?
                            .entry
                            .id
                    }
                }
            }
        };
        if has_record(hub, &id) {
            let mut inst = tools::load(&hub.tools_dir, &id)?;
            if !inst.pinned {
                inst.pinned = true;
                tools::save(&hub.tools_dir, &inst)?;
            }
        }
        unhide.push(id.clone());
        if !pinned.contains(&id) {
            pinned.push(id);
        }
    }
    // Read again under the lock: another change may have saved meanwhile.
    let _lock = hub.sidebar_lock.lock().unwrap();
    let records = tools::load_all(&hub.tools_dir);
    let (mut saved, mut order) = sidebar_state(hub, &records);
    saved.hidden.retain(|h| !unhide.contains(h));
    // New ones go to `at`; pinned ones stay where they are.
    let fresh: Vec<String> = pinned
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();
    order.retain(|o| !fresh.contains(o));
    sidebar::insert(&mut order, &fresh, at);
    saved.order = order.clone();
    sidebar::save(&sidebar_file(hub), &saved)?;
    Ok(order)
}

/// Takes a tool out of the sidebar: an adopted app is forgotten (it stays on
/// the computer), a tool tuxhub installed stays installed with its settings.
pub(crate) async fn unpin(app: &AppHandle, hub: &Hub, id: &str) -> Result<Vec<String>, String> {
    let records = tools::load_all(&hub.tools_dir);
    let inst = records
        .iter()
        .find(|r| r.entry.id == id)
        .ok_or("unknown tool")?;
    // It leaves the hub's view; a background service keeps running.
    embed::stop(app, id).await;
    if inst.adopted {
        hub.runtime.stop(id).await;
        updates::forget(app, id);
    }
    unpin_tool(hub, id)
}

pub(crate) fn unpin_tool(hub: &Hub, id: &str) -> Result<Vec<String>, String> {
    let _lock = hub.sidebar_lock.lock().unwrap();
    let records = tools::load_all(&hub.tools_dir);
    let inst = records
        .iter()
        .find(|r| r.entry.id == id)
        .ok_or("unknown tool")?;
    let (mut saved, mut order) = sidebar_state(hub, &records);
    if inst.adopted {
        forget(hub, id)?;
    } else if has_record(hub, id) {
        let mut inst = inst.clone();
        inst.pinned = false;
        tools::save(&hub.tools_dir, &inst)?;
    } else if !saved.hidden.iter().any(|h| h == id) {
        saved.hidden.push(id.to_string());
    }
    order.retain(|o| o != id);
    saved.order = order.clone();
    sidebar::save(&sidebar_file(hub), &saved)?;
    Ok(order)
}

/// Saves a new order of the pinned tools; it must name each of them once.
pub(crate) fn set_sidebar_order(hub: &Hub, order: &[String]) -> Result<(), String> {
    let _lock = hub.sidebar_lock.lock().unwrap();
    let (mut saved, current) = sidebar_state(hub, &tools::load_all(&hub.tools_dir));
    sidebar::check_order(&current, order)?;
    saved.order = order.to_vec();
    sidebar::save(&sidebar_file(hub), &saved)
}

#[tauri::command]
pub(crate) async fn sidebar_pin(
    app: AppHandle,
    ids: Vec<String>,
    at: Option<usize>,
) -> Result<Vec<String>, String> {
    let hub = app.state::<Hub>();
    let catalog = local_catalog();
    // The list the user chose from; usually cached, so nothing is scanned.
    let apps = local_apps::list_cached(&hub.local_apps, &hub.programs, &catalog).await;
    let order = pin_tools(&hub, &apps, catalog, &ids, at).await?;
    hub_apps::send_all(&app);
    shortcuts::rebind(app.clone());
    start_background_tools(app).await;
    Ok(order)
}

#[tauri::command]
pub(crate) async fn sidebar_unpin(app: AppHandle, id: String) -> Result<Vec<String>, String> {
    let hub = app.state::<Hub>();
    let order = unpin(&app, &hub, &id).await?;
    hub_apps::send_all(&app);
    shortcuts::rebind(app.clone());
    Ok(order)
}

#[tauri::command]
pub(crate) fn sidebar_set_order(app: AppHandle, order: Vec<String>) -> Result<(), String> {
    set_sidebar_order(&app.state::<Hub>(), &order)?;
    hub_apps::send_all(&app);
    Ok(())
}
