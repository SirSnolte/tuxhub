//! The workshop: its list of tools and the page of each.

use crate::*;

pub(crate) fn parse_workshop(s: &str) -> Result<Vec<Entry>, String> {
    let entries: Vec<Entry> =
        serde_json::from_str(s).map_err(|e| format!("invalid workshop index: {e}"))?;
    Ok(entries
        .into_iter()
        .map(|e| e.for_platform(tools::Platform::current()))
        .filter(|e| match e.validate() {
            Ok(()) => true,
            Err(err) => {
                eprintln!("skipping workshop entry: {err}");
                false
            }
        })
        .collect())
}

/// Loads the workshop index from the repository, otherwise the bundled copy.
pub(crate) async fn workshop_entries() -> (Vec<Entry>, bool) {
    if !cfg!(debug_assertions)
        && let Ok(s) = github::raw_file(WORKSHOP_REPO, WORKSHOP_PATH).await
        && let Ok(entries) = parse_workshop(&s)
    {
        return (entries, true);
    }
    (parse_workshop(WORKSHOP_BUNDLED).unwrap_or_default(), false)
}

#[derive(Serialize)]
pub(crate) struct WorkshopView {
    pub(crate) entries: Vec<WorkshopItem>,
    pub(crate) live: bool,
}

#[derive(Serialize)]
pub(crate) struct WorkshopItem {
    pub(crate) entry: Entry,
    pub(crate) installed: bool,
    /// Installed and shown in the sidebar.
    pub(crate) pinned: bool,
    /// On this computer, but not in tuxhub: it can be added to the sidebar.
    pub(crate) present: bool,
    /// How deeply tuxhub integrates the app; none when the workshop does
    /// not say and the app is not installed.
    pub(crate) integration: Option<tools::Integration>,
    /// The app installs on this computer's operating system.
    pub(crate) supported: bool,
    /// The systems the app runs on.
    pub(crate) platforms: Vec<tools::Platform>,
}

/// The workshop entries with their state. Installations are looked for side
/// by side, so a hanging query delays the list by the timeout at most.
pub(crate) async fn workshop_items(hub: &Hub, entries: Vec<Entry>) -> Vec<WorkshopItem> {
    let records = tools::load_all(&hub.tools_dir);
    // Tools shipped with tuxhub are never offered, also when an older index
    // still lists them.
    let entries: Vec<Entry> = entries
        .into_iter()
        .filter(|e| {
            !records
                .iter()
                .any(|r| r.entry.id == e.id && matches!(r.entry.source, Source::Builtin))
        })
        .collect();
    let pinned = sidebar_state(hub, &records).1;
    let installed: Vec<String> = records.iter().map(|t| t.entry.id.clone()).collect();
    let present = futures_util::future::join_all(entries.iter().map(|e| async {
        e.supports(tools::Platform::current())
            && !installed.contains(&e.id)
            && tools::detect(e, &hub.programs).await.any()
    }))
    .await;
    entries
        .into_iter()
        .zip(present)
        .map(|(entry, present)| {
            let record = records.iter().find(|t| t.entry.id == entry.id);
            WorkshopItem {
                installed: record.is_some(),
                pinned: pinned.contains(&entry.id),
                integration: workshop_integration(&hub.tools_dir, &entry, record),
                present,
                supported: entry.supports(tools::Platform::current()),
                platforms: entry.listed_platforms(),
                entry,
            }
        })
        .collect()
}

/// The integration a workshop card shows: the installed app's manifest
/// wins over what the workshop says.
pub(crate) fn workshop_integration(
    tools_dir: &Path,
    entry: &Entry,
    installed: Option<&Installed>,
) -> Option<tools::Integration> {
    let Some(inst) = installed else {
        return entry.integration;
    };
    let actual = tools::integration_of(&inst.manifest(tools_dir));
    if let Some(listed) = entry.integration
        && listed != actual
    {
        eprintln!(
            "{}: the workshop says {listed:?}, the installed app is {actual:?}",
            entry.id
        );
    }
    Some(actual)
}

#[tauri::command]
pub(crate) async fn workshop_list(app: AppHandle) -> WorkshopView {
    let (entries, live) = workshop_entries().await;
    tools::refresh_entries(&app.state::<Hub>().tools_dir, &entries);
    WorkshopView {
        entries: workshop_items(&app.state::<Hub>(), entries).await,
        live,
    }
}

#[tauri::command]
pub(crate) async fn workshop_readme(repo: String) -> Result<String, String> {
    github::readme(&repo).await
}
