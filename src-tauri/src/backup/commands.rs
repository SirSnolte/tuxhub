//! The backup in the running hub: Tauri commands, the link to the tools,
//! the restore host and the schedule.

use super::collect::{self, Candidate, Ctx, Selection, Tool, ToolLink};
use super::create::{self, Created};
use super::install::{self, Installer, Plan};
use super::paths::{self, Roots};
use super::registry::{self, AppMap, BackupRegistry};
use super::restore::{self, Facts, Host, Job, Preview, Session, State, Task};
use super::schedule::{self, BackupSettings, FileKind, RunStatus, Status};
use super::secret::{self, Keyring, SecretStore};
use super::{BackupError, Result, archive};
use crate::Hub;
use crate::tools::{self, Installed, Platform, Source};
use age::secrecy::SecretString;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// Time after the start before a missed backup runs.
const CATCH_UP_DELAY: Duration = Duration::from_secs(5 * 60);
/// How often the schedule is checked.
const TICK: Duration = Duration::from_secs(60);

/// An opened backup and, once started, its restore.
pub struct Open {
    pub password: SecretString,
    pub preview: Preview,
    pub session: Option<Session>,
    pub job: Option<Job>,
}

pub struct BackupState {
    pub config_dir: PathBuf,
    /// Private folders for staging and unpacking (0700).
    pub tmp_root: PathBuf,
    /// Where backups taken before a restore go when no folder is set.
    pub local_backups: PathBuf,
    pub secret: Box<dyn SecretStore>,
    /// The first start of this installation: the welcome page offers a
    /// restore.
    pub first_run: AtomicBool,
    /// One backup at a time.
    pub busy: tokio::sync::Mutex<()>,
    pub open: tokio::sync::Mutex<Option<Open>>,
    /// The tasks of the running restore, for the interface.
    pub tasks: std::sync::Mutex<Vec<Task>>,
    /// A restore runs.
    pub running: AtomicBool,
    pub cancel: std::sync::Mutex<Option<Arc<AtomicBool>>>,
}

impl BackupState {
    pub fn new(
        config_dir: PathBuf,
        cache_dir: PathBuf,
        data_dir: PathBuf,
        first_run: bool,
    ) -> Self {
        Self {
            config_dir,
            tmp_root: cache_dir.join("backup-tmp"),
            local_backups: data_dir.join("backups"),
            secret: Box::new(Keyring::default()),
            first_run: AtomicBool::new(first_run),
            busy: Default::default(),
            open: Default::default(),
            tasks: Default::default(),
            running: AtomicBool::new(false),
            cancel: Default::default(),
        }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("backup.json")
    }

    pub fn status_path(&self) -> PathBuf {
        self.config_dir.join("backup-status.json")
    }

    fn roots(&self) -> Result<Roots> {
        let mut r = Roots::from_env()
            .ok_or_else(|| BackupError::new("backup.io", "the home folder is unknown"))?;
        r.hub = Some(self.config_dir.clone());
        Ok(r)
    }

    /// Removes unpacked and staging folders a crash left behind.
    pub fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(&self.tmp_root);
    }
}

fn locale_of(s: &str) -> &str {
    if s == "de" { "de" } else { "en" }
}

/// The tools' live interfaces, with the hub starting a service when it can.
struct HubLink<'a> {
    hub: &'a Hub,
}

/// A tool's error text is its code (`backup.too-new`, …) where it has one.
fn live_error(e: crate::live::LiveError) -> BackupError {
    let first = e
        .message
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    if first.starts_with("backup.") && first.len() <= 64 {
        BackupError::new(first.trim_end_matches(':'), e.message)
    } else {
        BackupError::new(e.code, e.message)
    }
}

impl ToolLink for HubLink<'_> {
    async fn call(
        &self,
        id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        // A tool with a `[live]` command is started; others must run.
        if let Err(e) = crate::ensure_live(self.hub, id).await {
            return Err(BackupError::new("not-running", e));
        }
        self.hub
            .live
            .call_timeout(id, method, params, timeout)
            .await
            .map_err(live_error)
    }
}

async fn registries() -> (BackupRegistry, AppMap) {
    let fetch = |path: &'static str| async move {
        if cfg!(debug_assertions) {
            return None;
        }
        crate::github::raw_file(crate::WORKSHOP_REPO, path)
            .await
            .ok()
    };
    let registry = match fetch(registry::BACKUP_PATH)
        .await
        .and_then(|s| BackupRegistry::parse(&s).ok())
    {
        Some(r) => r,
        None => BackupRegistry::parse(registry::BACKUP_BUNDLED).unwrap_or_default(),
    };
    let app_map = match fetch(registry::APP_MAP_PATH)
        .await
        .and_then(|s| AppMap::parse(&s).ok())
    {
        Some(m) => m,
        None => AppMap::parse(registry::APP_MAP_BUNDLED).unwrap_or_default(),
    };
    (registry, app_map)
}

/// Everything collecting needs, owned.
struct World {
    roots: Roots,
    installed: Vec<Installed>,
    workshop: BTreeSet<String>,
    registry: BackupRegistry,
    app_map: AppMap,
    settings: BackupSettings,
}

async fn world(hub: &Hub) -> Result<World> {
    let roots = hub.backup.roots()?;
    let (entries, _) = crate::workshop_entries().await;
    let (registry, app_map) = registries().await;
    Ok(World {
        roots,
        installed: tools::load_all(&hub.tools_dir),
        workshop: entries.into_iter().map(|e| e.id).collect(),
        registry,
        app_map,
        settings: BackupSettings::load(&hub.backup.settings_path()),
    })
}

fn ctx<'a>(
    hub: &'a Hub,
    w: &'a World,
    link: &'a HubLink<'a>,
    locale: &'a str,
) -> Ctx<'a, HubLink<'a>> {
    Ctx {
        roots: &w.roots,
        tools: w
            .installed
            .iter()
            .map(|inst| Tool {
                inst,
                manifest: inst.manifest(&hub.tools_dir),
            })
            .collect(),
        workshop: &w.workshop,
        registry: &w.registry,
        app_map: &w.app_map,
        custom: &w.settings.custom,
        link,
        locale,
    }
}

/// The items and groups a new backup can hold, with sizes.
#[tauri::command]
pub async fn backup_plan_create(
    app: AppHandle,
    locale: String,
) -> std::result::Result<Vec<super::format::Item>, BackupError> {
    let hub = app.state::<Hub>();
    let w = world(&hub).await?;
    let link = HubLink { hub: &hub };
    let c = collect::candidates(&ctx(&hub, &w, &link, locale_of(&locale))).await;
    Ok(c.into_iter().map(|c| c.item).collect())
}

/// The stored password, or the one the user typed (no keyring).
fn password(hub: &Hub, typed: Option<String>) -> Result<SecretString> {
    if let Some(p) = typed.filter(|p| !p.is_empty()) {
        return Ok(SecretString::from(p));
    }
    match hub.backup.secret.get()? {
        Some(p) => Ok(SecretString::from(p)),
        None => Err(BackupError::new(
            "backup.no-password",
            "no backup password is set",
        )),
    }
}

async fn run_create(
    hub: &Hub,
    locale: &str,
    selection: Option<Selection>,
    folder: &Path,
    kind: FileKind,
    password: &SecretString,
    undo: Option<(&Selection, Vec<restore::Undo>)>,
) -> Result<Created> {
    let _busy = hub.backup.busy.lock().await;
    let w = world(hub).await?;
    let link = HubLink { hub };
    let ctx = ctx(hub, &w, &link, locale);
    let mut candidates: Vec<Candidate> = collect::candidates(&ctx).await;
    let mut selection = selection;
    if let Some((restored, files)) = undo {
        restore::add_undo(&mut candidates, files);
        // Everything on by default, and what the restore replaces.
        let mut all = collect::default_selection(&candidates);
        for (key, groups) in restored {
            all.entry(key.clone()).or_default().extend(groups.clone());
        }
        selection = Some(all);
    }
    let selection = selection.unwrap_or_else(|| collect::default_selection(&candidates));
    // Only keys and groups that exist.
    let selection: Selection = selection
        .into_iter()
        .filter_map(|(k, groups)| {
            let c = candidates.iter().find(|c| c.item.key == k)?;
            let ok = groups
                .into_iter()
                .filter(|g| c.item.group(g).is_some())
                .collect();
            Some((k, ok))
        })
        .collect();
    create::create(
        &ctx,
        candidates,
        &selection,
        folder,
        kind,
        password,
        &hub.backup.tmp_root,
        None,
    )
    .await
}

fn record_status(app: &AppHandle, hub: &Hub, result: &Result<Created>, automatic: bool) {
    let path = hub.backup.status_path();
    let mut status = Status::load(&path);
    status.last = Some(RunStatus {
        time: chrono::Local::now().to_rfc3339(),
        outcome: match result {
            Ok(c) if c.warnings => schedule::Outcome::Warnings,
            Ok(_) => schedule::Outcome::Ok,
            Err(_) => schedule::Outcome::Error,
        },
        file: result.as_ref().ok().map(|c| c.path.display().to_string()),
        bytes: result.as_ref().map_or(0, |c| c.bytes),
        code: result.as_ref().err().map(|e| e.code.clone()),
        automatic,
    });
    if automatic {
        status.last_attempt = Some(chrono::Local::now().to_rfc3339());
    }
    if let Err(e) = status.save(&path) {
        eprintln!("backup status: {e}");
    }
    let _ = app.emit("backup-status", ());
}

/// "Back up now": the chosen items (default: everything) into the folder.
#[tauri::command]
pub async fn backup_create(
    app: AppHandle,
    locale: String,
    selection: Option<Selection>,
    password: Option<String>,
) -> std::result::Result<Created, BackupError> {
    let hub = app.state::<Hub>();
    let settings = BackupSettings::load(&hub.backup.settings_path());
    let folder = settings
        .folder
        .clone()
        .ok_or_else(|| BackupError::new("backup.no-folder", "no backup folder is set"))?;
    let pw = self::password(&hub, password)?;
    let result = run_create(
        &hub,
        locale_of(&locale),
        selection,
        &folder,
        FileKind::Manual,
        &pw,
        None,
    )
    .await;
    record_status(&app, &hub, &result, false);
    result
}

/// Whether `path` is a backup file that may be opened: a regular file
/// ending in `.tuxhub-backup`.
fn check_backup_file(path: &str) -> Result<PathBuf> {
    let p = PathBuf::from(path);
    let ok_name = p
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(&format!(".{}", schedule::EXT)));
    let regular = std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file());
    if !p.is_absolute() || !ok_name || !regular {
        return Err(BackupError::new(
            "backup.not-a-backup",
            "not a tuxhub backup file",
        ));
    }
    Ok(p)
}

#[tauri::command]
pub fn backup_check_file(path: String) -> bool {
    check_backup_file(&path).is_ok()
}

/// What is installed here, for the badges of the preview.
async fn facts(hub: &Hub, manifest: &super::format::Manifest, app_map: &AppMap) -> Facts {
    let mut facts = Facts::default();
    let installed = tools::load_all(&hub.tools_dir);
    let installer = Installer {
        programs: hub.programs.clone(),
        ..Default::default()
    };
    for item in &manifest.items {
        let plan = install::plan(&item.install, Platform::current(), app_map);
        if let Plan::Workshop { id } = &plan {
            if let Some(t) = installed.iter().find(|t| &t.entry.id == id) {
                facts
                    .tool_versions
                    .insert(id.clone(), t.version.clone().unwrap_or_else(|| "0".into()));
                facts.installed.insert(item.key.clone());
            }
            continue;
        }
        let known = installed
            .iter()
            .any(|t| collect::item_key(t).as_deref() == Some(item.key.as_str()));
        if known || installer.installed(&plan).await {
            facts.installed.insert(item.key.clone());
        }
    }
    facts
}

/// Opens a backup with its password and returns the preview.
#[tauri::command]
pub async fn backup_open(
    app: AppHandle,
    path: String,
    password: String,
    locale: String,
) -> std::result::Result<Preview, BackupError> {
    let hub = app.state::<Hub>();
    let file = check_backup_file(&path)?;
    if hub.backup.running.load(Ordering::Relaxed) {
        return Err(BackupError::new(
            "backup.busy",
            "a restore is still running",
        ));
    }
    let mut open = hub.backup.open.lock().await;
    // A new backup replaces the one opened before.
    *open = None;
    let pw = SecretString::from(password);
    let dir = create::job_dir(&hub.backup.tmp_root, "open")?;
    let _ = std::fs::remove_dir(&dir);
    let pw2 = pw.clone();
    let (file2, dir2) = (file.clone(), dir.clone());
    let opened = tokio::task::spawn_blocking(move || {
        archive::open(&file2, &pw2, Some(&dir2), archive::LIMITS)
    })
    .await
    .map_err(|e| BackupError::new("backup.io", e.to_string()))??;
    let session = Session {
        file,
        dir,
        manifest: opened.manifest,
        bad: opened.bad,
    };
    let (registry, app_map) = registries().await;
    let facts = facts(&hub, &session.manifest, &app_map).await;
    let preview = restore::preview(
        &session,
        Platform::current(),
        &app_map,
        &facts,
        &registry,
        locale_of(&locale),
    );
    *open = Some(Open {
        password: pw,
        preview: preview.clone(),
        session: Some(session),
        job: None,
    });
    Ok(preview)
}

/// Closes the opened backup and deletes its unpacked files.
#[tauri::command]
pub async fn backup_close(app: AppHandle) -> std::result::Result<(), BackupError> {
    let hub = app.state::<Hub>();
    // A running restore stops before its next step; what is done stays.
    if let Some(c) = hub.backup.cancel.lock().unwrap().as_ref() {
        c.store(true, Ordering::Relaxed);
    }
    let mut open = hub.backup.open.lock().await;
    *open = None;
    hub.backup.tasks.lock().unwrap().clear();
    Ok(())
}

/// Candidates for an app without a known counterpart ("Find…").
#[tauri::command]
pub async fn backup_find(app: AppHandle, query: String) -> Vec<(String, String)> {
    let hub = app.state::<Hub>();
    let installer = Installer {
        programs: hub.programs.clone(),
        ..Default::default()
    };
    installer.search(Platform::current(), &query).await
}

/// The restore host: what a restore does in the running hub.
struct HubHost<'a> {
    app: &'a AppHandle,
    hub: &'a Hub,
}

impl Host for HubHost<'_> {
    fn workshop_install(
        &self,
        id: &str,
        want: Option<&str>,
    ) -> impl Future<Output = Result<()>> + Send {
        let id = id.to_string();
        let want = want.map(str::to_string);
        async move {
            let have = tools::load(&self.hub.tools_dir, &id).ok();
            if !needs_install(have.as_ref(), want.as_deref()) {
                return Ok(());
            }
            match crate::tool_install(self.app.clone(), id.clone(), true).await {
                Ok(_) => Ok(()),
                // On the computer, but not in tuxhub: take it over.
                Err(e) if e.contains("already on this computer") => {
                    crate::tool_adopt(self.app.clone(), id)
                        .await
                        .map_err(|e| BackupError::new("backup.install", e))
                }
                Err(e) => Err(BackupError::new("backup.install", e)),
            }
        }
    }

    fn call(
        &self,
        id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> impl Future<Output = Result<Value>> + Send {
        let link = HubLink { hub: self.hub };
        let (id, method) = (id.to_string(), method.to_string());
        async move { link.call(&id, &method, params, timeout).await }
    }

    fn running(&self, item: &super::format::Item) -> impl Future<Output = bool> + Send {
        let inst = tools::load_all(&self.hub.tools_dir)
            .into_iter()
            .find(|t| collect::item_key(t).as_deref() == Some(item.key.as_str()));
        let flatpak = item.install.linux.as_ref().and_then(|l| l.flatpak.clone());
        let programs = self.hub.programs.clone();
        let tools_dir = self.hub.tools_dir.clone();
        async move {
            match inst {
                Some(inst) => match &inst.entry.source {
                    Source::Flatpak { flatpak_id, .. } => {
                        tools::flatpak_running(&programs, flatpak_id).await == Some(true)
                    }
                    _ => tools::app_running(&tools_dir, &inst),
                },
                // Not in tuxhub, but it may be here and run all the same.
                None => match flatpak {
                    Some(id) => tools::flatpak_running(&programs, &id).await == Some(true),
                    None => false,
                },
            }
        }
    }

    async fn known_entries(&self) -> Vec<tools::Entry> {
        let catalog = crate::local_catalog();
        let apps =
            crate::local_apps::list_cached(&self.hub.local_apps, &self.hub.programs, &catalog)
                .await;
        let mut entries: Vec<tools::Entry> =
            apps.iter().map(crate::local_apps::local_entry).collect();
        entries.extend(catalog);
        entries
    }

    fn save_record(&self, record: &Installed) -> Result<()> {
        save_restored_record(&self.hub.tools_dir, record)
    }

    fn merge_backup_settings(&self, restored: &Path) -> Result<()> {
        let path = self.hub.backup.settings_path();
        let current = BackupSettings::load(&path);
        current.merged(&BackupSettings::load(restored)).save(&path)
    }

    fn hub_changed(&self) {
        let settings = crate::system::HubSettings::load(&self.hub.hub_settings_path);
        if let Err(e) = crate::system::apply_autostart(&settings) {
            eprintln!("autostart: {e}");
        }
        *self.hub.settings.lock().unwrap() = settings;
        crate::shortcuts::rebind(self.app.clone());
        crate::hub_apps::send_all(self.app);
        let _ = self.app.emit("hub-reloaded", ());
    }

    fn progress(&self, task: &Task) {
        let mut tasks = self.hub.backup.tasks.lock().unwrap();
        if let Some(t) = tasks
            .iter_mut()
            .find(|t| t.key == task.key && t.kind == task.kind)
        {
            *t = task.clone();
        }
        let _ = self.app.emit("backup-progress", task.clone());
    }
}

/// Saves the record of a restored app. An existing record keeps the
/// installation tuxhub made and takes the sidebar choices.
fn save_restored_record(tools_dir: &Path, record: &Installed) -> Result<()> {
    let id = &record.entry.id;
    let rec = match tools::load(tools_dir, id) {
        Ok(mut existing) if tools_dir.join(id).join("tool.json").is_file() => {
            existing.pinned = record.pinned;
            existing.window = record.window;
            existing
        }
        // A tool's record comes from its installation, never from a backup:
        // its launch commands would run unchecked.
        _ if !record.adopted => return Ok(()),
        _ => record.clone(),
    };
    std::fs::create_dir_all(tools_dir.join(id)).map_err(BackupError::io)?;
    tools::save(tools_dir, &rec).map_err(|e| BackupError::new("backup.io", e))
}

/// A choice of "Find…": item key -> id of the local store.
pub type Found = BTreeMap<String, String>;

async fn run_job(app: AppHandle) {
    let hub = app.state::<Hub>();
    // The job leaves the lock while it runs, so closing, cancelling and the
    // status never wait for it.
    let job = {
        let mut open = hub.backup.open.lock().await;
        open.as_mut().and_then(|o| o.job.take())
    };
    let Some(mut job) = job else {
        hub.backup.running.store(false, Ordering::Relaxed);
        return;
    };
    let roots = match hub.backup.roots() {
        Ok(r) => r,
        Err(e) => {
            hub.backup.running.store(false, Ordering::Relaxed);
            let _ = app.emit("backup-restore-finished", e);
            return;
        }
    };
    let installer = Installer {
        programs: hub.programs.clone(),
        ..Default::default()
    };
    let host = HubHost {
        app: &app,
        hub: &hub,
    };
    restore::run(&mut job, &host, &installer, &roots, Platform::current()).await;
    let tasks = job.tasks.clone();
    *hub.backup.tasks.lock().unwrap() = tasks.clone();
    {
        // Back for Retry, unless the backup was closed meanwhile.
        let mut open = hub.backup.open.lock().await;
        if let Some(o) = open.as_mut()
            && o.job.is_none()
            && o.session.is_none()
        {
            o.job = Some(job);
        }
    }
    hub.backup.running.store(false, Ordering::Relaxed);
    crate::start_background_tools(app.clone()).await;
    let _ = app.emit("backup-restore-finished", tasks);
}

/// Starts [`run_job`] unless a restore is running.
fn start_job(app: &AppHandle) -> Result<()> {
    let hub = app.state::<Hub>();
    if hub.backup.running.swap(true, Ordering::Relaxed) {
        return Err(BackupError::new(
            "backup.busy",
            "a restore is still running",
        ));
    }
    tauri::async_runtime::spawn(run_job(app.clone()));
    Ok(())
}

/// Restores the chosen items and groups. First a backup of the current
/// state is taken (`…-before-restore`), so the restore can be undone. It has
/// this computer's backup password; only without one that of the opened
/// file, which its author knows as well. The run goes on in the background and reports
/// `backup-progress` and `backup-restore-finished`.
#[tauri::command]
pub async fn backup_restore(
    app: AppHandle,
    selection: Selection,
    found: Found,
    locale: String,
) -> std::result::Result<Vec<Task>, BackupError> {
    let hub = app.state::<Hub>();
    let (registry, _) = registries().await;
    let (password, folder, undo) = {
        let open = hub.backup.open.lock().await;
        let o = open
            .as_ref()
            .ok_or_else(|| BackupError::new("backup.not-open", "no backup is open"))?;
        if o.job.is_some() {
            return Err(BackupError::new(
                "backup.busy",
                "this backup is being restored",
            ));
        }
        let settings = BackupSettings::load(&hub.backup.settings_path());
        let folder = match settings.folder.filter(|f| f.is_dir()) {
            Some(f) => f,
            None => {
                std::fs::create_dir_all(&hub.backup.local_backups).map_err(BackupError::io)?;
                hub.backup.local_backups.clone()
            }
        };
        let undo = match &o.session {
            Some(s) => restore::undo_files(s, &selection, &hub.backup.roots()?, &registry)?,
            None => vec![],
        };
        let password = self::password(&hub, None).unwrap_or_else(|_| o.password.clone());
        (password, folder, undo)
    };
    // The undo: a backup of everything as it is now.
    run_create(
        &hub,
        locale_of(&locale),
        None,
        &folder,
        FileKind::BeforeRestore,
        &password,
        Some((&selection, undo)),
    )
    .await
    .map_err(|e| BackupError::new("backup.before-restore", e.message))?;

    let mut open = hub.backup.open.lock().await;
    let o = open
        .as_mut()
        .ok_or_else(|| BackupError::new("backup.not-open", "no backup is open"))?;
    let session = o
        .session
        .take()
        .ok_or_else(|| BackupError::new("backup.busy", "this backup is being restored"))?;
    let mut plans: BTreeMap<String, Plan> = o
        .preview
        .items
        .iter()
        .map(|i| (i.key.clone(), i.plan.clone()))
        .collect();
    let mut selection = selection;
    for (key, id) in found {
        let install = match Platform::current() {
            Platform::Linux => install::found_linux(&id),
            Platform::Windows => install::found_windows(&id),
        };
        let (_, app_map) = registries().await;
        if let Some(i) = install
            && plans.get(&key) == Some(&Plan::Unknown)
        {
            plans.insert(
                key.clone(),
                install::plan(&i, Platform::current(), &app_map),
            );
            selection.entry(key).or_default();
        }
    }
    // The found ones may now be chosen; everything else as the preview allows.
    let mut preview = o.preview.clone();
    for item in preview.items.iter_mut() {
        if let Some(p) = plans.get(&item.key)
            && item.plan == Plan::Unknown
            && *p != Plan::Unknown
            && item.disabled.is_none()
        {
            item.plan = p.clone();
        }
    }
    let selection = restore::allowed(&preview, &selection)
        .into_iter()
        .filter(|(k, _)| plans.get(k) != Some(&Plan::Unknown) || k == "hub")
        .collect();
    let mut job = Job::new(session, selection, plans);
    job.registry = registry;
    *hub.backup.cancel.lock().unwrap() = Some(job.cancel.clone());
    let tasks = job.tasks.clone();
    *hub.backup.tasks.lock().unwrap() = tasks.clone();
    o.job = Some(job);
    drop(open);
    start_job(&app)?;
    Ok(tasks)
}

/// Runs what is open again. `skip_settings`: apps whose settings are left
/// out because they keep running.
#[tauri::command]
pub async fn backup_restore_retry(
    app: AppHandle,
    skip_settings: Vec<String>,
) -> std::result::Result<Vec<Task>, BackupError> {
    let hub = app.state::<Hub>();
    if hub.backup.running.load(Ordering::Relaxed) {
        return Err(BackupError::new(
            "backup.busy",
            "a restore is still running",
        ));
    }
    let tasks = {
        let mut open = hub.backup.open.lock().await;
        let job = open
            .as_mut()
            .and_then(|o| o.job.as_mut())
            .ok_or_else(|| BackupError::new("backup.not-open", "no restore to continue"))?;
        job.cancel.store(false, Ordering::Relaxed);
        job.skip_settings.extend(skip_settings);
        for t in job.tasks.iter_mut() {
            // Failed, waiting and cancelled tasks run again; done and
            // deliberately skipped ones stay.
            let again = matches!(t.state, State::Failed { .. } | State::NeedsClose)
                || matches!(&t.state, State::Skipped { reason } if reason == "not-installed" || reason == install::CANCELLED);
            if again {
                t.state = State::Waiting;
            }
        }
        job.tasks.clone()
    };
    *hub.backup.tasks.lock().unwrap() = tasks.clone();
    start_job(&app)?;
    Ok(tasks)
}

/// Stops the restore before its next step; what is done stays.
#[tauri::command]
pub fn backup_restore_cancel(app: AppHandle) {
    let hub = app.state::<Hub>();
    if let Some(c) = hub.backup.cancel.lock().unwrap().as_ref() {
        c.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
pub fn backup_restore_tasks(app: AppHandle) -> Vec<Task> {
    app.state::<Hub>().backup.tasks.lock().unwrap().clone()
}

#[derive(Serialize)]
pub struct StatusView {
    pub last: Option<RunStatus>,
    pub next: Option<String>,
    pub folder: Option<String>,
    pub folder_available: bool,
    pub password_set: bool,
    /// `false`: there is no keyring; the schedule pauses.
    pub keyring: bool,
    pub frequency: schedule::Frequency,
    pub running: bool,
}

#[tauri::command]
pub async fn backup_status(app: AppHandle) -> StatusView {
    // The keyring answers over D-Bus and may ask to unlock: never on the
    // window's thread.
    let handle = app.clone();
    let (password_set, keyring) = tauri::async_runtime::spawn_blocking(move || {
        secret::state(&*handle.state::<Hub>().backup.secret)
    })
    .await
    .unwrap_or((false, false));
    let hub = app.state::<Hub>();
    let settings = BackupSettings::load(&hub.backup.settings_path());
    let status = Status::load(&hub.backup.status_path());

    StatusView {
        last: status.last,
        next: schedule::next_slot(&settings, chrono::Local::now()).map(|t| t.to_rfc3339()),
        folder_available: settings.folder.as_ref().is_some_and(|f| f.is_dir()),
        folder: settings.folder.map(|f| f.display().to_string()),
        password_set,
        keyring,
        frequency: settings.frequency,
        running: hub.backup.busy.try_lock().is_err(),
    }
}

#[tauri::command]
pub fn backup_settings_get(app: AppHandle) -> BackupSettings {
    BackupSettings::load(&app.state::<Hub>().backup.settings_path())
}

#[tauri::command]
pub fn backup_settings_set(
    app: AppHandle,
    settings: BackupSettings,
) -> std::result::Result<(), BackupError> {
    settings.validate()?;
    let hub = app.state::<Hub>();
    let path = hub.backup.settings_path();
    let before = BackupSettings::load(&path);
    // A plan that was just switched on starts with the next time, not at once.
    if before.frequency != settings.frequency
        || before.time != settings.time
        || before.weekday != settings.weekday
    {
        let sp = hub.backup.status_path();
        let mut status = Status::load(&sp);
        status.last_attempt = Some(chrono::Local::now().to_rfc3339());
        status.save(&sp)?;
    }
    settings.save(&path)?;
    let _ = app.emit("backup-status", ());
    Ok(())
}

#[tauri::command]
pub async fn backup_password_set(
    app: AppHandle,
    password: String,
    repeated: String,
) -> std::result::Result<(), BackupError> {
    secret::check_new(&password, &repeated)?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        handle.state::<Hub>().backup.secret.set(&password)
    })
    .await
    .map_err(|e| BackupError::new("backup.keyring", e.to_string()))??;
    let _ = app.emit("backup-status", ());
    Ok(())
}

#[derive(Serialize)]
pub struct AddedFolder {
    pub pattern: String,
    pub files: u64,
    pub bytes: u64,
}

/// "Also back up…": a folder below the home folder becomes a group of the
/// item. No links on the way, no folder outside home.
#[tauri::command]
pub fn backup_folder_add(
    app: AppHandle,
    key: String,
    path: String,
) -> std::result::Result<AddedFolder, BackupError> {
    let hub = app.state::<Hub>();
    if !super::format::valid_key(&key) {
        return Err(BackupError::new("backup.bad-folder", "invalid item"));
    }
    let roots = hub.backup.roots()?;
    let p = match path.strip_prefix("~/") {
        Some(rest) => roots.home.join(rest),
        None => PathBuf::from(&path),
    };
    let meta = std::fs::symlink_metadata(&p)
        .map_err(|_| BackupError::new("backup.bad-folder", "the folder does not exist"))?;
    if !meta.is_dir()
        || !p.is_absolute()
        || !paths::inside_without_links(&roots.home, &p)
        || p == roots.home
    {
        return Err(BackupError::new(
            "backup.bad-folder",
            "only folders inside the home folder",
        ));
    }
    let rel = p
        .strip_prefix(&roots.home)
        .ok()
        .and_then(|r| {
            r.components()
                .map(|c| c.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()
        })
        .map(|v| v.join("/"))
        .ok_or_else(|| BackupError::new("backup.bad-folder", "the folder name is not UTF-8"))?;
    // Only what a restore will write back.
    if !restore::custom_folder_ok(&rel) {
        return Err(BackupError::new(
            "backup.bad-folder",
            "hidden and program folders cannot be added",
        ));
    }
    let pattern = format!("{{home}}/{rel}");
    let found = paths::walk(&p, &rel, &[])?;
    let path_s = hub.backup.settings_path();
    let mut settings = BackupSettings::load(&path_s);
    let list = settings.custom.entry(key).or_default();
    if !list.contains(&pattern) {
        list.push(pattern.clone());
    }
    settings.validate()?;
    settings.save(&path_s)?;
    Ok(AddedFolder {
        pattern,
        files: found.len() as u64,
        bytes: found.iter().map(|f| f.bytes).sum(),
    })
}

#[tauri::command]
pub fn backup_folder_remove(
    app: AppHandle,
    key: String,
    pattern: String,
) -> std::result::Result<(), BackupError> {
    let hub = app.state::<Hub>();
    let path = hub.backup.settings_path();
    let mut settings = BackupSettings::load(&path);
    if let Some(list) = settings.custom.get_mut(&key) {
        list.retain(|p| *p != pattern);
        if list.is_empty() {
            settings.custom.remove(&key);
        }
    }
    settings.save(&path)
}

/// The welcome page is shown once, on the first start.
#[tauri::command]
pub fn backup_first_run(app: AppHandle) -> bool {
    app.state::<Hub>().backup.first_run.load(Ordering::Relaxed)
}

#[tauri::command]
pub fn backup_first_run_done(app: AppHandle) {
    app.state::<Hub>()
        .backup
        .first_run
        .store(false, Ordering::Relaxed);
}

/// Shows a desktop notification where the system has `notify-send`.
fn notify(summary: &str, body: &str) {
    #[cfg(unix)]
    {
        if let Some(p) = crate::embed::which("notify-send") {
            let _ = std::process::Command::new(p)
                .args(["--app-name=tuxhub", "--icon=tuxhub", summary, body])
                .stdin(std::process::Stdio::null())
                .spawn();
        }
    }
    #[cfg(windows)]
    let _ = (summary, body);
}

/// One scheduled backup when it is due.
async fn scheduled(app: &AppHandle) {
    let hub = app.state::<Hub>();
    let settings = BackupSettings::load(&hub.backup.settings_path());
    let status = Status::load(&hub.backup.status_path());
    if !schedule::due(&settings, status.last_attempt(), chrono::Local::now()) {
        return;
    }
    let german = crate::system::german();
    let result = match (&settings.folder, hub.backup.secret.get()) {
        (_, Err(e)) => Err(e),
        (_, Ok(None)) => Err(BackupError::new(
            "backup.no-password",
            "no backup password is set",
        )),
        (None, _) => Err(BackupError::new(
            "backup.no-folder",
            "no backup folder is set",
        )),
        (Some(folder), Ok(Some(pw))) => {
            let pw = SecretString::from(pw);
            let r = run_create(
                &hub,
                if german { "de" } else { "en" },
                None,
                folder,
                FileKind::Auto,
                &pw,
                None,
            )
            .await;
            if r.is_ok()
                && let Err(e) = schedule::thin_folder(
                    folder,
                    chrono::Local::now().naive_local(),
                    &schedule::host_name(),
                )
            {
                eprintln!("backup thinning: {e}");
            }
            r
        }
    };
    record_status(app, &hub, &result, true);
    if let Err(e) = &result {
        // Without a keyring the schedule pauses quietly; the page says so.
        if e.code != "backup.no-keyring" {
            let (title, body) = if german {
                (
                    "Backup fehlgeschlagen",
                    "tuxhub konnte das geplante Backup nicht anlegen. Mehr unter Einstellungen → Backup.",
                )
            } else {
                (
                    "Backup failed",
                    "tuxhub could not create the scheduled backup. See Settings → Backup.",
                )
            };
            notify(title, body);
        }
    }
}

/// Checks the schedule every minute, the first time 5 minutes after start.
pub fn spawn_scheduler(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(CATCH_UP_DELAY).await;
        loop {
            scheduled(&app).await;
            tokio::time::sleep(TICK).await;
        }
    });
}

/// Whether restoring a tool of the store installs or updates it: when it
/// is missing or older than in the backup. A tool shipped with tuxhub is
/// never installed; only its data is restored.
fn needs_install(have: Option<&tools::Installed>, want: Option<&str>) -> bool {
    let Some(inst) = have else {
        return true;
    };
    if matches!(inst.entry.source, tools::Source::Builtin) {
        return false;
    }
    let have = inst.version.as_deref().unwrap_or_default();
    want.is_some_and(|w| restore::version_newer(w, have))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::collect::tests::installed;

    fn tool(source: crate::tools::Source, version: &str) -> crate::tools::Installed {
        let mut inst = crate::tools::Installed::new(
            serde_json::from_value(serde_json::json!({
                "id": "systems", "name": "Systems", "repo": "o/r",
                "source": { "type": "github-release", "asset": "*.tar.gz" },
            }))
            .unwrap(),
        );
        inst.entry.source = source;
        inst.version = Some(version.into());
        inst
    }

    /// Randfall 15: a backup of tuxhub 0.17.0 holds Systems 0.6.0 from the
    /// store; tuxhub 0.18.0 ships it, so only its data is restored, also when
    /// a backup of a newer tuxhub names a newer Systems.
    #[test]
    fn a_shipped_tool_is_never_installed_from_a_backup() {
        use crate::tools::Source;
        let builtin = tool(Source::Builtin, "0.18.0");
        assert!(!needs_install(Some(&builtin), Some("0.6.0")));
        assert!(!needs_install(Some(&builtin), Some("0.19.0")));
        assert!(!needs_install(Some(&builtin), None));
        let store = tool(
            Source::GithubRelease {
                asset: "*.tar.gz".into(),
            },
            "0.5.0",
        );
        assert!(needs_install(Some(&store), Some("0.6.0")));
        assert!(!needs_install(Some(&store), Some("0.5.0")));
        assert!(needs_install(None, Some("0.6.0")));
    }

    /// On a fresh computer the record's folder does not exist yet; an
    /// existing record keeps its installation and takes the sidebar choices.
    #[test]
    fn restored_records_are_saved_on_a_fresh_computer() {
        let dir = std::env::temp_dir().join(format!("tuxhub-records-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut rec = installed(
            "local.discord",
            Source::Flatpak {
                flatpak_id: "com.discordapp.Discord".into(),
                remote: "flathub".into(),
            },
            true,
        );
        rec.pinned = false;
        save_restored_record(&dir, &rec).unwrap();
        assert!(!tools::load(&dir, "local.discord").unwrap().pinned);
        let mut existing = tools::load(&dir, "local.discord").unwrap();
        existing.installation = tools::Installation::System;
        tools::save(&dir, &existing).unwrap();
        rec.pinned = true;
        save_restored_record(&dir, &rec).unwrap();
        let after = tools::load(&dir, "local.discord").unwrap();
        assert!(after.pinned);
        assert_eq!(after.installation, tools::Installation::System);
        // A tool that is not installed gets no record from the backup.
        let tool = installed(
            "push-to-mute",
            Source::GithubRelease { asset: "x".into() },
            false,
        );
        save_restored_record(&dir, &tool).unwrap();
        assert!(!dir.join("push-to-mute").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
