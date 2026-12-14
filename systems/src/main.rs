// No console window when the service starts on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};
use tuxhub_systems::backup::{self, Roots};
use tuxhub_systems::platform::{self, InstanceLock};
use tuxhub_systems::{client, daemon, hub, integration};

/// Monitors and controls the whole PC: programs, hardware and automations.
/// Without a command, tuxhub opens on its System page.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the background service in the foreground
    Daemon,
    /// Show whether the service runs
    Status,
    /// Print the specs of this PC: system, mainboard, processor, graphics,
    /// memory, drives and network
    Specs {
        /// As JSON instead of text
        #[arg(long)]
        json: bool,
    },
    /// Show what uses the space of the drive with your home folder. Deletes
    /// nothing
    Cleanup,
    /// Start a program through Systems: first its automations, then the
    /// command after `--`
    #[command(hide = true)]
    Launch {
        id: String,
        #[arg(last = true, required = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// List the programs, or add one by its program file or menu entry
    Programs {
        #[command(subcommand)]
        action: ListAction,
    },
    /// List the automations, or run one
    Automations {
        #[command(subcommand)]
        action: RunAction,
    },
    /// Show the fans and pumps, or show and switch the fan profile
    Fans {
        #[command(subcommand)]
        action: Option<FansAction>,
    },
    /// Set up, check or remove the helper for network rules
    Helper {
        #[command(subcommand)]
        action: HelperAction,
    },
    /// Back up or restore the settings, programs, automations and scripts
    Backup {
        #[command(subcommand)]
        action: BackupAction,
    },
    /// Remove a copy installed with the former `install` command (run by
    /// tuxhub at its start)
    #[command(hide = true)]
    MigrateStandalone,
    /// Remove the helper, its services and the polkit actions (run as root
    /// by the package scripts of tuxhub when tuxhub is removed)
    #[command(hide = true)]
    PackageRemove,
}

#[derive(Subcommand)]
enum ListAction {
    List,
    Add { file: PathBuf },
}

#[derive(Subcommand)]
enum RunAction {
    List,
    Run { id: String },
}

#[derive(Subcommand)]
enum FansAction {
    /// List the profiles, or switch to one (by ID or name)
    Profile { name: Option<String> },
}

#[derive(Subcommand)]
enum HelperAction {
    /// Install it (asks for the administrator password)
    Setup,
    Status,
    /// Remove it with all its rules
    Remove,
}

#[derive(Subcommand)]
enum BackupAction {
    /// Write the chosen groups into a new or empty private folder
    Export {
        dir: PathBuf,
        /// Comma-separated groups: settings, programs, automations, scripts,
        /// history (default: all but history)
        #[arg(long, value_delimiter = ',')]
        groups: Option<Vec<String>>,
    },
    /// Replace the chosen groups with those of a backup folder
    Import {
        dir: PathBuf,
        /// Comma-separated groups (default: all but history)
        #[arg(long, value_delimiter = ',')]
        groups: Option<Vec<String>>,
    },
}

fn main() {
    attach_console();
    let cli = Cli::parse();
    let result = match cli.command {
        None => hub::open_system_page(),
        Some(cmd) => run(cmd),
    };
    if let Err(e) = result {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

/// A program of the Windows subsystem has no console of its own; commands
/// print to the console they were started from.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    if std::env::args_os().len() > 1 {
        // SAFETY: no preconditions; fails harmlessly without a parent console.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

#[cfg(unix)]
fn attach_console() {}

fn run(cmd: Command) -> io::Result<()> {
    match cmd {
        Command::Daemon => {
            // tuxhub was removed: no start at login without it.
            if let Some(removed) = integration::withdraw_without_tuxhub()? {
                eprintln!("tuxhub was removed; Systems no longer starts at login.");
                for path in removed {
                    eprintln!("Removed {}", path.display());
                }
                return Ok(());
            }
            if !daemon::run()? {
                eprintln!("The service is already running.");
            }
            Ok(())
        }
        Command::Status => {
            let s = client::request("status", Value::Null)?;
            println!(
                "Systems {} is running on {}.",
                s["version"].as_str().unwrap_or("?"),
                s["os"].as_str().unwrap_or("?")
            );
            Ok(())
        }
        Command::Cleanup => tuxhub_systems::cleanup::print().map_err(io::Error::other),
        Command::Specs { json } => {
            let specs = client::request("systems.specs", Value::Null)?;
            if json {
                let out = serde_json::to_string_pretty(&json!({
                    "system": specs["system"],
                    "items": specs["items"],
                }))
                .map_err(io::Error::other)?;
                println!("{out}");
            } else {
                print!("{}", specs["text"].as_str().unwrap_or_default());
            }
            Ok(())
        }
        Command::Launch { id, command } => tuxhub_systems::launch::run(&id, &command),
        Command::Programs { action } => match action {
            ListAction::List => print_list("systems.programs.list", "programs"),
            ListAction::Add { file } => {
                let file = std::path::absolute(file)?;
                let r = client::request("systems.programs.add_file", json!({ "path": file }))?;
                println!("{}", r["program"]["id"].as_str().unwrap_or_default());
                Ok(())
            }
        },
        Command::Automations { action } => match action {
            RunAction::List => print_list("systems.automations.list", "automations"),
            RunAction::Run { id } => {
                let r = client::request("systems.automations.run", json!({ "id": id }))?;
                println!(
                    "{}",
                    if r["started"] == json!(true) {
                        "Started."
                    } else {
                        "Still running."
                    }
                );
                Ok(())
            }
        },
        Command::Fans { action } => fans_command(action),
        Command::Helper { action } => {
            match action {
                HelperAction::Setup => {
                    let state =
                        tuxhub_systems::fans::run_setup(&tuxhub_systems::paths::config_dir()?)
                            .map_err(io::Error::other)?;
                    println!("fan driver: {state}");
                }
                HelperAction::Remove => {
                    tuxhub_systems::fans::run_remove(&tuxhub_systems::paths::config_dir()?)
                        .map_err(io::Error::other)?
                }
                HelperAction::Status => {}
            }
            println!(
                "{}",
                tuxhub_systems::helper::status()["state"]
                    .as_str()
                    .unwrap_or_default()
            );
            Ok(())
        }
        Command::Backup { action } => backup_command(action),
        Command::MigrateStandalone => {
            match integration::migrate_standalone()? {
                integration::Migration::Nothing => {}
                integration::Migration::Removed(paths) => {
                    for path in paths {
                        println!("Removed {}", path.display());
                    }
                }
                integration::Migration::Kept(why) => eprintln!("Kept the registration, {why}"),
            }
            Ok(())
        }
        Command::PackageRemove => integration::package_remove(),
    }
}

/// Prints id, state and name of each entry.
fn print_list(method: &str, key: &str) -> io::Result<()> {
    let r = client::request(method, Value::Null)?;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    for x in r[key].as_array().into_iter().flatten() {
        println!(
            "{:<32} {:<12} {}",
            text(&x["id"]),
            text(&x["state"]),
            text(&x["name"])
        );
    }
    Ok(())
}

/// `tuxhub-systems fans [profile [<name>]]`.
fn fans_command(action: Option<FansAction>) -> io::Result<()> {
    let r = client::request("systems.fans.get", Value::Null)?;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let profiles = r["config"]["profiles"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    match action {
        None => {
            for f in r["fans"].as_array().into_iter().flatten() {
                let name = r["config"]["fans"][text(&f["id"])]["name"]
                    .as_str()
                    .map_or_else(|| text(&f["header"]), str::to_string);
                let rpm = f["rpm"].as_u64().map_or("–".into(), |n| format!("{n} rpm"));
                let out = f["output"]
                    .as_u64()
                    .or(f["percent"].as_u64())
                    .map_or("–".into(), |n| format!("{n} %"));
                let who = f["reason"].as_str().unwrap_or("bios");
                println!(
                    "{name:<24} {rpm:>10} {out:>6}  {who:<14} {}",
                    text(&f["id"])
                );
            }
            println!("profile: {}", text(&r["config"]["profile"]));
        }
        Some(FansAction::Profile { name: None }) => {
            for p in &profiles {
                let mark = if p["id"] == r["config"]["profile"] {
                    "*"
                } else {
                    " "
                };
                println!("{mark} {:<20} {}", text(&p["id"]), text(&p["name"]));
            }
        }
        Some(FansAction::Profile { name: Some(name) }) => {
            let wanted = name.to_lowercase();
            let id = profiles
                .iter()
                .find(|p| text(&p["id"]) == name || text(&p["name"]).to_lowercase() == wanted)
                .map(|p| text(&p["id"]))
                .ok_or_else(|| io::Error::other(format!("unknown fan profile {name:?}")))?;
            client::request("systems.fans.profile", json!({ "name": id }))?;
            println!("Fan profile: {id}");
        }
    }
    Ok(())
}

/// Runs a backup request through the running service, so its clients show
/// the new state at once, or directly while holding the service lock.
fn backup_command(action: BackupAction) -> io::Result<()> {
    let (method, dir, groups) = match action {
        BackupAction::Export { dir, groups } => ("backup.export", dir, groups),
        BackupAction::Import { dir, groups } => ("backup.import", dir, groups),
    };
    let dir = std::path::absolute(&dir)?;
    if method == "backup.export" && !dir.exists() {
        platform::create_private_dir(&dir)?;
    }
    let params = json!({ "dir": dir, "groups": groups });
    let result = match client::connect() {
        Ok(stream) => client::request_on(&stream, method, params)?,
        Err(_) => direct(method, &params)?,
    };
    print_backup(method, &dir, &result);
    Ok(())
}

fn direct(method: &str, params: &Value) -> io::Result<Value> {
    let Some(_lock) = InstanceLock::try_acquire()? else {
        return Err(io::Error::other(
            "the service is starting or stopping; try again in a moment",
        ));
    };
    let roots = Roots::current()?;
    let result = if method == "backup.export" {
        backup::export(&roots, params)
    } else {
        backup::import(&roots, params)
    };
    result.map_err(|f| io::Error::other(f.message))
}

fn print_backup(method: &str, dir: &Path, result: &Value) {
    let ids = |key: &str| -> Vec<String> {
        result[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g.get("id").or(Some(g)).and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    };
    if method == "backup.export" {
        for g in result["groups"].as_array().into_iter().flatten() {
            println!(
                "{:<12} {} files, {} bytes",
                g["id"].as_str().unwrap_or_default(),
                g["files"],
                g["bytes"]
            );
        }
        println!("Exported to {}.", dir.display());
    } else {
        println!("Restored: {}", ids("applied").join(", "));
        for w in ids("warnings") {
            println!("Warning: {w}");
        }
    }
}
