//! Tools shown inside tuxhub: web pages and embedded windows.

use crate::*;

#[tauri::command]
pub(crate) async fn tool_web_status(app: AppHandle, id: String) -> Result<bool, String> {
    let url = webui::web_url(&app, &id)?;
    Ok(webui::reachable(&url).await)
}

#[tauri::command]
pub(crate) fn tool_web_window(app: AppHandle, id: String) -> Result<(), String> {
    let name = tools::load(&app.state::<Hub>().tools_dir, &id)?.entry.name;
    webui::open_window(&app, &id, &name)
}

#[tauri::command]
pub(crate) fn embed_missing() -> Option<String> {
    embed::missing()
}

/// Shows the app inside tuxhub. An app that runs outside tuxhub fails with
/// [`embed::RUNNING_OUTSIDE`]; with `restart` (the user's yes) it is quit
/// first and started here.
#[tauri::command]
pub(crate) async fn embed_start(
    app: AppHandle,
    id: String,
    restart: bool,
) -> Result<embed::EmbedInfo, String> {
    if !cfg!(unix) {
        return Err("apps run in their own window on this system".into());
    }
    let hub = app.state::<Hub>();
    let inst = tools::load(&hub.tools_dir, &id)?;
    embed::start(
        &app,
        &id,
        &inst.entry.name,
        inst.adopted,
        restart,
        || run_state(&hub, false, &inst),
        // An app like a daemon may need longer than `QUIT_WAIT` to quit.
        || quit_tool(&hub, &inst, embed::STOP_WAIT),
    )
    .await
}

#[tauri::command]
pub(crate) async fn embed_status(app: AppHandle, id: String) -> Option<embed::EmbedInfo> {
    embed::status(&app, &id).await
}

#[tauri::command]
pub(crate) async fn embed_stop(app: AppHandle, id: String) {
    embed::stop(&app, &id).await
}
