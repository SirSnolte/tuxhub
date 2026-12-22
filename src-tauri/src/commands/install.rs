//! Installing, updating and adopting tools.

use crate::*;

/// The result of an install or update: where the app ran before (the user
/// interface starts it there again) and why the update failed, if it did.
#[derive(Debug, Serialize)]
pub(crate) struct InstallOutcome {
    pub(crate) state: RunState,
    pub(crate) error: Option<String>,
}

/// Quits a running app, then updates it. Without `restart` (the user's yes
/// to quit and restart) a running app is left alone. When quitting fails,
/// nothing is updated; when the update fails, the old version stays and the
/// app is still to be started again.
pub(crate) async fn update_running<Q, QF, U, UF>(
    before: RunState,
    restart: bool,
    quit: Q,
    update: U,
) -> Result<InstallOutcome, String>
where
    Q: FnOnce() -> QF,
    QF: std::future::Future<Output = Result<(), String>>,
    U: FnOnce() -> UF,
    UF: std::future::Future<Output = Result<(), String>>,
{
    if before != RunState::Stopped {
        if !restart {
            return Err("the app is running; quit it before the update".into());
        }
        quit().await?;
    }
    Ok(InstallOutcome {
        state: before,
        error: update().await.err(),
    })
}

/// The record of an app that is updated where it is, never from the
/// workshop: a tool installed outside tuxhub, and any app adopted from this
/// computer (`local.*`), which only its own package manager updates.
/// Tools shipped with tuxhub are neither installed nor updated from the
/// store: tuxhub brings them along.
pub(crate) fn check_installable(existing: Option<&Installed>) -> Result<(), String> {
    match existing {
        Some(inst) if matches!(inst.entry.source, Source::Builtin) => {
            Err(format!("{} is part of tuxhub", inst.entry.name))
        }
        _ => Ok(()),
    }
}

pub(crate) fn updated_in_place(existing: Option<&Installed>) -> Option<&Installed> {
    existing.filter(|i| {
        local_apps::is_local_id(i.id())
            || matches!(
                i.entry.source,
                Source::External { .. } | Source::DistroPackage { .. } | Source::Launcher { .. }
            )
    })
}

/// Updates an app where it is (see [`updated_in_place`]): a Flatpak through
/// flatpak in its installation, a distribution package through its package
/// manager. An app without such a way, like a launcher, has no updates.
pub(crate) async fn update_in_place<R: tauri::Runtime>(
    app: &AppHandle<R>,
    hub: &Hub,
    inst: &Installed,
) -> Result<(), String> {
    match &inst.entry.source {
        Source::External { .. } => tools::update_external(app, inst).await,
        Source::DistroPackage { .. } => {
            tools::update_distro_package(&hub.tools_dir, &hub.programs, inst)
                .await
                .map(drop)
        }
        Source::Flatpak { .. } => {
            tools::update_flatpak(app, &hub.tools_dir, &hub.programs, inst, &inst.entry)
                .await
                .map(drop)
        }
        _ => Err(format!("{} has no updates in tuxhub", inst.entry.name)),
    }
}

/// Installs or updates a tool. A running app is quit first when `restart`
/// says the user agreed; the returned state tells where it ran.
#[tauri::command]
pub(crate) async fn tool_install(
    app: AppHandle,
    id: String,
    restart: bool,
) -> Result<InstallOutcome, String> {
    let hub = app.state::<Hub>();
    let existing = tools::load(&hub.tools_dir, &id).ok();
    check_installable(existing.as_ref())?;
    let in_place = updated_in_place(existing.as_ref());
    let entry = match in_place {
        Some(_) => None,
        None => {
            let (entries, _) = workshop_entries().await;
            Some(
                entries
                    .into_iter()
                    .find(|e| e.id == id)
                    .ok_or_else(|| format!("{id} is not in the store"))?,
            )
        }
    };
    let before = match &existing {
        Some(inst) => run_state(&hub, embed::status(&app, &id).await.is_some(), inst).await,
        None => RunState::Stopped,
    };
    let quit = || async {
        match (before, &existing) {
            (RunState::Hub, _) => embed::stop(&app, &id).await,
            (_, Some(inst)) => quit_running(&hub, inst, QUIT_WAIT).await?,
            _ => {}
        }
        Ok(())
    };
    let update = || async {
        // Background processes stop for the update and start again below.
        hub.runtime.stop(&id).await;
        embed::stop(&app, &id).await;
        match (in_place, &entry) {
            (Some(inst), _) => update_in_place(&app, &hub, inst).await?,
            (None, Some(entry)) => {
                install_entry(&app, &hub, entry).await?;
            }
            (None, None) => return Err(format!("{id} is not in the store")),
        }
        updates::forget(&app, &id);
        shortcuts::rebind(app.clone());
        Ok(())
    };
    let outcome = update_running(before, restart, quit, update).await;
    start_background_tools(app.clone()).await;
    hub_apps::send_all(&app);
    outcome
}

/// Installs or updates a workshop entry. An app that is already on this
/// computer but not in tuxhub is never installed a second time.
pub(crate) async fn install_entry<R: tauri::Runtime>(
    app: &AppHandle<R>,
    hub: &Hub,
    entry: &Entry,
) -> Result<Installed, String> {
    let platform = tools::Platform::current();
    if !entry.supports(platform) {
        return Err(format!("{} is not available on {platform}", entry.name));
    }
    let previous = tools::load(&hub.tools_dir, &entry.id).ok();
    let found = tools::detect(previous.as_ref().map_or(entry, |p| &p.entry), &hub.programs).await;
    match &previous {
        None if found.any() => {
            return Err(format!(
                "{} is already on this computer; add it to the sidebar",
                entry.name
            ));
        }
        // A Flatpak in tuxhub is updated where it is installed, never
        // installed a second time.
        Some(inst)
            if matches!(inst.entry.source, Source::Flatpak { .. }) && !found.flatpak.is_empty() =>
        {
            let mut inst = inst.clone();
            if !found.flatpak.contains(&inst.installation) {
                inst.installation = found.flatpak[0];
                inst.adopted = true;
            }
            return tools::update_flatpak(app, &hub.tools_dir, &hub.programs, &inst, entry).await;
        }
        _ => {}
    }
    let inst = tools::install(app, &hub.tools_dir, &hub.programs, entry).await?;
    record_after_install(hub, previous.as_ref(), found.package, inst)
}

/// Stores the record of a new installation with what it keeps from the
/// previous one (see [`carry_over`]).
pub(crate) fn record_after_install(
    hub: &Hub,
    previous: Option<&Installed>,
    present: bool,
    inst: Installed,
) -> Result<Installed, String> {
    let inst = carry_over(previous, present, inst);
    tools::save(&hub.tools_dir, &inst)?;
    Ok(inst)
}

/// The record after installing over `previous`: the update of a system
/// package that was on the computer before tuxhub stays adopted.
pub(crate) fn carry_over(
    previous: Option<&Installed>,
    present: bool,
    mut new: Installed,
) -> Installed {
    if let Some(p) = previous
        && p.adopted
        && present
        && matches!(new.entry.source, Source::SystemPackage { .. })
    {
        new.adopted = true;
    }
    if let Some(p) = previous {
        new.window = p.window;
        new.pinned = p.pinned;
    }
    new
}

/// Adds a workshop app that is already on this computer to the sidebar.
pub(crate) async fn adopt_entry(
    hub: &Hub,
    entries: Vec<Entry>,
    id: &str,
) -> Result<Installed, String> {
    let entry = entries
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| format!("{id} is not in the store"))?;
    // Also when it was added from the start menu under its own id.
    let records = tools::load_all(&hub.tools_dir);
    if records
        .iter()
        .any(|r| r.entry.id == id || local_apps::same_source(&r.entry.source, &entry.source))
    {
        return Err(format!("{} is already in tuxhub", entry.name));
    }
    tools::adopt(&hub.tools_dir, &hub.programs, &entry).await
}

#[tauri::command]
pub(crate) async fn tool_adopt(app: AppHandle, id: String) -> Result<(), String> {
    let (entries, _) = workshop_entries().await;
    adopt_entry(&app.state::<Hub>(), entries, &id).await?;
    hub_apps::send_all(&app);
    shortcuts::rebind(app.clone());
    start_background_tools(app).await;
    Ok(())
}
