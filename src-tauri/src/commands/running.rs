//! The list of tools, and starting and quitting them.

use crate::*;

#[derive(Serialize)]
pub(crate) struct ToolView {
    pub(crate) entry: Entry,
    pub(crate) version: Option<String>,
    pub(crate) manifest: Manifest,
    pub(crate) level: u8,
    pub(crate) running: bool,
    /// The application of a tool that tuxhub only starts and stops
    /// (`embed = false`) is running.
    pub(crate) app_running: bool,
    pub(crate) can_launch: bool,
    /// Folder of the tool on disk (not for Flatpaks)
    pub(crate) path: Option<String>,
    /// The app was on this computer before; tuxhub only added it.
    pub(crate) adopted: bool,
    /// The Flatpak installation tuxhub uses.
    pub(crate) installation: tools::Installation,
    /// The app is no longer installed on this computer.
    pub(crate) missing: bool,
    /// The Flatpak is installed for the user and system-wide, and the user
    /// has not chosen to keep both.
    pub(crate) duplicate: bool,
    /// How deeply tuxhub integrates the app.
    pub(crate) integration: tools::Integration,
    /// Where an embedded app runs when it is started.
    pub(crate) window: tools::WindowMode,
    /// The app was on this computer before and starts at login.
    pub(crate) autostart: bool,
}

#[tauri::command]
pub(crate) async fn tool_list(app: AppHandle) -> Vec<ToolView> {
    tool_views(&app.state::<Hub>()).await
}

/// The tools of the sidebar, in its order.
pub(crate) async fn tool_views(hub: &Hub) -> Vec<ToolView> {
    let all = tools::load_all(&hub.tools_dir);
    let order = sidebar_state(hub, &all).1;
    let mut installed: Vec<Installed> = order
        .iter()
        .filter_map(|id| all.iter().find(|r| r.entry.id == *id).cloned())
        .collect();
    let states = futures_util::future::join_all(
        installed
            .iter_mut()
            .map(|inst| tools::check_installation(&hub.tools_dir, &hub.programs, inst)),
    )
    .await;
    let mut out = Vec::new();
    for (inst, state) in installed.into_iter().zip(states) {
        let manifest = inst.manifest(&hub.tools_dir);
        out.push(ToolView {
            adopted: inst.adopted,
            installation: inst.installation,
            missing: state.missing,
            duplicate: state.duplicate,
            running: hub.runtime.is_running(inst.id()).await,
            app_running: app_is_running(hub, &inst).await,
            level: manifest.level(),
            can_launch: can_launch(&inst, &manifest),
            integration: tools::integration_of(&manifest),
            window: inst.window,
            autostart: inst.adopted && starts_at_login(&inst, &hub.autostart_dir),
            path: inst
                .root_dir(&hub.tools_dir)
                .map(|p| p.to_string_lossy().into_owned()),
            version: inst.version.clone().or_else(|| manifest.version.clone()),
            entry: inst.entry,
            manifest,
        });
    }
    out
}

/// Whether an autostart entry starts the app: found by its Flatpak ID, or
/// by the program of its start command.
pub(crate) fn starts_at_login(inst: &Installed, autostart_dir: &Path) -> bool {
    match &inst.entry.source {
        Source::Flatpak { flatpak_id, .. } => {
            local_apps::autostart_starts(Some(flatpak_id), None, autostart_dir)
        }
        Source::DistroPackage { command, .. } | Source::Launcher { command, .. } => {
            local_apps::autostart_starts(None, command.first().map(String::as_str), autostart_dir)
        }
        _ => false,
    }
}

/// Whether tuxhub can start the tool as an application.
pub(crate) fn can_launch(inst: &Installed, manifest: &Manifest) -> bool {
    manifest.run.is_some()
        || inst.detected_run.is_some()
        || matches!(
            inst.entry.source,
            Source::Flatpak { .. }
                | Source::SystemPackage { .. }
                | Source::DistroPackage { .. }
                | Source::Launcher { .. }
        )
}

/// Whether the app has the "In tuxhub / Own window" toggle: an app that runs
/// per xpra, recorded by tuxhub (an announced tool has no record to keep it).
pub(crate) fn has_window_toggle(inst: &Installed, manifest: &Manifest) -> bool {
    cfg!(unix)
        && tools::integration_of(manifest) == tools::Integration::Embedded
        && manifest.level() == 0
        && can_launch(inst, manifest)
        && !matches!(inst.entry.source, Source::External { .. })
}

/// Stores where an embedded app runs. Starts and stops nothing.
pub(crate) fn set_window(hub: &Hub, id: &str, mode: &str) -> Result<(), String> {
    let mode: tools::WindowMode = serde_json::from_value(Value::String(mode.into()))
        .map_err(|_| format!("unknown window mode {mode:?}"))?;
    let mut inst = tools::load(&hub.tools_dir, id)?;
    if !has_window_toggle(&inst, &inst.manifest(&hub.tools_dir)) {
        return Err(format!("{} always runs the same way", inst.entry.name));
    }
    inst.window = mode;
    tools::save(&hub.tools_dir, &inst)
}

#[tauri::command]
pub(crate) fn tool_set_window(app: AppHandle, id: String, mode: String) -> Result<(), String> {
    set_window(&app.state::<Hub>(), &id, &mode)
}

/// Whether and where an app runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RunState {
    Stopped,
    /// Inside tuxhub (xpra session).
    Hub,
    /// In its own window, or a socket app.
    Own,
    /// It could not be found out (flatpak did not answer).
    Unknown,
}

/// Where the app runs; `in_hub`: tuxhub shows it in an xpra session.
pub(crate) async fn run_state(hub: &Hub, in_hub: bool, inst: &Installed) -> RunState {
    if in_hub {
        return RunState::Hub;
    }
    // Its processes cannot be told from others that run the same launcher,
    // and a script runs as its interpreter, not as its own program.
    if tools::shared_launcher(inst) || tools::script_program(inst) {
        return RunState::Unknown;
    }
    if let Source::Flatpak { flatpak_id, .. } = &inst.entry.source
        && !inst.manifest(&hub.tools_dir).is_live()
    {
        return match tools::flatpak_running(&hub.programs, flatpak_id).await {
            Some(true) => RunState::Own,
            Some(false) => RunState::Stopped,
            None => RunState::Unknown,
        };
    }
    // A service from the `[live]` section runs without a window; it is not
    // the app the user would lose work in.
    if window_is_open(hub, inst).await {
        RunState::Own
    } else {
        RunState::Stopped
    }
}

#[tauri::command]
pub(crate) async fn tool_run_state(app: AppHandle, id: String) -> Result<RunState, String> {
    let hub = app.state::<Hub>();
    let inst = tools::load(&hub.tools_dir, &id)?;
    let in_hub = embed::status(&app, &id).await.is_some();
    Ok(run_state(&hub, in_hub, &inst).await)
}

/// Whether the application of a tool that tuxhub only starts and stops, or
/// one with a live interface, is running, also when it was started outside
/// tuxhub.
pub(crate) async fn app_is_running(hub: &Hub, inst: &tools::Installed) -> bool {
    tools::app_running(&hub.tools_dir, inst)
        || (inst.manifest(&hub.tools_dir).is_live() && hub.live.running(inst.id()).await)
}

/// Whether the tool's own window already runs, so "Open own window" has
/// nothing to start. A service from the `[live]` section runs without a
/// window, so only `live = true` counts its socket as the open app.
pub(crate) async fn window_is_open(hub: &Hub, inst: &tools::Installed) -> bool {
    let manifest = inst.manifest(&hub.tools_dir);
    tools::app_running(&hub.tools_dir, inst)
        || (manifest.is_live()
            && manifest.live_start().is_none()
            && hub.live.running(inst.id()).await)
}

/// Quits the application: a live application with `quit` first, and with
/// SIGTERM when it is still running after `wait`.
pub(crate) async fn quit_app(
    hub: &Hub,
    inst: &tools::Installed,
    wait: std::time::Duration,
) -> Result<(), String> {
    let id = inst.id();
    let program = tools::app_program(&hub.tools_dir, inst);
    let deadline = tokio::time::Instant::now() + wait;
    let asked = inst.manifest(&hub.tools_dir).is_live() && hub.live.running(id).await;
    let quitting = asked && hub.live.quit(id, wait).await;
    let Some(program) = program else {
        return if asked && !quitting {
            Err(format!("{} did not quit", inst.entry.name))
        } else {
            Ok(())
        };
    };
    // The application stops listening first and may still save its settings:
    // give it the rest of the time before ending it.
    while quitting
        && !tools::processes(&program).is_empty()
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    tools::quit(&program).await
}

/// Quits the running app the user asked to quit (or to update): like
/// [`quit_app`], and a Flatpak with `flatpak kill`.
pub(crate) async fn quit_running(
    hub: &Hub,
    inst: &tools::Installed,
    wait: std::time::Duration,
) -> Result<(), String> {
    if let Source::Flatpak { flatpak_id, .. } = &inst.entry.source
        && !inst.manifest(&hub.tools_dir).is_live()
    {
        return tools::flatpak_kill(&hub.programs, flatpak_id, wait).await;
    }
    quit_app(hub, inst, wait).await
}

/// Starts the app in its own window; `false` when it already runs and
/// nothing was started. An application that tuxhub only starts and stops
/// runs once. An app added from this computer starts anyway: it finds its
/// running instance and raises its window.
pub(crate) async fn launch_tool(hub: &Hub, inst: &Installed) -> Result<bool, String> {
    let added = inst.adopted
        && matches!(
            inst.entry.source,
            Source::DistroPackage { .. } | Source::Launcher { .. }
        );
    if !added && window_is_open(hub, inst).await {
        return Ok(false);
    }
    tools::launch(&hub.tools_dir, inst)?;
    Ok(true)
}

#[tauri::command]
pub(crate) async fn tool_launch(app: AppHandle, id: String) -> Result<bool, String> {
    let hub = app.state::<Hub>();
    let inst = tools::load(&hub.tools_dir, &id)?;
    launch_tool(&hub, &inst).await
}

#[tauri::command]
pub(crate) async fn tool_app_running(app: AppHandle, id: String) -> Result<bool, String> {
    let hub = app.state::<Hub>();
    let inst = tools::load(&hub.tools_dir, &id)?;
    Ok(app_is_running(&hub, &inst).await)
}

/// Quits the application of a tool that tuxhub only starts and stops, or one
/// with a live interface.
#[tauri::command]
pub(crate) async fn tool_quit(app: AppHandle, id: String) -> Result<(), String> {
    let hub = app.state::<Hub>();
    let inst = tools::load(&hub.tools_dir, &id)?;
    quit_tool(&hub, &inst, QUIT_WAIT).await
}

/// Quits the app when tuxhub knows how ([`can_quit`]), waiting up to `wait`.
pub(crate) async fn quit_tool(
    hub: &Hub,
    inst: &Installed,
    wait: std::time::Duration,
) -> Result<(), String> {
    can_quit(hub, inst)?;
    quit_running(hub, inst, wait).await
}

/// Whether tuxhub knows how to quit the app: by its live interface, its own
/// program or as a Flatpak.
pub(crate) fn can_quit(hub: &Hub, inst: &Installed) -> Result<(), String> {
    if !inst.manifest(&hub.tools_dir).is_live()
        && tools::app_program(&hub.tools_dir, inst).is_none()
        && !matches!(inst.entry.source, Source::Flatpak { .. })
    {
        return Err(format!(
            "{} is not started and stopped by tuxhub",
            inst.id()
        ));
    }
    Ok(())
}
