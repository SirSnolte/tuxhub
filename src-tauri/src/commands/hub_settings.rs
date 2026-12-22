//! Settings, updates and shortcuts of tuxhub itself.

use crate::*;

#[tauri::command]
pub(crate) fn hub_settings_get(app: AppHandle) -> system::HubSettings {
    app.state::<Hub>().settings.lock().unwrap().clone()
}

#[tauri::command]
pub(crate) fn hub_settings_set(
    app: AppHandle,
    mut settings: system::HubSettings,
) -> Result<(), String> {
    let hub = app.state::<Hub>();
    settings.keep_workshop(&hub.settings.lock().unwrap());
    system::apply_autostart(&settings)?;
    settings
        .save(&hub.hub_settings_path)
        .map_err(|e| e.to_string())?;
    *hub.settings.lock().unwrap() = settings;
    Ok(())
}

/// Changes the saved hub settings with `change` and stores them.
pub(crate) fn change_settings(
    hub: &Hub,
    change: impl FnOnce(&mut system::HubSettings) -> Result<(), String>,
) -> Result<(), String> {
    let mut settings = hub.settings.lock().unwrap();
    let mut next = settings.clone();
    change(&mut next)?;
    next.save(&hub.hub_settings_path)
        .map_err(|e| e.to_string())?;
    *settings = next;
    Ok(())
}

/// The workshop area of an app; `None` goes back to the automatic one.
#[tauri::command]
pub(crate) fn app_area_set(
    app: AppHandle,
    desktop_id: String,
    area: Option<String>,
) -> Result<(), String> {
    change_settings(&app.state::<Hub>(), |s| s.set_area(&desktop_id, area))
}

/// The workshop's view (`grid`/`list`) and folded areas.
#[tauri::command]
pub(crate) fn workshop_prefs_set(
    app: AppHandle,
    view: String,
    collapsed: Vec<String>,
) -> Result<(), String> {
    change_settings(&app.state::<Hub>(), |s| {
        s.set_workshop_prefs(&view, collapsed)
    })
}

/// The version tuxhub was updated from, once per update.
#[tauri::command]
pub(crate) fn self_updated_from(app: AppHandle) -> Option<String> {
    app.state::<Hub>().updated_from.lock().unwrap().take()
}

#[tauri::command]
pub(crate) fn updates_list(app: AppHandle) -> std::collections::BTreeMap<String, String> {
    app.state::<Hub>().updates.lock().unwrap().clone()
}

#[tauri::command]
pub(crate) async fn updates_check(app: AppHandle) -> std::collections::BTreeMap<String, String> {
    updates::check_all(&app).await
}

/// This computer's operating system and what tuxhub can do there.
#[derive(Serialize)]
pub(crate) struct PlatformInfo {
    pub(crate) os: tools::Platform,
    /// Apps can run inside tuxhub (xpra, Linux only).
    pub(crate) embed: bool,
}

#[tauri::command]
pub(crate) fn platform_info() -> PlatformInfo {
    PlatformInfo {
        os: tools::Platform::current(),
        embed: cfg!(unix),
    }
}

#[tauri::command]
pub(crate) async fn shortcuts_configure() -> Result<(), String> {
    shortcuts::configure().await
}

#[tauri::command]
pub(crate) fn shortcut_status(app: AppHandle) -> shortcuts::Status {
    app.state::<Hub>().shortcuts.lock().unwrap().clone()
}
