mod admin;
mod appstream;
mod backup;
mod builtin;
mod commands;
mod embed;
mod github;
mod guard;
mod hub_apps;
mod live;
mod local_apps;
mod local_move;
mod local_remove;
mod local_updates;
mod manifest;
mod native;
mod platform;
mod self_update;
mod shortcuts;
mod sidebar;
mod system;
mod tools;
mod updates;
mod webui;
#[cfg(any(windows, test))]
mod win_apps;

use commands::*;
use manifest::Manifest;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use tauri::http::{Response, StatusCode, header};
use tauri::{AppHandle, Emitter, Manager};
use tools::{Entry, Installed, Source};

/// Repository the workshop index is loaded from.
const WORKSHOP_REPO: &str = "SirSnolte/tuxhub";
const WORKSHOP_PATH: &str = "registry/index.json";
/// Bundled index, used when GitHub is not reachable.
const WORKSHOP_BUNDLED: &str = include_str!("../../registry/index.json");

/// Time a live service started by tuxhub has to open its socket.
const LIVE_START_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// Time a service started elsewhere gets after tuxhub's own start ended.
const STARTED_ELSEWHERE_WAIT: std::time::Duration = std::time::Duration::from_millis(1000);
/// Time a live application has to quit before it is ended with SIGTERM.
const QUIT_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

pub struct Hub {
    tools_dir: PathBuf,
    settings_dir: PathBuf,
    hub_settings_path: PathBuf,
    runtime: native::Runtime,
    shortcuts: std::sync::Mutex<shortcuts::Status>,
    settings: std::sync::Mutex<system::HubSettings>,
    /// Tool id -> newer version
    updates: std::sync::Mutex<std::collections::BTreeMap<String, String>>,
    /// Running sessions of applications shown inside tuxhub
    embeds: embed::Sessions,
    /// Version that ran before an update, until the interface has shown it.
    updated_from: std::sync::Mutex<Option<String>>,
    /// Connections to applications with a live interface
    live: live::Live,
    /// Tool id -> lock held while tuxhub starts its live service
    live_starts:
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    /// flatpak, rpm and dpkg-query, which tell where apps are installed
    programs: tools::Programs,
    /// Installed apps found on this PC, with the newest application folder
    /// time they were built for.
    local_apps: std::sync::Mutex<local_apps::Cache>,
    /// Pending updates of the start menu apps.
    local_updates: std::sync::Mutex<local_updates::Pending>,
    /// Held while `sidebar.json` is read, changed and written.
    sidebar_lock: std::sync::Mutex<()>,
    /// The folder of the entries the desktop starts at login.
    autostart_dir: PathBuf,
    /// Backup and restore.
    backup: backup::commands::BackupState,
    /// Whether Systems, shipped with tuxhub, is ready (System page).
    system: std::sync::Mutex<SystemStatus>,
    hidden: std::sync::Mutex<system::Hidden>,
}

/// The state of Systems for the System page.
#[derive(Debug, Clone, Default, Serialize)]
struct SystemStatus {
    /// Copied, set up and its service started.
    ready: bool,
    /// Why it is not ready, or why the shipped version could not be copied.
    error: Option<String>,
    /// The interface of Systems, relative to its folder, once there is a
    /// copy (also an older one, when the shipped one could not be copied).
    ui: Option<String>,
}

impl Hub {
    #[cfg(test)]
    pub(crate) fn for_test(tools_dir: PathBuf, settings_dir: PathBuf) -> Self {
        let backup = backup::commands::BackupState::new(
            settings_dir.clone(),
            settings_dir.join("cache"),
            settings_dir.join("data"),
            false,
        );
        Self {
            hub_settings_path: settings_dir.join("hub.json"),
            autostart_dir: settings_dir.join("autostart"),
            tools_dir,
            settings_dir,
            runtime: native::Runtime::default(),
            shortcuts: Default::default(),
            settings: Default::default(),
            updates: Default::default(),
            embeds: Default::default(),
            updated_from: Default::default(),
            live: live::Live::new(None, std::sync::Arc::new(|_| {})),
            live_starts: Default::default(),
            system: Default::default(),
            hidden: Default::default(),
            programs: Default::default(),
            local_apps: Default::default(),
            local_updates: Default::default(),
            sidebar_lock: Default::default(),
            backup,
        }
    }

    fn settings_path(&self, id: &str) -> PathBuf {
        self.settings_dir.join(format!("{id}.json"))
    }

    /// Manifest defaults, overridden by the saved values.
    fn settings(&self, id: &str, m: &Manifest) -> Map<String, Value> {
        let mut values = m.default_settings();
        if let Ok(s) = std::fs::read_to_string(self.settings_path(id))
            && let Ok(Value::Object(saved)) = serde_json::from_str(&s)
        {
            for (k, v) in saved {
                if values.contains_key(&k) {
                    values.insert(k, v);
                }
            }
        }
        values
    }

    fn dyn_shortcuts_path(&self, id: &str) -> PathBuf {
        self.settings_dir.join(format!("{id}.shortcuts.json"))
    }

    /// Hotkeys a tool reported at runtime (for example one per macro).
    pub(crate) fn dyn_shortcuts(&self, id: &str) -> Vec<DynShortcut> {
        std::fs::read_to_string(self.dyn_shortcuts_path(id))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn load(&self, id: &str) -> Result<(Installed, Manifest), String> {
        let inst = tools::load(&self.tools_dir, id)?;
        let m = inst.manifest(&self.tools_dir);
        Ok((inst, m))
    }
}

// ---------------------------------------------------------------- Workshop

// ---------------------------------------------------------- Installed apps

// ----------------------------------------------------------------- Sidebar

// ------------------------------------------------------------------- Tools

// ---------------------------------------------------------- Live interface

// ------------------------------------------------------- Hub & Updates

// --------------------------------------------------------------- Uninstall

// --------------------------------------------------- Im Hub anzeigen

// ------------------------------------------------------------------ System

// ------------------------------------------------------- tool://-Protokoll

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        // Must be the first plugin: a second launch only brings the window to the front.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            let page = page_arg(args);
            system::show_window_at(app, page.is_none());
            if let Some(page) = page {
                let _ = app.emit("open-page", page);
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(guard::plugin());
    #[cfg(windows)]
    let builder = builder.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(|app, shortcut, event| shortcuts::handle(app, shortcut, event.state))
            .build(),
    );
    builder
        .register_uri_scheme_protocol("tool", |ctx, req| serve_tool(ctx.app_handle(), req.uri()))
        .register_uri_scheme_protocol("appicon", |_ctx, req| serve_app_icon(req.uri()))
        .register_asynchronous_uri_scheme_protocol("toolweb", |ctx, req, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                responder.respond(webui::proxy(&app, req).await);
            });
        })
        .setup(|app| {
            // The window says what each password prompt is for.
            let handle = app.handle().clone();
            admin::on_prompt(move |prompt| {
                let _ = handle.emit("admin-prompt", prompt);
            });
            let tools_dir = app.path().app_data_dir()?.join("tools");
            let config_dir = app.path().app_config_dir()?;
            let settings_dir = config_dir.join("settings");
            std::fs::create_dir_all(&tools_dir)?;
            std::fs::create_dir_all(&settings_dir)?;
            let hub_settings_path = config_dir.join("hub.json");
            // Before the version file exists, this installation never ran.
            let first_run = !config_dir.join("version").exists();
            let settings = system::HubSettings::load(&hub_settings_path);
            let updated_from = system::record_version(
                &config_dir.join("version"),
                &app.package_info().version.to_string(),
            );
            // Keep the autostart entry pointing to the running installation.
            if settings.autostart
                && let Err(e) = system::apply_autostart(&settings)
            {
                eprintln!("autostart: {e}");
            }
            // Notifications of live applications go to every window.
            let handle = app.handle().clone();
            let live = live::Live::new(
                std::env::var_os("XDG_RUNTIME_DIR")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute()),
                std::sync::Arc::new(move |event: live::LiveEvent| {
                    if event.method == "shortcuts" {
                        tool_shortcuts_changed(&handle, &event.tool, &event.params);
                    }
                    let _ = handle.emit("live-event", event);
                }),
            );
            app.manage(Hub {
                tools_dir,
                settings_dir,
                hub_settings_path,
                runtime: native::Runtime::default(),
                shortcuts: Default::default(),
                settings: std::sync::Mutex::new(settings),
                updates: Default::default(),
                embeds: Default::default(),
                updated_from: std::sync::Mutex::new(updated_from.clone()),
                live,
                live_starts: Default::default(),
                system: Default::default(),
                hidden: Default::default(),
                programs: Default::default(),
                local_apps: Default::default(),
                local_updates: Default::default(),
                sidebar_lock: Default::default(),
                autostart_dir: local_apps::autostart_dir(),
                backup: backup::commands::BackupState::new(
                    config_dir.clone(),
                    app.path().app_cache_dir()?,
                    app.path().app_data_dir()?,
                    first_run,
                ),
            });
            app.state::<Hub>().backup.cleanup();
            // Tools that ask for the apps of the sidebar get them after hello.
            let handle = app.handle().clone();
            app.state::<Hub>()
                .live
                .set_on_hello(std::sync::Arc::new(move |id: &str| {
                    hub_apps::send_to(&handle, id)
                }));
            backup::commands::spawn_scheduler(app.handle().clone());

            if let Err(e) = system::setup_tray(app.handle()) {
                eprintln!("tray icon not available: {e}");
            }
            // The window starts hidden and stays hidden only when started with --minimized.
            // After an update it is shown anyway: the restart keeps the arguments of the
            // autostart, and a window that disappears looks like a crash.
            if updated_from.is_some() || !std::env::args().any(|a| a == system::MINIMIZED_ARG) {
                system::show_window(app.handle());
            } else {
                system::window_hidden(app.handle());
            }
            shortcuts::rebind(app.handle().clone());
            updates::spawn_checker(app.handle().clone());
            tauri::async_runtime::spawn(start_system(app.handle().clone()));
            tauri::async_runtime::spawn(start_background_tools(app.handle().clone()));
            let embed_dir = app
                .state::<Hub>()
                .tools_dir
                .parent()
                .map(|p| p.join("embed"));
            if let Some(dir) = embed_dir {
                tauri::async_runtime::spawn(async move { embed::cleanup_stale(&dir).await });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let to_tray = window.label() == "main"
                    && app.state::<Hub>().settings.lock().unwrap().close_to_tray
                    && app.try_state::<system::TrayItems>().is_some();
                if to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                    system::window_hidden(app);
                }
            }
        })
        .invoke_handler(guard::own_page_only(tauri::generate_handler![
            commands::startup::system_status,
            system::window_unload,
            commands::workshop::workshop_list,
            commands::workshop::workshop_readme,
            commands::install::tool_install,
            commands::install::tool_adopt,
            commands::installed::local_apps_list,
            commands::pins::sidebar_pin,
            commands::pins::sidebar_unpin,
            commands::pins::sidebar_set_order,
            commands::installed::local_updates_check,
            commands::installed::local_apps_update,
            commands::installed::local_app_remove_preview,
            commands::installed::tool_remove_preview,
            commands::installed::local_app_remove,
            commands::installed::local_app_move,
            commands::installed::local_app_move_folder,
            commands::installed::local_app_launch,
            commands::hub_settings::app_area_set,
            commands::hub_settings::workshop_prefs_set,
            commands::manage::tool_remove_copy,
            commands::manage::tool_dismiss_duplicate,
            commands::manage::tool_forget,
            commands::running::tool_list,
            commands::running::tool_launch,
            commands::running::tool_app_running,
            commands::running::tool_set_window,
            commands::running::tool_run_state,
            commands::running::tool_quit,
            commands::manage::tool_uninstall,
            commands::manage::tool_check_update,
            commands::manage::tool_link_local,
            commands::manage::get_settings,
            commands::manage::save_settings,
            commands::manage::tool_action,
            commands::manage::tool_call,
            commands::manage::tool_stop,
            commands::hub_settings::shortcut_status,
            commands::hub_settings::shortcuts_configure,
            commands::hub_settings::hub_settings_get,
            commands::hub_settings::hub_settings_set,
            commands::hub_settings::updates_list,
            commands::hub_settings::updates_check,
            commands::hub_settings::self_updated_from,
            self_update::self_update_install,
            commands::panels::tool_web_status,
            commands::panels::tool_web_window,
            commands::panels::embed_missing,
            commands::hub_settings::platform_info,
            commands::panels::embed_start,
            commands::panels::embed_status,
            commands::panels::embed_stop,
            commands::manage::live_status,
            commands::manage::live_schema,
            commands::manage::live_get,
            commands::manage::live_set,
            commands::manage::live_action,
            commands::manage::live_call,
            commands::serve::files_check,
            backup::commands::backup_plan_create,
            backup::commands::backup_create,
            backup::commands::backup_check_file,
            backup::commands::backup_open,
            backup::commands::backup_close,
            backup::commands::backup_find,
            backup::commands::backup_restore,
            backup::commands::backup_restore_retry,
            backup::commands::backup_restore_cancel,
            backup::commands::backup_restore_tasks,
            backup::commands::backup_status,
            backup::commands::backup_settings_get,
            backup::commands::backup_settings_set,
            backup::commands::backup_password_set,
            backup::commands::backup_folder_add,
            backup::commands::backup_folder_remove,
            backup::commands::backup_first_run,
            backup::commands::backup_first_run_done,
        ]))
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            match event {
                // The interface was unloaded: tuxhub goes on in the tray.
                tauri::RunEvent::ExitRequested {
                    code: None, api, ..
                } if app.state::<Hub>().hidden.lock().unwrap().is_unloaded() => {
                    api.prevent_exit();
                }
                tauri::RunEvent::Exit => tauri::async_runtime::block_on(stop_children(app)),
                _ => {}
            }
        });
}

/// On exit: stops the tool processes and the sessions of applications shown
/// inside tuxhub.
async fn stop_children<R: tauri::Runtime>(app: &AppHandle<R>) {
    let hub = app.state::<Hub>();
    futures_util::join!(embed::stop_all(app), hub.runtime.stop_all());
}

/// Tests that run on both systems.
#[cfg(test)]
mod platform_tests;

/// Linux behavior: these tests run programs and fake ones as shell scripts.
#[cfg(all(test, unix))]
mod tests;
