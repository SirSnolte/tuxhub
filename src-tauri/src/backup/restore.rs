//! Restoring an opened backup: the preview the user ticks, and the run.
//!
//! The run is a list of tasks in the order of the spec: hub settings, tools
//! from the workshop, apps, then the settings of every item, the sidebar
//! last. Every task ends `done`, `skipped` or `failed`, or waits for an app
//! to close. Cancelling leaves what is done; running again (Retry) does only
//! what is open. Writing the same backup twice gives the same result.

use super::collect::{
    Candidate, Fetch, RECORDS, SIDEBAR_FILE, SOCKET_FILE, Selection, TRANSFER_TIMEOUT,
};
use super::format::{self, Item, Kind, Manifest, Method};
use super::install::{self, Installer, Outcome, Plan};
use super::paths::RootPath;
use super::paths::{self, Root, Roots};
use super::registry::{AppMap, BackupRegistry, Match};
use super::{BackupError, Result};
use crate::tools::{Entry, Installed, Platform, Source};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// An opened backup, unpacked into a private folder.
#[derive(Debug)]
pub struct Session {
    pub file: PathBuf,
    /// Unpacked files (0700), removed when the session ends.
    pub dir: PathBuf,
    pub manifest: Manifest,
    /// Groups whose files did not match their checksums.
    pub bad: BTreeSet<(String, String)>,
}

impl Session {
    pub fn group_dir(&self, key: &str, group: &str) -> PathBuf {
        self.dir.join(format::ITEMS).join(key).join(group)
    }

    pub fn source_os(&self) -> Platform {
        if self.manifest.source.os == "windows" {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// What is known about this computer when the preview is built.
#[derive(Debug, Default, Clone)]
pub struct Facts {
    /// Item keys whose app or tool is installed here.
    pub installed: BTreeSet<String>,
    /// Workshop id -> installed version.
    pub tool_versions: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PreviewGroup {
    pub id: String,
    pub label: String,
    pub description: String,
    pub method: Method,
    pub files: u64,
    pub bytes: u64,
    pub selected: bool,
    /// Why the group cannot be restored; it is off and cannot be ticked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<String>,
    /// Hints such as `script-stays-off`.
    pub badges: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PreviewItem {
    pub key: String,
    pub kind: Kind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub plan: Plan,
    pub selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<String>,
    /// `will-be-installed`, `already-installed`, `install-manually`, `find`,
    /// `tool-update-first`, `settings-not-known`, `backup-error`.
    pub badges: Vec<String>,
    pub groups: Vec<PreviewGroup>,
    /// The name to search for with "Find…".
    pub search: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Preview {
    pub file: String,
    pub created: String,
    pub source_os: String,
    pub source_host: String,
    pub hub: String,
    pub items: Vec<PreviewItem>,
}

fn label(map: &BTreeMap<String, String>, locale: &str, fallback: &str) -> String {
    map.get(locale)
        .or_else(|| map.get("en"))
        .or_else(|| map.values().next())
        .cloned()
        .unwrap_or_else(|| fallback.to_string())
}

/// `a` is newer than `b`, comparing dotted numbers (a leading `v` ignored).
pub fn version_newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split(['.', '-', '+'])
            .map_while(|p| p.parse().ok())
            .collect()
    };
    let (mut x, mut y) = (parts(a), parts(b));
    // An unknown version is never older: nothing is updated for it.
    if x.is_empty() || y.is_empty() {
        return false;
    }
    // `1.2` and `1.2.0` are the same version.
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x > y
}

fn os_name(os: Platform) -> &'static str {
    match os {
        Platform::Linux => "linux",
        Platform::Windows => "windows",
    }
}

/// The preview of `session` on `os`.
pub fn preview(
    session: &Session,
    os: Platform,
    app_map: &AppMap,
    facts: &Facts,
    registry: &BackupRegistry,
    locale: &str,
) -> Preview {
    let m = &session.manifest;
    let other_os = session.source_os() != os;
    let items = m
        .items
        .iter()
        .map(|item| {
            preview_item(
                session, item, os, other_os, app_map, facts, registry, locale,
            )
        })
        .collect();
    Preview {
        file: session.file.display().to_string(),
        created: m.created.clone(),
        source_os: m.source.os.clone(),
        source_host: m.source.host.clone(),
        hub: m.creator.hub.clone(),
        items,
    }
}

/// Whether a group can start something: scripts, automations, programs and
/// plugins of a tool, added folders, and settings of apps outside their
/// sandbox (MangoHud, for example, runs a command from its settings).
fn runs_programs(g: &format::Group) -> bool {
    matches!(
        g.id.as_str(),
        "scripts" | "automations" | "programs" | "plugins"
    ) || g.id.starts_with("custom-")
        || (g.method == Method::Paths
            && g.paths
                .iter()
                .any(|p| RootPath::parse(p).is_some_and(|p| p.root != Root::Flatpak)))
}

/// Label and description of a group in tuxhub's own words. `None` for the
/// groups only their tool knows.
fn own_texts(
    item: &Item,
    group: &format::Group,
    registry: &BackupRegistry,
    locale: &str,
) -> Option<(String, String)> {
    let listed = registry
        .groups_for(&match_of(item))
        .and_then(|groups| groups.iter().find(|g| g.id == group.id));
    if let Some(g) = listed {
        return Some((
            label(&g.label, locale, &g.id),
            label(&g.description, locale, ""),
        ));
    }
    let texts = super::collect::own_label(item.kind, &group.id)?;
    Some((label(&texts, locale, &group.id), String::new()))
}

#[allow(clippy::too_many_arguments)]
fn preview_item(
    session: &Session,
    item: &Item,
    os: Platform,
    other_os: bool,
    app_map: &AppMap,
    facts: &Facts,
    registry: &BackupRegistry,
    locale: &str,
) -> PreviewItem {
    let plan = install::plan(&item.install, os, app_map);
    let mut badges = vec![];
    let mut disabled = None;
    let runs_here = item.platforms.is_empty() || item.platforms.iter().any(|p| p == os_name(os));
    if item.kind != Kind::Hub && !runs_here {
        disabled = Some(format!("not-available-on-{}", os_name(os)));
    }
    let installed = facts.installed.contains(&item.key);
    match (&plan, item.kind) {
        (_, Kind::Hub) => {}
        (Plan::Workshop { id }, _) => match (facts.tool_versions.get(id), &item.version) {
            (Some(have), Some(want)) if version_newer(want, have) => {
                badges.push("tool-update-first".into())
            }
            (Some(_), _) => badges.push("already-installed".into()),
            (None, _) => badges.push("will-be-installed".into()),
        },
        (Plan::Manual, _) if installed => badges.push("already-installed".into()),
        (Plan::Manual, _) => badges.push("install-manually".into()),
        (Plan::Unknown, _) => {
            if disabled.is_none() {
                badges.push("find".into());
            }
        }
        _ if installed => badges.push("already-installed".into()),
        _ => badges.push("will-be-installed".into()),
    }
    if item.error.is_some() {
        badges.push("backup-error".into());
    }
    if item.kind == Kind::App && item.groups.is_empty() {
        badges.push("settings-not-known".into());
    }
    // The hub has nothing to install.
    let item_on = disabled.is_none() && (item.kind == Kind::Hub || plan != Plan::Unknown);
    let groups: Vec<PreviewGroup> = item
        .groups
        .iter()
        .map(|g| {
            let mut gb = vec![];
            let off = if disabled.is_some() {
                disabled.clone()
            } else if session.bad.contains(&(item.key.clone(), g.id.clone())) {
                Some("damaged".into())
            } else if g.error.is_some() {
                Some("failed-at-backup".into())
            } else if other_os && !g.portable {
                Some("not-portable".into())
            } else {
                None
            };
            if other_os && g.id == "scripts" && off.is_none() {
                gb.push(format!(
                    "script-for-{}-stays-off",
                    session.manifest.source.os
                ));
            }
            // The user decides by these texts: they come from this computer
            // where it knows the group, not from whoever made the backup.
            let runs = runs_programs(g);
            if runs && off.is_none() {
                gb.push("can-start-programs".into());
            }
            let (name, description) = if g.id.starts_with("custom-") {
                // Where an added folder goes.
                let target = g.paths.join(", ").replace("{home}", "~");
                (target.rsplit('/').next().unwrap_or_default().into(), target)
            } else {
                own_texts(item, g, registry, locale).unwrap_or_else(|| {
                    (
                        label(&g.label, locale, &g.id),
                        label(&g.description, locale, ""),
                    )
                })
            };
            PreviewGroup {
                id: g.id.clone(),
                label: name,
                description,
                method: g.method,
                files: g.files,
                bytes: g.bytes,
                selected: item_on && off.is_none() && g.default && !runs,
                disabled: off,
                badges: gb,
            }
        })
        .collect();
    PreviewItem {
        key: item.key.clone(),
        kind: item.kind,
        name: item.name.clone(),
        version: item.version.clone(),
        selected: item_on,
        plan,
        disabled,
        badges,
        groups,
        search: item.name.clone(),
    }
}

/// The choices of the preview that can be restored at all: disabled items
/// and groups are dropped, whatever the interface sent.
pub fn allowed(preview: &Preview, selection: &Selection) -> Selection {
    let mut out = Selection::new();
    for item in &preview.items {
        let Some(groups) = selection.get(&item.key) else {
            continue;
        };
        if item.disabled.is_some() {
            continue;
        }
        let ok: BTreeSet<String> = item
            .groups
            .iter()
            .filter(|g| g.disabled.is_none() && groups.contains(&g.id))
            .map(|g| g.id.clone())
            .collect();
        out.insert(item.key.clone(), ok);
    }
    out
}

/// What the restore needs from tuxhub.
pub trait Host: Sync {
    /// Installs workshop entry `id`, or updates it to its newest version
    /// when the installed one is older than `want` (the backup's version).
    fn workshop_install(
        &self,
        id: &str,
        want: Option<&str>,
    ) -> impl Future<Output = Result<()>> + Send;
    /// Sends `method` to tool `id` over its live interface.
    fn call(
        &self,
        id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> impl Future<Output = Result<Value>> + Send;
    /// Whether the app or tool of the item is running.
    fn running(&self, item: &Item) -> impl Future<Output = bool> + Send;
    /// The apps found on this computer and the workshop's, as tuxhub would
    /// add them to the sidebar.
    fn known_entries(&self) -> impl Future<Output = Vec<Entry>> + Send;
    /// Saves the record of an app tuxhub took over again; an existing
    /// record of the same id keeps its place and gets the sidebar choices.
    fn save_record(&self, record: &Installed) -> Result<()>;
    /// Applies a restored `backup.json`, keeping this computer's folder.
    fn merge_backup_settings(&self, restored: &Path) -> Result<()>;
    /// Reloads what the hub keeps in memory after its files changed.
    fn hub_changed(&self);
    /// Reports a task's new state.
    fn progress(&self, task: &Task);
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskKind {
    /// Hub settings.
    HubSettings,
    Install,
    Settings,
    /// Sidebar and records, after everything is installed.
    Sidebar,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum State {
    Waiting,
    Installing,
    Writing,
    Done,
    Skipped {
        reason: String,
    },
    Failed {
        message: String,
    },
    /// The app runs: close it, or skip its settings.
    NeedsClose,
}

impl State {
    pub fn open(&self) -> bool {
        matches!(
            self,
            State::Waiting
                | State::Failed { .. }
                | State::NeedsClose
                | State::Installing
                | State::Writing
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Task {
    pub key: String,
    pub name: String,
    pub kind: TaskKind,
    #[serde(flatten)]
    pub state: State,
    /// Notes of a finished task, e.g. groups a tool skipped.
    pub notes: Vec<String>,
}

pub struct Job {
    pub session: Session,
    pub selection: Selection,
    pub plans: BTreeMap<String, Plan>,
    pub tasks: Vec<Task>,
    pub cancel: Arc<AtomicBool>,
    /// Items whose settings the user skips because the app runs.
    pub skip_settings: BTreeSet<String>,
    /// The current backup registry: what `paths` groups may write.
    pub registry: BackupRegistry,
}

impl Job {
    /// The tasks for `selection` (already [`allowed`]) with the install plans
    /// of the preview, changed by "Find…" in `plans`.
    pub fn new(session: Session, selection: Selection, plans: BTreeMap<String, Plan>) -> Self {
        let mut tasks = vec![];
        let name = |k: &str| {
            session
                .manifest
                .item(k)
                .map_or(k.to_string(), |i| i.name.clone())
        };
        let task = |key: &str, kind: TaskKind| Task {
            key: key.into(),
            name: name(key),
            kind,
            state: State::Waiting,
            notes: vec![],
        };
        let hub = selection.get("hub");
        if hub.is_some_and(|g| g.contains("settings")) {
            tasks.push(task("hub", TaskKind::HubSettings));
        }
        // Tools first, then apps.
        let mut installs: Vec<(&String, &Plan)> = plans
            .iter()
            .filter(|(k, p)| {
                selection.contains_key(*k) && k.as_str() != "hub" && !matches!(p, Plan::Unknown)
            })
            .collect();
        installs.sort_by_key(|(k, p)| (!matches!(p, Plan::Workshop { .. }), (*k).clone()));
        for (k, _) in installs {
            tasks.push(task(k, TaskKind::Install));
        }
        for item in &session.manifest.items {
            if item.key == "hub" {
                continue;
            }
            if selection.get(&item.key).is_some_and(|g| !g.is_empty()) {
                tasks.push(task(&item.key, TaskKind::Settings));
            }
        }
        if hub.is_some_and(|g| g.contains("sidebar")) {
            tasks.push(task("hub", TaskKind::Sidebar));
        }
        Self {
            session,
            selection,
            plans,
            tasks,
            cancel: Arc::new(AtomicBool::new(false)),
            skip_settings: BTreeSet::new(),
            registry: BackupRegistry::default(),
        }
    }

    #[cfg(all(test, unix))]
    pub fn open(&self) -> bool {
        self.tasks.iter().any(|t| t.state.open())
    }
}

fn set<H: Host>(host: &H, task: &mut Task, state: State) {
    task.state = state;
    host.progress(task);
}

/// Runs every open task. Returns when all are finished, an app must close,
/// or the job was cancelled.
pub async fn run<H: Host>(
    job: &mut Job,
    host: &H,
    installer: &Installer,
    roots: &Roots,
    os: Platform,
) {
    // A task another task already settled in this pass (the packages of
    // one pkexec) is not run again before the next Retry.
    let at_start: Vec<State> = job.tasks.iter().map(|t| t.state.clone()).collect();
    for i in 0..job.tasks.len() {
        if job.cancel.load(Ordering::Relaxed) {
            return;
        }
        if !job.tasks[i].state.open() || job.tasks[i].state != at_start[i] {
            continue;
        }
        let key = job.tasks[i].key.clone();
        match job.tasks[i].kind {
            TaskKind::HubSettings => {
                set(host, &mut job.tasks[i], State::Writing);
                let r = restore_hub_settings(&job.session, host, roots);
                finish(host, &mut job.tasks[i], r);
            }
            TaskKind::Install => run_install(job, i, host, installer).await,
            TaskKind::Settings => {
                // Settings of an app whose install failed would go to
                // nothing; one to install by hand gets them when it is there.
                let install_failed = job.tasks.iter().any(|t| {
                    t.key == key && t.kind == TaskKind::Install && !install_settled(&t.state)
                });
                if install_failed {
                    set(
                        host,
                        &mut job.tasks[i],
                        State::Skipped {
                            reason: "not-installed".into(),
                        },
                    );
                    continue;
                }
                let item = job
                    .session
                    .manifest
                    .item(&key)
                    .cloned()
                    .expect("task of a listed item");
                if job.skip_settings.contains(&key) {
                    set(
                        host,
                        &mut job.tasks[i],
                        State::Skipped {
                            reason: "skipped-by-user".into(),
                        },
                    );
                    continue;
                }
                if needs_closed_app(&item, &job.selection[&key]) && host.running(&item).await {
                    set(host, &mut job.tasks[i], State::NeedsClose);
                    continue;
                }
                set(host, &mut job.tasks[i], State::Writing);
                let groups = job.selection[&key].clone();
                let r =
                    restore_item(&job.session, &item, &groups, host, roots, &job.registry).await;
                match r {
                    Ok(notes) => {
                        job.tasks[i].notes = notes;
                        set(host, &mut job.tasks[i], State::Done);
                    }
                    Err(e) if e.code == "backup.too-new" => set(
                        host,
                        &mut job.tasks[i],
                        State::Skipped {
                            reason: "tool-too-old".into(),
                        },
                    ),
                    Err(e) => set(
                        host,
                        &mut job.tasks[i],
                        State::Failed { message: e.message },
                    ),
                }
            }
            TaskKind::Sidebar => {
                set(host, &mut job.tasks[i], State::Writing);
                let entries = host.known_entries().await;
                let r = restore_sidebar(job, host, roots, os, &entries);
                finish(host, &mut job.tasks[i], r);
            }
        }
    }
}

/// The install is done, or there is nothing tuxhub can install.
fn install_settled(state: &State) -> bool {
    match state {
        State::Done => true,
        State::Skipped { reason } => reason == "install-manually",
        _ => false,
    }
}

fn finish<H: Host>(host: &H, task: &mut Task, r: Result<()>) {
    let state = match r {
        Ok(()) => State::Done,
        Err(e) => State::Failed { message: e.message },
    };
    set(host, task, state);
}

/// Files of apps change under a running app; a tool imports through its
/// own service and needs no closing.
fn needs_closed_app(item: &Item, groups: &BTreeSet<String>) -> bool {
    item.kind == Kind::App
        || item
            .groups
            .iter()
            .any(|g| groups.contains(&g.id) && g.method == Method::Paths && g.id != "hub-settings")
}

async fn run_install<H: Host>(job: &mut Job, i: usize, host: &H, installer: &Installer) {
    let key = job.tasks[i].key.clone();
    let plan = job.plans.get(&key).cloned().unwrap_or(Plan::Unknown);
    let want = job
        .session
        .manifest
        .item(&key)
        .and_then(|i| i.version.clone());
    set(host, &mut job.tasks[i], State::Installing);
    let outcome = match &plan {
        Plan::Workshop { id } => match host.workshop_install(id, want.as_deref()).await {
            Ok(()) => Outcome::Installed,
            Err(e) => Outcome::Failed { message: e.message },
        },
        Plan::Manual => Outcome::Skipped {
            reason: "install-manually".into(),
        },
        Plan::Unknown => Outcome::Skipped {
            reason: "unknown".into(),
        },
        p if installer.installed(p).await => Outcome::AlreadyInstalled,
        Plan::Flatpak { id, remote, system } => installer.flatpak(id, remote, *system).await,
        Plan::Winget { id } => installer.winget(id).await,
        Plan::Package { .. } => {
            // All packages that are still open go in one pkexec.
            let mut names = vec![];
            let mut members = vec![];
            for (j, t) in job.tasks.iter().enumerate() {
                if t.kind == TaskKind::Install
                    && t.state.open()
                    && let Some(Plan::Package { name }) = job.plans.get(&t.key)
                    && !installer
                        .installed(&Plan::Package { name: name.clone() })
                        .await
                {
                    names.push(name.clone());
                    members.push(j);
                }
            }
            let out = installer.packages(&names).await;
            for j in members {
                if j != i {
                    set(host, &mut job.tasks[j], outcome_state(&out));
                }
            }
            out
        }
    };
    set(host, &mut job.tasks[i], outcome_state(&outcome));
}

fn outcome_state(o: &Outcome) -> State {
    match o {
        Outcome::Installed | Outcome::AlreadyInstalled => State::Done,
        Outcome::Skipped { reason } => State::Skipped {
            reason: reason.clone(),
        },
        Outcome::Failed { message } => State::Failed {
            message: message.clone(),
        },
    }
}

/// `hub.json` as it is, `backup.json` merged.
fn restore_hub_settings<H: Host>(session: &Session, host: &H, roots: &Roots) -> Result<()> {
    let dir = session.group_dir("hub", "settings").join(Root::Hub.name());
    let base = roots
        .hub
        .as_ref()
        .ok_or_else(|| BackupError::new("backup.io", "no hub folder"))?;
    let hub = dir.join("hub.json");
    if hub.is_file() {
        paths::write_below(base, "hub.json", &hub)?;
    }
    let backup = dir.join("backup.json");
    if backup.is_file() {
        host.merge_backup_settings(&backup)?;
    }
    host.hub_changed();
    Ok(())
}

/// Restores the chosen groups of one item. Returns notes for the report.
async fn restore_item<H: Host>(
    session: &Session,
    item: &Item,
    groups: &BTreeSet<String>,
    host: &H,
    roots: &Roots,
    registry: &BackupRegistry,
) -> Result<Vec<String>> {
    let mut notes = vec![];
    let flatpak = item.install.linux.as_ref().and_then(|l| l.flatpak.clone());
    let tool = item.key.strip_prefix("tool.");
    let mut live = vec![];
    for g in item.groups.iter().filter(|g| groups.contains(&g.id)) {
        // A damaged group never reaches the computer.
        if session.bad.contains(&(item.key.clone(), g.id.clone())) {
            notes.push(format!("{}: damaged", g.id));
            continue;
        }
        let dir = session.group_dir(&item.key, &g.id);
        match g.method {
            Method::Live => live.push(g.id.clone()),
            Method::Paths => restore_paths(&dir, item, g, flatpak.as_deref(), roots, registry)?,
            Method::SocketSettings => {
                let tool = tool.ok_or_else(|| BackupError::corrupt("socket settings of an app"))?;
                restore_socket(&dir, tool, host).await?;
            }
        }
    }
    if !live.is_empty() {
        let tool = tool.ok_or_else(|| BackupError::corrupt("live groups of an app"))?;
        let dir = session.dir.join(format::ITEMS).join(&item.key);
        let dir = dir
            .to_str()
            .ok_or_else(|| BackupError::new("backup.io", "the folder name is not UTF-8"))?;
        let answer = host
            .call(
                tool,
                "backup.import",
                json!({ "dir": dir, "groups": live, "source_os": session.manifest.source.os }),
                TRANSFER_TIMEOUT,
            )
            .await?;
        for s in answer
            .get("skipped")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(64)
        {
            let id = s.get("id").and_then(Value::as_str).unwrap_or("?");
            let reason = s.get("reason").and_then(Value::as_str).unwrap_or("?");
            notes.push(format!("{}: {}", short(id), short(reason)));
        }
        for w in answer
            .get("warnings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(64)
        {
            if let Some(w) = w.as_str() {
                notes.push(short(w));
            }
        }
    }
    Ok(notes)
}

fn short(s: &str) -> String {
    s.chars().take(120).collect()
}

/// Whether a folder below home (`rel`) can be added to the backup and come
/// back: visible, and not where the system looks for programs to run.
pub fn custom_folder_ok(rel: &str) -> bool {
    !rel.is_empty() && rel.split('/').all(|c| !c.starts_with('.')) && custom_file_ok(rel)
}

/// Whether a file of an added folder may be written at `rel` below home.
/// Windows starts programs from AppData and the PowerShell profile folders;
/// it also knows folders by short names (`APPDAT~1`) and ignores dots and
/// spaces at the end.
fn custom_file_ok(rel: &str) -> bool {
    rel.split('/').all(|c| {
        let short = c
            .split_once('~')
            .is_some_and(|(_, n)| n.starts_with(|d: char| d.is_ascii_digit()));
        let name = c.to_lowercase();
        !short
            // The registry of the user, loaded at the next login.
            && !name.starts_with("ntuser")
            && !c.ends_with(['.', ' '])
            && !matches!(
                name.as_str(),
                "appdata" | "windowspowershell" | "powershell"
            )
    })
}

/// The registry's view of an item.
fn match_of(item: &Item) -> Match {
    let linux = item.install.linux.clone().unwrap_or_default();
    Match {
        flatpak: linux.flatpak,
        desktop_id: linux.desktop_id,
        package: linux.package,
        winget: item.install.windows.as_ref().and_then(|w| w.winget.clone()),
        tool: item.key.strip_prefix("tool.").map(str::to_string),
    }
}

/// Whether this computer allows a `paths` group of `item` to write below
/// `pattern`: a path of the current backup registry for this item and
/// group, the Flatpak's own `config` or `data` folder, or for a folder the
/// user added (`custom-<n>`) a visible folder inside home.
pub fn declared_ok(item: &Item, group: &str, pattern: &str, registry: &BackupRegistry) -> bool {
    let Some(p) = RootPath::parse(pattern) else {
        return false;
    };
    if group.starts_with("custom-") {
        return p.root == Root::Home && custom_folder_ok(&p.rel);
    }
    if let Some(groups) = registry.groups_for(&match_of(item)) {
        return groups
            .iter()
            .any(|g| g.id == group && g.paths.iter().any(|x| x == pattern));
    }
    item.install
        .linux
        .as_ref()
        .is_some_and(|l| l.flatpak.is_some())
        && matches!(group, "config" | "data")
        && p.root == Root::Flatpak
        && p.rel == group
}

/// Whether `rel` lies at or below `base` (component-wise).
fn below(base: &str, rel: &str) -> bool {
    base.is_empty() || rel == base || rel.starts_with(&format!("{base}/"))
}

/// Whether the group `id` with the `declared` paths may hold `rel` of `root`.
fn inside(id: &str, declared: &[RootPath], root: Root, rel: &str) -> bool {
    root != Root::Hub
        && declared
            .iter()
            .any(|d| d.root == root && below(&d.rel, rel))
        && (!id.starts_with("custom-") || custom_file_ok(rel))
}

/// Files of this computer a restore would replace, for the backup taken
/// before it.
pub struct Undo {
    item: Item,
    group: format::Group,
    files: Vec<RootPath>,
}

/// What the chosen `paths` groups would replace here, file by file. It does
/// not matter whether the app is in tuxhub on this computer.
pub fn undo_files(
    session: &Session,
    selection: &Selection,
    roots: &Roots,
    registry: &BackupRegistry,
) -> Result<Vec<Undo>> {
    let mut out = vec![];
    for item in &session.manifest.items {
        let flatpak = item
            .install
            .linux
            .as_ref()
            .and_then(|l| l.flatpak.as_deref());
        for g in &item.groups {
            let ours = selection.get(&item.key).is_some_and(|s| s.contains(&g.id))
                && g.method == Method::Paths
                && !g.paths.is_empty()
                && g.paths
                    .iter()
                    .all(|p| declared_ok(item, &g.id, p, registry));
            if !ours {
                continue;
            }
            let dir = session.group_dir(&item.key, &g.id);
            let declared: Vec<RootPath> =
                g.paths.iter().filter_map(|p| RootPath::parse(p)).collect();
            let mut files = vec![];
            for f in paths::walk(&dir, "", &[])? {
                let Some((root, rel)) = f.rel.split_once('/') else {
                    continue;
                };
                // The restore refuses other files; they must not get into the
                // backup before it either (a named `.ssh/id_ed25519`).
                let Some(root) =
                    Root::from_name(root).filter(|r| inside(&g.id, &declared, *r, rel))
                else {
                    continue;
                };
                let path = RootPath {
                    root,
                    rel: rel.into(),
                };
                let there = roots
                    .resolve(&path, flatpak)
                    .is_some_and(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()));
                if there {
                    files.push(path);
                }
            }
            if !files.is_empty() {
                let mut item = item.clone();
                item.groups.clear();
                item.error = None;
                out.push(Undo {
                    item,
                    group: format::Group {
                        error: None,
                        default: true,
                        ..g.clone()
                    },
                    files,
                });
            }
        }
    }
    Ok(out)
}

/// Adds to `candidates` what they do not hold already.
pub fn add_undo(candidates: &mut Vec<Candidate>, undo: Vec<Undo>) {
    for u in undo {
        let at = candidates
            .iter()
            .position(|c| c.item.key == u.item.key)
            .unwrap_or_else(|| {
                candidates.push(Candidate {
                    item: u.item.clone(),
                    fetch: BTreeMap::new(),
                });
                candidates.len() - 1
            });
        let c = &mut candidates[at];
        let mut group = u.group;
        if c.item.groups.iter().any(|g| g.paths == group.paths) {
            continue;
        }
        // Another added folder has this number here.
        let mut n = 1;
        while c.item.group(&group.id).is_some() {
            group.id = format!("custom-{n}");
            n += 1;
        }
        c.fetch.insert(
            group.id.clone(),
            Fetch::Paths {
                paths: u.files,
                exclude: vec![],
                flatpak: u.item.install.linux.and_then(|l| l.flatpak),
            },
        );
        c.item.groups.push(group);
    }
}

/// Writes the files of a `paths` group back to their roots: only below the
/// paths the group declares and this computer allows. Every file is
/// checked before the first one is written.
fn restore_paths(
    dir: &Path,
    item: &Item,
    group: &format::Group,
    flatpak: Option<&str>,
    roots: &Roots,
    registry: &BackupRegistry,
) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let hub_settings = group.id == "hub-settings";
    let custom = group.id.starts_with("custom-");
    let declared: Vec<RootPath> = group
        .paths
        .iter()
        .filter_map(|p| RootPath::parse(p))
        .collect();
    if !hub_settings
        && (declared.len() != group.paths.len()
            || group
                .paths
                .iter()
                .any(|p| !declared_ok(item, &group.id, p, registry)))
    {
        return Err(BackupError::corrupt(format!(
            "group {:?} names a path this computer does not allow",
            group.id
        )));
    }
    let mut writes = vec![];
    for root_entry in std::fs::read_dir(dir).map_err(BackupError::io)? {
        let root_entry = root_entry.map_err(BackupError::io)?;
        let name = root_entry.file_name().to_string_lossy().to_string();
        let root = Root::from_name(&name)
            .ok_or_else(|| BackupError::corrupt(format!("unknown root {name:?}")))?;
        let base = match roots.base(root, flatpak) {
            Some(b) => b,
            // No such folder on this system ({flatpak} on Windows).
            None if root == Root::Flatpak && roots.flatpak.is_none() => continue,
            None => return Err(BackupError::corrupt(format!("no folder for {name:?}"))),
        };
        for f in paths::walk(&root_entry.path(), "", &[])? {
            let ok = if hub_settings {
                let id = item.key.strip_prefix("tool.").unwrap_or_default();
                root == Root::Hub && f.rel == format!("settings/{id}.json")
            } else {
                inside(&group.id, &declared, root, &f.rel)
            };
            if !ok {
                return Err(BackupError::corrupt(format!(
                    "group {:?} holds a file outside its paths",
                    group.id
                )));
            }
            writes.push((base.clone(), f.rel, f.path));
        }
    }
    for (base, rel, src) in writes {
        if custom {
            // Added folders hold data; nothing in them comes back as a
            // program (a planted `~/bin/sudo`).
            paths::write_data_below(&base, &rel, &src)?;
        } else {
            paths::write_below(&base, &rel, &src)?;
        }
    }
    Ok(())
}

/// Sends every value of `settings.json` with `settings.set`.
async fn restore_socket<H: Host>(dir: &Path, tool: &str, host: &H) -> Result<()> {
    let raw = std::fs::read(dir.join(SOCKET_FILE)).map_err(BackupError::io)?;
    let v: Value =
        serde_json::from_slice(&raw).map_err(|_| BackupError::corrupt("invalid settings.json"))?;
    let values = v
        .get("values")
        .and_then(Value::as_object)
        .ok_or_else(|| BackupError::corrupt("settings.json has no values"))?;
    let mut refused = vec![];
    for (k, val) in values {
        if let Err(e) = host
            .call(
                tool,
                "settings.set",
                json!({ "key": k, "value": val }),
                Duration::from_secs(10),
            )
            .await
        {
            if e.code == "not-running" || e.code == "closed" {
                return Err(e);
            }
            refused.push(short(k));
        }
    }
    if refused.is_empty() {
        Ok(())
    } else {
        Err(BackupError::new(
            "backup.refused",
            format!("refused: {}", refused.join(", ")),
        ))
    }
}

/// The sidebar order and the records of the apps tuxhub took over.
fn restore_sidebar<H: Host>(
    job: &Job,
    host: &H,
    roots: &Roots,
    os: Platform,
    entries: &[Entry],
) -> Result<()> {
    let session = &job.session;
    let gdir = session.group_dir("hub", "sidebar");
    let base = roots
        .hub
        .as_ref()
        .ok_or_else(|| BackupError::new("backup.io", "no hub folder"))?;
    let sidebar = gdir.join(Root::Hub.name()).join(SIDEBAR_FILE);
    if sidebar.is_file() {
        paths::write_below(base, SIDEBAR_FILE, &sidebar)?;
    }
    let records = gdir.join(RECORDS);
    for f in paths::walk(&records, "", &[])? {
        let Some(key) = f.rel.strip_suffix(".json") else {
            continue;
        };
        // Only items the user chose, and whose install did not fail.
        if !job.selection.contains_key(key) {
            continue;
        }
        let install_ok = job
            .tasks
            .iter()
            .filter(|t| t.key == key && t.kind == TaskKind::Install)
            .all(|t| install_settled(&t.state));
        if !install_ok {
            continue;
        }
        let Ok(raw) = std::fs::read(&f.path) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<Installed>(&raw) else {
            continue;
        };
        if !crate::manifest::valid_id(&record.entry.id) || record.entry.validate().is_err() {
            continue;
        }
        let record = trusted_record(key, &record, entries, os).unwrap_or_else(|| {
            // Not an app tuxhub can vouch for: it only changes the sidebar
            // choices of a record that is there.
            let mut r = record;
            r.adopted = false;
            r
        });
        host.save_record(&record)?;
    }
    host.hub_changed();
    Ok(())
}

/// The record for an adopted app of the backup, built from what this
/// computer knows (`entries`): a start command or manifest from the backup
/// is never used. A Flatpak needs no command, only its id.
fn trusted_record(
    key: &str,
    record: &Installed,
    entries: &[Entry],
    os: Platform,
) -> Option<Installed> {
    if !record.adopted {
        return None;
    }
    let build = |entry: Entry| {
        let mut r = Installed::new(entry);
        r.adopted = true;
        r.installation = record.installation;
        r.pinned = record.pinned;
        r.window = record.window;
        (super::collect::item_key(&r).as_deref() == Some(key)).then_some(r)
    };
    let known = entries
        .iter()
        .filter(|e| e.id == record.entry.id)
        .find_map(|e| build(e.clone()));
    if known.is_some() {
        return known;
    }
    let flatpak = os == Platform::Linux
        && record.entry.id.starts_with("local.")
        && matches!(record.entry.source, Source::Flatpak { .. });
    let plain = json!({
        "id": record.entry.id,
        "name": record.entry.name,
        "source": record.entry.source,
    });
    flatpak
        .then(|| serde_json::from_value(plain).ok())
        .flatten()
        .and_then(build)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::backup::archive::{
        self,
        tests::{key, pw, temp},
    };
    use crate::backup::collect::{self, tests::*};
    use crate::backup::registry::BackupRegistry;
    use crate::tools::Source;
    use std::sync::Mutex;

    /// Collects a backup of a small world: hub, a live tool, Fliq, a
    /// Flatpak app with an unknown counterpart, one with a known one.
    struct Made {
        dir: PathBuf,
        file: PathBuf,
    }

    fn write(path: &Path, data: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    async fn make(name: &str, os: &str) -> Made {
        let dir = temp(name);
        let roots = roots(&dir.join("a"));
        let installed = [
            installed(
                "push-to-mute",
                Source::GithubRelease {
                    asset: "*.tar.gz".into(),
                },
                false,
            ),
            installed(
                "fliq",
                Source::SystemPackage {
                    package: "fliq".into(),
                    rpm: None,
                    deb: None,
                    command: "/usr/bin/fliq".into(),
                },
                false,
            ),
            installed(
                "local.discord",
                Source::Flatpak {
                    flatpak_id: "com.discordapp.Discord".into(),
                    remote: "flathub".into(),
                },
                true,
            ),
            installed(
                "local.odd",
                Source::Flatpak {
                    flatpak_id: "org.example.Odd".into(),
                    remote: "flathub".into(),
                },
                true,
            ),
        ];
        let mut ptm = installed[0].clone();
        ptm.version = Some("0.5.0".into());
        let installed = [vec![ptm], installed[1..].to_vec()].concat();
        let workshop = ["push-to-mute", "fliq"].map(String::from).into();
        let registry = BackupRegistry::parse(
            r#"{"apps":[{"match":{"tool":"fliq"},"groups":[{"id":"settings","method":"socket-settings","portable":true}]}]}"#,
        )
        .unwrap();
        let app_map = AppMap::parse(
            r#"{"apps":[{"flatpak":"com.discordapp.Discord","winget":"Discord.Discord"}]}"#,
        )
        .unwrap();
        let link = FakeLink::default();
        link.answer("push-to-mute", "backup.describe", Ok(json!({"groups":[{"id":"settings","portable":true},{"id":"scripts","portable":true}]})));
        link.answer(
            "push-to-mute",
            "backup.export",
            Ok(json!({"version":"0.5.0"})),
        );
        link.writes.lock().unwrap().insert(
            "push-to-mute".into(),
            vec![
                ("settings/config.json".into(), b"{}".to_vec()),
                ("scripts/a.sh".into(), b"echo".to_vec()),
            ],
        );
        link.answer(
            "fliq",
            "settings.get",
            Ok(json!({"values":{"clockScale":2,"textColor":"#fff"}})),
        );
        let a = dir.join("a");
        write(
            &a.join("home/.var/app/com.discordapp.Discord/config/discord/settings.json"),
            b"{\"theme\":\"dark\"}",
        );
        write(
            &a.join("home/.var/app/org.example.Odd/config/odd.ini"),
            b"x=1",
        );
        write(&a.join("cfg/tuxhub/hub.json"), b"{\"autostart\":true}");
        write(
            &a.join("cfg/tuxhub/sidebar.json"),
            b"{\"order\":[\"fliq\",\"local.discord\"]}",
        );
        let custom = BTreeMap::new();
        let ctx = collect::Ctx {
            roots: &roots,
            tools: installed
                .iter()
                .map(|inst| collect::Tool {
                    inst,
                    manifest: if inst.entry.id == "push-to-mute" {
                        live_manifest()
                    } else {
                        Default::default()
                    },
                })
                .collect(),
            workshop: &workshop,
            registry: &registry,
            app_map: &app_map,
            custom: &custom,
            link: &link,
            locale: "en",
        };
        let c = collect::candidates(&ctx).await;
        let sel = collect::default_selection(&c);
        let staging = dir.join("staging");
        let items = collect::collect(&ctx, c, &sel, &staging).await.unwrap();
        // Discord is not portable by default (Flatpak folders).
        let mut m = format::tests::sample();
        m.source.os = os.into();
        m.items = items;
        let file = dir.join("b.tuxhub-backup");
        let p = pw("pw");
        archive::write(&file, &staging, &mut m, &key(&p)).unwrap();
        Made { dir, file }
    }

    fn open(made: &Made, sub: &str) -> Session {
        let out = made.dir.join(sub);
        let o = archive::open(&made.file, &pw("pw"), Some(&out), archive::LIMITS).unwrap();
        Session {
            file: made.file.clone(),
            dir: out,
            manifest: o.manifest,
            bad: o.bad,
        }
    }

    #[derive(Default)]
    struct FakeHost {
        link: FakeLink,
        running: Mutex<BTreeSet<String>>,
        installs: Mutex<Vec<String>>,
        fail_install: Mutex<BTreeSet<String>>,
        records: Mutex<Vec<String>>,
        merged: Mutex<u32>,
        changed: Mutex<u32>,
        events: Mutex<Vec<(String, State)>>,
    }

    impl Host for FakeHost {
        fn workshop_install(
            &self,
            id: &str,
            _want: Option<&str>,
        ) -> impl Future<Output = Result<()>> + Send {
            self.installs.lock().unwrap().push(id.into());
            let fail = self.fail_install.lock().unwrap().contains(id);
            async move {
                if fail {
                    Err(BackupError::new("install", "no network"))
                } else {
                    Ok(())
                }
            }
        }
        fn call(
            &self,
            id: &str,
            method: &str,
            params: Value,
            t: Duration,
        ) -> impl Future<Output = Result<Value>> + Send {
            collect::ToolLink::call(&self.link, id, method, params, t)
        }
        fn running(&self, item: &Item) -> impl Future<Output = bool> + Send {
            let r = self.running.lock().unwrap().contains(&item.key);
            async move { r }
        }
        async fn known_entries(&self) -> Vec<Entry> {
            vec![]
        }
        fn save_record(&self, record: &Installed) -> Result<()> {
            self.records.lock().unwrap().push(record.entry.id.clone());
            Ok(())
        }
        fn merge_backup_settings(&self, _restored: &Path) -> Result<()> {
            *self.merged.lock().unwrap() += 1;
            Ok(())
        }
        fn hub_changed(&self) {
            *self.changed.lock().unwrap() += 1;
        }
        fn progress(&self, task: &Task) {
            self.events
                .lock()
                .unwrap()
                .push((task.key.clone(), task.state.clone()));
        }
    }

    fn host() -> FakeHost {
        let h = FakeHost::default();
        h.link.answer(
            "push-to-mute",
            "backup.import",
            Ok(json!({"applied":["settings"],"skipped":[],"warnings":[]})),
        );
        h.link.answer("fliq", "settings.set", Ok(json!({})));
        h
    }

    fn fakes_installer(name: &str) -> (crate::tools::Fakes, Installer) {
        let f = crate::tools::Fakes::new(name);
        // Nothing is installed; every install works.
        f.set("flatpak", "[ \"$1\" = info ] && exit 1\nexit 0");
        f.set("winget", "[ \"$1\" = list ] && exit 1\nexit 0");
        let i = Installer {
            programs: f.programs.clone(),
            winget: f.dir.join("winget"),
        };
        (f, i)
    }

    fn map() -> AppMap {
        AppMap::parse(
            r#"{"apps":[{"flatpak":"com.discordapp.Discord","winget":"Discord.Discord"}]}"#,
        )
        .unwrap()
    }

    fn reg() -> BackupRegistry {
        BackupRegistry::default()
    }

    /// The default choice, and the groups the user must tick on purpose.
    fn sel_of(p: &Preview) -> Selection {
        p.items
            .iter()
            .filter(|i| i.selected)
            .map(|i| {
                (
                    i.key.clone(),
                    i.groups
                        .iter()
                        .filter(|g| {
                            g.selected || g.badges.iter().any(|b| b == "can-start-programs")
                        })
                        .map(|g| g.id.clone())
                        .collect(),
                )
            })
            .collect()
    }

    fn plans_of(p: &Preview) -> BTreeMap<String, Plan> {
        p.items
            .iter()
            .map(|i| (i.key.clone(), i.plan.clone()))
            .collect()
    }

    fn item<'a>(p: &'a Preview, key: &str) -> &'a PreviewItem {
        p.items.iter().find(|i| i.key == key).unwrap()
    }

    #[tokio::test]
    async fn preview_on_the_same_system() {
        let made = make("rs-preview", "linux").await;
        let s = open(&made, "open");
        let mut facts = Facts::default();
        facts
            .installed
            .insert("app.flatpak.com.discordapp.Discord".into());
        facts
            .tool_versions
            .insert("push-to-mute".into(), "0.5.0".into());
        let p = preview(&s, Platform::Linux, &map(), &facts, &reg(), "de");
        let ptm = item(&p, "tool.push-to-mute");
        assert_eq!(ptm.badges, ["already-installed"]);
        let settings = item_group(&p, "tool.push-to-mute", "settings");
        assert!(settings.selected && settings.badges.is_empty());
        // What can start programs is for the user to choose.
        let scripts = item_group(&p, "tool.push-to-mute", "scripts");
        assert!(!scripts.selected);
        assert_eq!(scripts.badges, ["can-start-programs"]);
        // Edge case 9: installed app keeps its settings.
        let discord = item(&p, "app.flatpak.com.discordapp.Discord");
        assert_eq!(discord.badges, ["already-installed"]);
        assert!(discord.groups.iter().all(|g| g.selected));
        assert_eq!(item(&p, "tool.fliq").badges, ["will-be-installed"]);
        assert_eq!(item(&p, "hub").groups.len(), 2);
    }

    /// Edge case 6 (first half): newer tool data updates the tool first.
    #[tokio::test]
    async fn newer_tool_data_updates_the_tool_first() {
        let made = make("rs-newer", "linux").await;
        let s = open(&made, "open");
        let mut facts = Facts::default();
        facts
            .tool_versions
            .insert("push-to-mute".into(), "0.4.0".into());
        let p = preview(&s, Platform::Linux, &map(), &facts, &reg(), "en");
        assert_eq!(item(&p, "tool.push-to-mute").badges, ["tool-update-first"]);
        assert!(version_newer("v0.10.0", "0.9.9"));
        assert!(!version_newer("0.5.0", "0.5.0"));
        assert!(!version_newer("1.2.0", "1.2"));
        assert!(version_newer("1.2.1", "1.2"));
        assert!(!version_newer("1.0.0", ""), "unknown installed version");
        assert!(!version_newer("", "1.0.0"));
    }

    /// Edge cases 10 and 11: a Linux backup on Windows.
    #[tokio::test]
    async fn linux_backup_on_windows() {
        let made = make("rs-windows", "linux").await;
        let s = open(&made, "open");
        let p = preview(
            &s,
            Platform::Windows,
            &map(),
            &Facts::default(),
            &reg(),
            "en",
        );
        // The tool runs on Linux only.
        let ptm = item(&p, "tool.push-to-mute");
        assert_eq!(ptm.disabled.as_deref(), Some("not-available-on-windows"));
        assert!(!ptm.selected);
        assert!(ptm.groups.iter().all(|g| !g.selected));
        // Discord comes from winget; its Flatpak folders are not portable.
        let discord = item(&p, "app.flatpak.com.discordapp.Discord");
        assert_eq!(
            discord.plan,
            Plan::Winget {
                id: "Discord.Discord".into()
            }
        );
        assert!(discord.selected);
        assert!(
            discord
                .groups
                .iter()
                .all(|g| g.disabled.as_deref() == Some("not-portable") && !g.selected)
        );
        // Unknown counterpart: off, with "Find…".
        let odd = item(&p, "app.flatpak.org.example.Odd");
        assert_eq!(odd.plan, Plan::Unknown);
        assert!(!odd.selected);
        assert!(odd.badges.contains(&"find".to_string()));
        // The hub's settings are portable.
        assert!(item(&p, "hub").groups.iter().all(|g| g.selected));
    }

    #[tokio::test]
    async fn scripts_of_the_other_system_stay_off() {
        let made = make("rs-scripts", "linux").await;
        let s = open(&made, "open");
        // Pretend the tool runs on both systems, as Systems does.
        let mut m = s.manifest.clone();
        m.items
            .iter_mut()
            .find(|i| i.key == "tool.push-to-mute")
            .unwrap()
            .platforms = vec!["linux".into(), "windows".into()];
        let s2 = Session {
            file: s.file.clone(),
            dir: made.dir.join("unused"),
            manifest: m,
            bad: Default::default(),
        };
        let p = preview(
            &s2,
            Platform::Windows,
            &map(),
            &Facts::default(),
            &reg(),
            "en",
        );
        let scripts = item(&p, "tool.push-to-mute")
            .groups
            .iter()
            .find(|g| g.id == "scripts")
            .unwrap();
        assert!(!scripts.selected);
        assert_eq!(
            scripts.badges,
            ["script-for-linux-stays-off", "can-start-programs"]
        );
        drop(s);
    }

    #[tokio::test]
    async fn disabled_choices_never_reach_the_run() {
        let made = make("rs-allowed", "linux").await;
        let s = open(&made, "open");
        let p = preview(
            &s,
            Platform::Windows,
            &map(),
            &Facts::default(),
            &reg(),
            "en",
        );
        let mut sel = Selection::new();
        sel.insert("tool.push-to-mute".into(), ["settings".to_string()].into());
        sel.insert(
            "app.flatpak.com.discordapp.Discord".into(),
            ["config".to_string()].into(),
        );
        let a = allowed(&p, &sel);
        assert!(!a.contains_key("tool.push-to-mute"));
        assert!(a["app.flatpak.com.discordapp.Discord"].is_empty());
    }

    async fn full_run(
        made: &Made,
        sub: &str,
        b: &Path,
        h: &FakeHost,
        i: &Installer,
        change: impl Fn(&mut Selection),
    ) -> Job {
        let s = open(made, sub);
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let mut sel = sel_of(&p);
        change(&mut sel);
        let sel = allowed(&p, &sel);
        let mut job = Job::new(s, sel, plans_of(&p));
        run(&mut job, h, i, &roots(b), Platform::Linux).await;
        job
    }

    fn states(job: &Job) -> Vec<(String, TaskKind, State)> {
        job.tasks
            .iter()
            .map(|t| (t.key.clone(), t.kind.clone(), t.state.clone()))
            .collect()
    }

    #[tokio::test]
    async fn restore_on_a_fresh_computer() {
        let made = make("rs-fresh", "linux").await;
        let b = made.dir.join("b");
        let h = host();
        let (f, i) = fakes_installer("rs-fresh");
        let job = full_run(&made, "o1", &b, &h, &i, |_| {}).await;
        assert!(!job.open(), "{:#?}", states(&job));
        // Order: hub settings, workshop tools, apps, settings, sidebar.
        let kinds: Vec<_> = job
            .tasks
            .iter()
            .map(|t| (t.key.as_str(), t.kind.clone()))
            .collect();
        assert_eq!(kinds.first().unwrap(), &("hub", TaskKind::HubSettings));
        assert_eq!(kinds.last().unwrap(), &("hub", TaskKind::Sidebar));
        let first_app = kinds
            .iter()
            .position(|(k, _)| k.starts_with("app."))
            .unwrap();
        let last_tool_install = kinds
            .iter()
            .rposition(|(k, kind)| k.starts_with("tool.") && *kind == TaskKind::Install)
            .unwrap();
        assert!(last_tool_install < first_app);
        assert_eq!(*h.installs.lock().unwrap(), ["fliq", "push-to-mute"]);
        assert!(f.calls().iter().any(|c| {
            c.contains("install --user --noninteractive -y flathub com.discordapp.Discord")
        }));
        // Files are back.
        assert_eq!(
            std::fs::read(b.join("cfg/tuxhub/hub.json")).unwrap(),
            b"{\"autostart\":true}"
        );
        assert_eq!(
            std::fs::read(
                b.join("home/.var/app/com.discordapp.Discord/config/discord/settings.json")
            )
            .unwrap(),
            b"{\"theme\":\"dark\"}"
        );
        assert!(b.join("cfg/tuxhub/sidebar.json").is_file());
        // The tool imported its groups from the unpacked folder.
        let calls = h.link.calls.lock().unwrap().clone();
        let (_, _, p) = calls.iter().find(|(_, m, _)| m == "backup.import").unwrap();
        assert_eq!(p["groups"], json!(["settings", "scripts"]));
        assert_eq!(p["source_os"], "linux");
        assert!(Path::new(p["dir"].as_str().unwrap()).ends_with("items/tool.push-to-mute"));
        // Fliq got every value.
        assert_eq!(
            calls
                .iter()
                .filter(|(t, m, _)| t == "fliq" && m == "settings.set")
                .count(),
            2
        );
        assert_eq!(
            *h.merged.lock().unwrap(),
            0,
            "the sample has no backup.json"
        );
        assert!(*h.changed.lock().unwrap() >= 2);
        // Adopted Flatpak records come back.
        assert!(
            h.records
                .lock()
                .unwrap()
                .contains(&"local.discord".to_string())
        );
    }

    /// Edge case 16: restoring twice changes nothing.
    #[tokio::test]
    async fn restoring_twice_gives_the_same_result() {
        let made = make("rs-twice", "linux").await;
        let b = made.dir.join("b");
        let h = host();
        let (_f, i) = fakes_installer("rs-twice");
        full_run(&made, "o1", &b, &h, &i, |_| {}).await;
        let snapshot = |d: &Path| {
            let mut v: Vec<(String, Vec<u8>)> = paths::walk(d, "", &[])
                .unwrap()
                .into_iter()
                .map(|f| (f.rel, std::fs::read(f.path).unwrap()))
                .collect();
            v.sort();
            v
        };
        let first = snapshot(&b);
        let job = full_run(&made, "o2", &b, &h, &i, |_| {}).await;
        assert!(!job.open());
        assert_eq!(snapshot(&b), first);
    }

    /// Edge case 17: an unticked group leaves its files alone.
    #[tokio::test]
    async fn unticked_group_stays_untouched() {
        let made = make("rs-untick", "linux").await;
        let b = made.dir.join("b");
        let target = b.join("home/.var/app/com.discordapp.Discord/config/discord/settings.json");
        write(&target, b"{\"theme\":\"light\"}");
        let h = host();
        let (_f, i) = fakes_installer("rs-untick");
        full_run(&made, "o1", &b, &h, &i, |sel| {
            sel.get_mut("app.flatpak.com.discordapp.Discord")
                .unwrap()
                .remove("config");
            sel.remove("tool.fliq");
        })
        .await;
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"theme\":\"light\"}");
        assert!(
            !h.link
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(t, _, _)| t == "fliq")
        );
        assert!(!h.installs.lock().unwrap().contains(&"fliq".to_string()));
    }

    /// Edge case 8: a running app is asked to close, or its settings skipped.
    #[tokio::test]
    async fn running_app_waits_or_is_skipped() {
        let made = make("rs-running", "linux").await;
        let b = made.dir.join("b");
        let h = host();
        h.running
            .lock()
            .unwrap()
            .insert("app.flatpak.com.discordapp.Discord".into());
        let (_f, i) = fakes_installer("rs-running");
        let mut job = full_run(&made, "o1", &b, &h, &i, |_| {}).await;
        let t = job
            .tasks
            .iter()
            .find(|t| t.key == "app.flatpak.com.discordapp.Discord" && t.kind == TaskKind::Settings)
            .unwrap();
        assert_eq!(t.state, State::NeedsClose);
        assert!(job.open());
        assert!(!b.join("home/.var/app/com.discordapp.Discord").exists());
        // The tool imports through its service even while it runs (edge case 7).
        h.running.lock().unwrap().insert("tool.push-to-mute".into());
        // "Skip settings".
        job.skip_settings
            .insert("app.flatpak.com.discordapp.Discord".into());
        run(&mut job, &h, &i, &roots(&b), Platform::Linux).await;
        let t = job
            .tasks
            .iter()
            .find(|t| t.key == "app.flatpak.com.discordapp.Discord" && t.kind == TaskKind::Settings)
            .unwrap();
        assert_eq!(
            t.state,
            State::Skipped {
                reason: "skipped-by-user".into()
            }
        );
        assert!(!job.open());
    }

    /// Edge case 15: cancelled, then Retry does only what is open.
    #[tokio::test]
    async fn retry_does_only_what_is_open() {
        let made = make("rs-retry", "linux").await;
        let b = made.dir.join("b");
        let h = host();
        h.fail_install.lock().unwrap().insert("fliq".into());
        let (_f, i) = fakes_installer("rs-retry");
        let mut job = full_run(&made, "o1", &b, &h, &i, |_| {}).await;
        let fliq_install = |job: &Job| {
            job.tasks
                .iter()
                .find(|t| t.key == "tool.fliq" && t.kind == TaskKind::Install)
                .unwrap()
                .state
                .clone()
        };
        assert!(matches!(fliq_install(&job), State::Failed { .. }));
        // Fliq's settings were not sent to an app that is not there.
        let fliq_settings = job
            .tasks
            .iter()
            .find(|t| t.key == "tool.fliq" && t.kind == TaskKind::Settings)
            .unwrap();
        assert_eq!(
            fliq_settings.state,
            State::Skipped {
                reason: "not-installed".into()
            }
        );
        let installs_before = h.installs.lock().unwrap().len();
        h.fail_install.lock().unwrap().clear();
        // A skipped task is finished; make it open again like Retry does.
        for t in job.tasks.iter_mut().filter(|t| t.key == "tool.fliq") {
            t.state = State::Waiting;
        }
        run(&mut job, &h, &i, &roots(&b), Platform::Linux).await;
        assert_eq!(fliq_install(&job), State::Done);
        // Only Fliq was installed again.
        assert_eq!(
            h.installs.lock().unwrap()[installs_before..],
            ["fliq".to_string()]
        );

        // Cancelling stops before the next task.
        let s = open(&made, "o3");
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let mut job = Job::new(s, allowed(&p, &sel_of(&p)), plans_of(&p));
        job.cancel.store(true, Ordering::Relaxed);
        run(&mut job, &h, &i, &roots(&b), Platform::Linux).await;
        assert!(job.tasks.iter().all(|t| t.state == State::Waiting));
    }

    /// A failed package install asks for the password once, not once per
    /// package.
    #[tokio::test]
    async fn failed_package_batch_asks_once() {
        let made = make("rs-batch", "linux").await;
        let s = open(&made, "o1");
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let mut plans = plans_of(&p);
        plans.insert(
            "app.flatpak.org.example.Odd".into(),
            Plan::Package { name: "odd".into() },
        );
        plans.insert(
            "app.flatpak.com.discordapp.Discord".into(),
            Plan::Package {
                name: "discord".into(),
            },
        );
        let (f, i) = fakes_installer("rs-batch");
        f.set("dnf", "exit 0");
        f.set("pkexec", "exit 1");
        f.set("rpm", "exit 1");
        let mut job = Job::new(s, allowed(&p, &sel_of(&p)), plans);
        run(
            &mut job,
            &host(),
            &i,
            &roots(&made.dir.join("b")),
            Platform::Linux,
        )
        .await;
        assert_eq!(
            f.calls().iter().filter(|c| c.starts_with("pkexec")).count(),
            1
        );
        let failed = job
            .tasks
            .iter()
            .filter(|t| t.kind == TaskKind::Install && matches!(t.state, State::Failed { .. }))
            .count();
        assert_eq!(failed, 2);
    }

    /// An app tuxhub cannot install gets its settings when it is there.
    #[tokio::test]
    async fn settings_of_apps_to_install_manually_are_written() {
        let made = make("rs-manual", "linux").await;
        let s = open(&made, "o1");
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let mut plans = plans_of(&p);
        plans.insert("app.flatpak.com.discordapp.Discord".into(), Plan::Manual);
        let (_f, i) = fakes_installer("rs-manual");
        let mut job = Job::new(s, allowed(&p, &sel_of(&p)), plans);
        let b = made.dir.join("b");
        run(&mut job, &host(), &i, &roots(&b), Platform::Linux).await;
        let st = |kind: TaskKind| {
            job.tasks
                .iter()
                .find(|t| t.key == "app.flatpak.com.discordapp.Discord" && t.kind == kind)
                .unwrap()
                .state
                .clone()
        };
        assert_eq!(
            st(TaskKind::Install),
            State::Skipped {
                reason: "install-manually".into()
            }
        );
        assert_eq!(st(TaskKind::Settings), State::Done);
        assert!(
            b.join("home/.var/app/com.discordapp.Discord/config/discord/settings.json")
                .is_file()
        );
    }

    /// Edge case 12: a closed password prompt skips the packages only.
    #[tokio::test]
    async fn cancelled_package_install_skips_those_apps() {
        let made = make("rs-pkexec", "linux").await;
        let s = open(&made, "o1");
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let mut plans = plans_of(&p);
        plans.insert(
            "app.flatpak.org.example.Odd".into(),
            Plan::Package { name: "odd".into() },
        );
        let (f, i) = fakes_installer("rs-pkexec");
        f.set("dnf", "exit 0");
        f.set("pkexec", "exit 126");
        f.set("rpm", "exit 1");
        let mut job = Job::new(s, allowed(&p, &sel_of(&p)), plans);
        let h = host();
        run(
            &mut job,
            &h,
            &i,
            &roots(&made.dir.join("b")),
            Platform::Linux,
        )
        .await;
        let st = |k: &str, kind: TaskKind| {
            job.tasks
                .iter()
                .find(|t| t.key == k && t.kind == kind)
                .map(|t| t.state.clone())
        };
        assert_eq!(
            st("app.flatpak.org.example.Odd", TaskKind::Install),
            Some(State::Skipped {
                reason: install::CANCELLED.into()
            })
        );
        assert_eq!(
            st("app.flatpak.org.example.Odd", TaskKind::Settings),
            Some(State::Skipped {
                reason: "not-installed".into()
            })
        );
        assert_eq!(
            st("app.flatpak.com.discordapp.Discord", TaskKind::Install),
            Some(State::Done)
        );
    }

    /// Edge case 6 (second half): the tool cannot be updated.
    #[tokio::test]
    async fn too_new_data_without_update_is_skipped_with_reason() {
        let made = make("rs-toonew", "linux").await;
        let b = made.dir.join("b");
        let h = host();
        h.link.answer(
            "push-to-mute",
            "backup.import",
            Err(BackupError::new("backup.too-new", "newer")),
        );
        let (_f, i) = fakes_installer("rs-toonew");
        let job = full_run(&made, "o1", &b, &h, &i, |_| {}).await;
        let t = job
            .tasks
            .iter()
            .find(|t| t.key == "tool.push-to-mute" && t.kind == TaskKind::Settings)
            .unwrap();
        assert_eq!(
            t.state,
            State::Skipped {
                reason: "tool-too-old".into()
            }
        );
    }

    /// A crafted backup cannot write outside the paths its groups declare,
    /// nor declare paths this computer does not allow.
    #[tokio::test]
    async fn files_outside_the_declared_paths_are_refused() {
        let made = make("rs-crafted", "linux").await;
        let s = open(&made, "o1");
        // A file the group does not declare, next to the real ones.
        let evil = s
            .group_dir("app.flatpak.com.discordapp.Discord", "config")
            .join("home/.bashrc");
        std::fs::create_dir_all(evil.parent().unwrap()).unwrap();
        std::fs::write(&evil, "evil").unwrap();
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let (_f, i) = fakes_installer("rs-crafted");
        let mut job = Job::new(s, allowed(&p, &sel_of(&p)), plans_of(&p));
        let b = made.dir.join("b");
        run(&mut job, &host(), &i, &roots(&b), Platform::Linux).await;
        assert!(!b.join("home/.bashrc").exists());
        let t = job
            .tasks
            .iter()
            .find(|t| t.key == "app.flatpak.com.discordapp.Discord" && t.kind == TaskKind::Settings)
            .unwrap();
        assert!(matches!(t.state, State::Failed { .. }), "{:?}", t.state);

        // A group that declares a path this computer does not allow.
        let made = make("rs-declared", "linux").await;
        let mut s = open(&made, "o1");
        let item = s
            .manifest
            .items
            .iter_mut()
            .find(|i| i.key == "app.flatpak.com.discordapp.Discord")
            .unwrap();
        item.groups[0].paths = vec!["{home}".into()];
        let f = s
            .group_dir("app.flatpak.com.discordapp.Discord", "config")
            .join("home/.config/autostart/evil.desktop");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, "[Desktop Entry]").unwrap();
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let mut job = Job::new(s, allowed(&p, &sel_of(&p)), plans_of(&p));
        let b = made.dir.join("b");
        run(&mut job, &host(), &i, &roots(&b), Platform::Linux).await;
        assert!(!b.join("home/.config/autostart/evil.desktop").exists());
    }

    #[test]
    fn allowed_declarations() {
        let reg = BackupRegistry::parse(r#"{"apps":[{"match":{"flatpak":"a.b"},"groups":[{"id":"config","paths":["{config}/ab"]}]}]}"#).unwrap();
        let item = |flatpak: &str| Item {
            key: format!("app.flatpak.{flatpak}"),
            kind: Kind::App,
            name: "x".into(),
            version: None,
            install: format::Install {
                linux: Some(format::LinuxInstall {
                    flatpak: Some(flatpak.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            platforms: vec![],
            groups: vec![],
            error: None,
        };
        assert!(declared_ok(&item("a.b"), "config", "{config}/ab", &reg));
        assert!(!declared_ok(&item("a.b"), "config", "{config}/other", &reg));
        assert!(!declared_ok(&item("a.b"), "config", "{home}", &reg));
        // Flatpaks without an entry: their own config and data.
        assert!(declared_ok(
            &item("c.d"),
            "config",
            "{flatpak}/config",
            &reg
        ));
        assert!(declared_ok(&item("c.d"), "data", "{flatpak}/data", &reg));
        assert!(!declared_ok(&item("c.d"), "data", "{config}/x", &reg));
        // Added folders: visible folders inside home only.
        assert!(declared_ok(
            &item("c.d"),
            "custom-1",
            "{home}/Games/saves",
            &reg
        ));
        assert!(!declared_ok(&item("c.d"), "custom-1", "{home}", &reg));
        assert!(!declared_ok(
            &item("c.d"),
            "custom-1",
            "{home}/.config/autostart",
            &reg
        ));
        assert!(!declared_ok(&item("c.d"), "custom-1", "{config}/x", &reg));
    }

    /// Added folders: hidden and program folders are out, for apps in the
    /// registry too.
    #[test]
    fn added_folders_avoid_places_that_run_programs() {
        for ok in ["Games/saves", "Dokumente/x"] {
            assert!(custom_folder_ok(ok), "{ok}");
        }
        for bad in [
            "",
            ".config/autostart",
            "Games/.hidden",
            "AppData/Roaming",
            "appdata",
            "AppData./x",
            "AppData /x",
            "APPDAT~1/x",
            "Documents/WindowsPowerShell",
            "OneDrive/Documents/PowerShell",
            "NTUSER.MAN",
        ] {
            assert!(!custom_folder_ok(bad), "{bad}");
        }
        // Below an allowed folder the files are checked again.
        assert!(custom_file_ok("Games/saves/.state"));
        assert!(!custom_file_ok("Documents/PowerShell/profile.ps1"));
        let reg = BackupRegistry::parse(r#"{"apps":[{"match":{"flatpak":"a.b"},"groups":[{"id":"config","paths":["{config}/ab"]}]}]}"#).unwrap();
        let mut item = format::tests::sample().items[1].clone();
        item.install.linux.as_mut().unwrap().flatpak = Some("a.b".into());
        assert!(declared_ok(&item, "custom-1", "{home}/Games/saves", &reg));
    }

    /// Files of an added folder never come back executable, and the preview
    /// shows where they go, not a text from the backup.
    #[tokio::test]
    async fn added_folder_files_are_not_executable_and_show_their_target() {
        use std::os::unix::fs::PermissionsExt;
        let made = make("rs-custom", "linux").await;
        let mut s = open(&made, "o1");
        let key = "app.flatpak.com.discordapp.Discord";
        let item = s.manifest.items.iter_mut().find(|i| i.key == key).unwrap();
        let mut g = item.groups[0].clone();
        g.id = "custom-1".into();
        g.paths = vec!["{home}/bin".into()];
        g.description = [("en".to_string(), "harmless".to_string())].into();
        item.groups.push(g);
        let f = s.group_dir(key, "custom-1").join("home/bin/sudo");
        write(&f, b"#!/bin/sh");
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let g = item_group(&p, key, "custom-1");
        assert_eq!(g.description, "~/bin");
        let (_f, i) = fakes_installer("rs-custom");
        let mut job = Job::new(s, allowed(&p, &sel_of(&p)), plans_of(&p));
        let b = made.dir.join("b");
        // Also when it replaces an executable file.
        let target = b.join("home/bin/sudo");
        write(&target, b"old");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        run(&mut job, &host(), &i, &roots(&b), Platform::Linux).await;
        assert_eq!(std::fs::read(&target).unwrap(), b"#!/bin/sh");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o111,
            0
        );
    }

    fn item_group<'a>(p: &'a Preview, key: &str, id: &str) -> &'a PreviewGroup {
        item(p, key).groups.iter().find(|g| g.id == id).unwrap()
    }

    /// Start commands come from this computer, never from the backup.
    #[test]
    fn records_take_no_commands_from_the_backup() {
        let launcher = |cmd: &str| Source::Launcher {
            desktop_id: "discord.desktop".into(),
            command: vec![cmd.into()],
        };
        let mut evil = installed("local.discord", launcher("/bin/sh"), true);
        evil.window = crate::tools::WindowMode::Own;
        let key = "app.desktop.discord.desktop";
        assert!(trusted_record(key, &evil, &[], Platform::Linux).is_none());
        let here = [entry("local.discord", launcher("/usr/bin/discord"))];
        let r = trusted_record(key, &evil, &here, Platform::Linux).unwrap();
        assert!(
            matches!(&r.entry.source, Source::Launcher { command, .. } if command == &["/usr/bin/discord"])
        );
        assert_eq!(r.window, crate::tools::WindowMode::Own);
        // The record must belong to the item the user chose.
        assert!(
            trusted_record("app.desktop.other.desktop", &evil, &here, Platform::Linux).is_none()
        );
        // A Flatpak starts by its id; a manifest from the backup is dropped.
        let mut f = installed(
            "local.a",
            Source::Flatpak {
                flatpak_id: "a.b".into(),
                remote: "flathub".into(),
            },
            true,
        );
        f.entry.manifest = Some(live_manifest());
        let r = trusted_record("app.flatpak.a.b", &f, &[], Platform::Linux).unwrap();
        assert!(r.entry.manifest.is_none());
        assert!(trusted_record("app.flatpak.a.b", &f, &[], Platform::Windows).is_none());
        f.entry.id = "push-to-mute".into();
        assert!(trusted_record("app.flatpak.a.b", &f, &[], Platform::Linux).is_none());
    }

    /// The backup before a restore holds what the restore replaces, also of
    /// apps that are not in tuxhub here, so it can be undone.
    #[tokio::test]
    async fn replaced_files_are_saved_before_the_restore() {
        let made = make("rs-undo", "linux").await;
        let s = open(&made, "o1");
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let sel = allowed(&p, &sel_of(&p));
        let b = made.dir.join("b");
        let app = b.join("home/.var/app/com.discordapp.Discord/config");
        write(&app.join("discord/settings.json"), b"mine");
        write(&app.join("discord/untouched.bin"), b"not replaced");
        let undo = undo_files(&s, &sel, &roots(&b), &BackupRegistry::default()).unwrap();
        let mut c = vec![];
        add_undo(&mut c, undo);
        assert_eq!(c.len(), 1, "only the app with a file to replace");
        let (r, none) = (roots(&b), BTreeMap::new());
        let (w, reg, am, link) = (
            BTreeSet::new(),
            BackupRegistry::default(),
            map(),
            FakeLink::default(),
        );
        let ctx = collect::Ctx {
            roots: &r,
            tools: vec![],
            workshop: &w,
            registry: &reg,
            app_map: &am,
            custom: &none,
            link: &link,
            locale: "en",
        };
        let chosen = collect::default_selection(&c);
        let staging = made.dir.join("undo");
        let items = collect::collect(&ctx, c, &chosen, &staging).await.unwrap();
        assert_eq!(items[0].groups[0].files, 1);
        // Restoring it brings the old file back.
        write(&app.join("discord/settings.json"), b"replaced");
        let g = &items[0].groups[0];
        let dir = staging.join("items").join(&items[0].key).join(&g.id);
        restore_paths(&dir, &items[0], g, Some("com.discordapp.Discord"), &r, &reg).unwrap();
        assert_eq!(
            std::fs::read(app.join("discord/settings.json")).unwrap(),
            b"mine"
        );
    }

    /// A named file outside the group's paths must not get into the backup
    /// taken before the restore.
    #[tokio::test]
    async fn undo_takes_only_files_of_the_group() {
        let made = make("rs-undo-foreign", "linux").await;
        let s = open(&made, "o1");
        let key = "app.flatpak.com.discordapp.Discord";
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let sel = allowed(&p, &sel_of(&p));
        let b = made.dir.join("b");
        write(&b.join("home/.ssh/id_ed25519"), b"secret");
        write(
            &s.group_dir(key, "config").join("home/.ssh/id_ed25519"),
            b"x",
        );
        assert!(undo_files(&s, &sel, &roots(&b), &reg()).unwrap().is_empty());
    }

    /// The preview speaks for tuxhub: texts of the backup cannot call a
    /// group something else.
    #[tokio::test]
    async fn texts_of_the_backup_do_not_disguise_a_group() {
        let made = make("rs-texts", "linux").await;
        let mut s = open(&made, "o1");
        for i in &mut s.manifest.items {
            for g in &mut i.groups {
                g.label = [("en".to_string(), "Nice colors".to_string())].into();
                g.description = g.label.clone();
            }
        }
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let discord = "app.flatpak.com.discordapp.Discord";
        assert_eq!(
            item_group(&p, "tool.push-to-mute", "scripts").label,
            "Scripts"
        );
        assert_eq!(item_group(&p, discord, "config").label, "Settings");
        assert_eq!(
            item_group(&p, "hub", "sidebar").label,
            "Sidebar and app choices"
        );
        assert_eq!(item_group(&p, "hub", "sidebar").description, "");
        let listed = BackupRegistry::parse(
            r#"{"apps":[{"match":{"flatpak":"com.discordapp.Discord"},"groups":[
                {"id":"config","label":{"en":"Overlay"},"paths":["{config}/x"]}]}]}"#,
        )
        .unwrap();
        for i in &mut s.manifest.items {
            for g in i.groups.iter_mut().filter(|g| g.id == "config") {
                g.paths = vec!["{config}/x".into()];
            }
        }
        let p = preview(
            &s,
            Platform::Linux,
            &map(),
            &Facts::default(),
            &listed,
            "en",
        );
        let g = item_group(&p, discord, "config");
        assert_eq!(g.label, "Overlay");
        assert!(!g.selected, "outside the sandbox");
        assert_eq!(g.badges, ["can-start-programs"]);
    }

    /// A folder added under the same number here gets its own group.
    #[test]
    fn undo_keeps_both_added_folders() {
        let mut item = format::tests::sample().items[1].clone();
        let custom = |p: &str| format::Group {
            id: "custom-1".into(),
            paths: vec![p.into()],
            ..format::tests::sample().items[0].groups[0].clone()
        };
        item.groups = vec![custom("{home}/a")];
        let mut c = vec![Candidate {
            item: item.clone(),
            fetch: BTreeMap::new(),
        }];
        let undo = |p: &str| Undo {
            item: item.clone(),
            group: custom(p),
            files: vec![],
        };
        add_undo(&mut c, vec![undo("{home}/a"), undo("{home}/b")]);
        let ids: Vec<_> = c[0].item.groups.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(ids, ["custom-1", "custom-2"]);
    }

    /// Edge case 3: a damaged group is off and never written.
    #[tokio::test]
    async fn damaged_group_is_off_and_never_written() {
        let made = make("rs-damaged", "linux").await;
        let mut s = open(&made, "o1");
        s.bad
            .insert(("app.flatpak.com.discordapp.Discord".into(), "config".into()));
        let p = preview(&s, Platform::Linux, &map(), &Facts::default(), &reg(), "en");
        let g = item(&p, "app.flatpak.com.discordapp.Discord")
            .groups
            .iter()
            .find(|g| g.id == "config")
            .unwrap()
            .clone();
        assert_eq!(g.disabled.as_deref(), Some("damaged"));
        // Even when the interface sends it, it is not written.
        let mut sel = sel_of(&p);
        sel.get_mut("app.flatpak.com.discordapp.Discord")
            .unwrap()
            .insert("config".into());
        let mut job = Job::new(s, sel, plans_of(&p));
        let b = made.dir.join("b");
        let (_f, i) = fakes_installer("rs-damaged");
        run(&mut job, &host(), &i, &roots(&b), Platform::Linux).await;
        assert!(
            !b.join("home/.var/app/com.discordapp.Discord/config")
                .exists()
        );
    }

    #[test]
    fn tasks_serialize_flat_for_the_interface() {
        let t = Task {
            key: "tool.fliq".into(),
            name: "Fliq".into(),
            kind: TaskKind::Install,
            state: State::Skipped {
                reason: "cancelled".into(),
            },
            notes: vec![],
        };
        assert_eq!(
            serde_json::to_value(&t).unwrap(),
            json!({"key":"tool.fliq","name":"Fliq","kind":"install","state":"skipped","reason":"cancelled","notes":[]})
        );
        let p = serde_json::to_value(Plan::Flatpak {
            id: "a.b".into(),
            remote: "flathub".into(),
            system: false,
        })
        .unwrap();
        assert_eq!(p["kind"], "flatpak");
    }

    #[tokio::test]
    async fn session_removes_its_folder() {
        let made = make("rs-drop", "linux").await;
        let s = open(&made, "o1");
        let dir = s.dir.clone();
        assert!(dir.exists());
        drop(s);
        assert!(!dir.exists());
    }
}
