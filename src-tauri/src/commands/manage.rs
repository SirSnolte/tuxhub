//! Settings, actions and removal of a tool, and its live interface.

use crate::*;

#[tauri::command]
pub(crate) async fn tool_uninstall(
    app: AppHandle,
    id: String,
    packages: Vec<String>,
) -> Result<(), String> {
    let hub = app.state::<Hub>();
    let inst = tools::load(&hub.tools_dir, &id)?;
    // Before anything is stopped: an app tuxhub may not remove keeps running.
    tools::check_removable(&inst)?;
    let preview = commands::installed::tool_preview(&hub, &id).await;
    local_remove::confirmed(&preview, &packages, &inst.entry.name)?;
    hub.runtime.stop(&id).await;
    embed::stop(&app, &id).await;
    quit_app(&hub, &inst, QUIT_WAIT).await?;
    tools::uninstall(&hub.tools_dir, &hub.programs, &inst).await?;
    remove_tool_data(&hub, &id);
    updates::forget(&app, &id);
    shortcuts::rebind(app.clone());
    Ok(())
}

/// Removes the settings and hotkeys tuxhub keeps for a tool.
pub(crate) fn remove_tool_data(hub: &Hub, id: &str) {
    let _ = std::fs::remove_file(hub.settings_path(id));
    let _ = std::fs::remove_file(hub.dyn_shortcuts_path(id));
}

/// Removes a Flatpak or system package tool from tuxhub only: its app stays
/// on this computer and nothing is run.
pub(crate) fn forget(hub: &Hub, id: &str) -> Result<(), String> {
    let inst = tools::load(&hub.tools_dir, id)?;
    let dir = hub.tools_dir.join(id);
    if !matches!(
        inst.entry.source,
        Source::Flatpak { .. }
            | Source::SystemPackage { .. }
            | Source::DistroPackage { .. }
            | Source::Launcher { .. }
    ) || !dir.join("tool.json").is_file()
    {
        return Err(format!(
            "{} can only be uninstalled, not just removed from tuxhub",
            inst.entry.name
        ));
    }
    std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    remove_tool_data(hub, id);
    Ok(())
}

#[tauri::command]
pub(crate) async fn tool_forget(app: AppHandle, id: String) -> Result<(), String> {
    let hub = app.state::<Hub>();
    hub.runtime.stop(&id).await;
    embed::stop(&app, &id).await;
    forget(&hub, &id)?;
    updates::forget(&app, &id);
    shortcuts::rebind(app.clone());
    Ok(())
}

/// Removes the user copy of a Flatpak that is also installed system-wide.
/// tuxhub then uses the system installation; settings and hotkeys stay.
pub(crate) async fn remove_copy(hub: &Hub, id: &str) -> Result<(), String> {
    let mut inst = tools::load(&hub.tools_dir, id)?;
    let Source::Flatpak { flatpak_id, .. } = &inst.entry.source else {
        return Err(format!("{} is not a Flatpak", inst.entry.name));
    };
    let flatpak_id = flatpak_id.clone();
    if tools::detect(&inst.entry, &hub.programs)
        .await
        .flatpak
        .len()
        < 2
    {
        return Err(format!("{} is installed only once", inst.entry.name));
    }
    tools::flatpak_uninstall(&hub.programs, &flatpak_id, tools::Installation::User).await?;
    inst.installation = tools::Installation::System;
    inst.adopted = true;
    tools::save(&hub.tools_dir, &inst)
}

#[tauri::command]
pub(crate) async fn tool_remove_copy(app: AppHandle, id: String) -> Result<(), String> {
    let hub = app.state::<Hub>();
    let inst = tools::load(&hub.tools_dir, &id)?;
    embed::stop(&app, &id).await;
    quit_app(&hub, &inst, QUIT_WAIT).await?;
    remove_copy(&hub, &id).await
}

/// Keeps both Flatpak installations: the hint about the copy stays hidden.
pub(crate) fn dismiss_duplicate(hub: &Hub, id: &str) -> Result<(), String> {
    let mut inst = tools::load(&hub.tools_dir, id)?;
    if !matches!(inst.entry.source, Source::Flatpak { .. }) {
        return Err(format!("{} is not a Flatpak", inst.entry.name));
    }
    inst.duplicate_dismissed = true;
    tools::save(&hub.tools_dir, &inst)
}

#[tauri::command]
pub(crate) fn tool_dismiss_duplicate(app: AppHandle, id: String) -> Result<(), String> {
    dismiss_duplicate(&app.state::<Hub>(), &id)
}

#[tauri::command]
pub(crate) async fn tool_check_update(
    app: AppHandle,
    id: String,
) -> Result<Option<String>, String> {
    let hub = app.state::<Hub>();
    let inst = tools::load(&hub.tools_dir, &id)?;
    tools::check_update(&inst, &hub.programs).await
}

#[tauri::command]
pub(crate) fn tool_link_local(app: AppHandle, path: String) -> Result<String, String> {
    let hub = app.state::<Hub>();
    let inst = tools::link_local(&hub.tools_dir, Path::new(&path))?;
    shortcuts::rebind(app.clone());
    tauri::async_runtime::spawn(start_background_tools(app));
    Ok(inst.entry.id)
}

#[tauri::command]
pub(crate) fn get_settings(app: AppHandle, id: String) -> Result<Map<String, Value>, String> {
    let hub = app.state::<Hub>();
    let (_, m) = hub.load(&id)?;
    Ok(hub.settings(&id, &m))
}

#[tauri::command]
pub(crate) async fn save_settings(
    app: AppHandle,
    id: String,
    values: Map<String, Value>,
) -> Result<(), String> {
    let hub = app.state::<Hub>();
    let (_, m) = hub.load(&id)?;
    let mut merged = hub.settings(&id, &m);
    for (k, v) in values {
        if merged.contains_key(&k) {
            merged.insert(k, v);
        }
    }
    std::fs::write(
        hub.settings_path(&id),
        serde_json::to_string_pretty(&merged).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    if hub.runtime.is_running(&id).await {
        hub.runtime
            .call(&id, "configure", Value::Object(merged))
            .await?;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn tool_action(
    app: AppHandle,
    id: String,
    action: String,
) -> Result<Value, String> {
    run_action(&app, &id, &action).await
}

/// Generic RPC call, used by tool interfaces through the JavaScript bridge.
#[tauri::command]
pub(crate) async fn tool_call(
    app: AppHandle,
    id: String,
    method: String,
    params: Value,
) -> Result<Value, String> {
    let hub = app.state::<Hub>();
    if hub.load(&id)?.1.is_live() {
        return call_on(&hub, &id, &method, params).await;
    }
    ensure_rpc(&app, &id).await?;
    hub.runtime.call(&id, &method, params).await
}

#[tauri::command]
pub(crate) async fn tool_stop(app: AppHandle, id: String) {
    app.state::<Hub>().runtime.stop(&id).await;
}

/// The live interface is only used for installed tools with `live = true`.
pub(crate) fn live_tool(hub: &Hub, id: &str) -> Result<(), live::LiveError> {
    match hub.load(id) {
        Ok((_, m)) if m.is_live() => Ok(()),
        _ => Err(live::LiveError::new(
            "not-live",
            format!("{id} has no live interface"),
        )),
    }
}

/// Languages the interface asks the application for.
pub(crate) fn live_locale(locale: &str) -> &'static str {
    if locale == "de" { "de" } else { "en" }
}

#[tauri::command]
pub(crate) async fn live_status(
    app: AppHandle,
    id: String,
    locale: String,
) -> Result<live::Status, live::LiveError> {
    let hub = app.state::<Hub>();
    live_tool(&hub, &id)?;
    Ok(hub.live.status(&id, live_locale(&locale)).await)
}

#[tauri::command]
pub(crate) async fn live_schema(
    app: AppHandle,
    id: String,
    locale: String,
) -> Result<live::Schema, live::LiveError> {
    let hub = app.state::<Hub>();
    live_tool(&hub, &id)?;
    hub.live.schema(&id, live_locale(&locale)).await
}

#[tauri::command]
pub(crate) async fn live_get(
    app: AppHandle,
    id: String,
) -> Result<Map<String, Value>, live::LiveError> {
    let hub = app.state::<Hub>();
    live_tool(&hub, &id)?;
    hub.live.values(&id).await
}

#[tauri::command]
pub(crate) async fn live_set(
    app: AppHandle,
    id: String,
    key: String,
    value: Value,
) -> Result<Value, live::LiveError> {
    let hub = app.state::<Hub>();
    live_tool(&hub, &id)?;
    hub.live.set(&id, &key, &value).await
}

/// A request of tuxhub's own menu for an application; only the methods of
/// `live::menu_call` pass.
#[tauri::command]
pub(crate) async fn live_call(
    app: AppHandle,
    id: String,
    method: String,
    params: Value,
) -> Result<Value, live::LiveError> {
    let hub = app.state::<Hub>();
    live_tool(&hub, &id)?;
    live::menu_call(&method, &params)?;
    hub.live.call(&id, &method, params).await
}

#[tauri::command]
pub(crate) async fn live_action(
    app: AppHandle,
    id: String,
    action: String,
) -> Result<Value, live::LiveError> {
    let hub = app.state::<Hub>();
    live_tool(&hub, &id)?;
    hub.live.action(&id, &action).await
}
