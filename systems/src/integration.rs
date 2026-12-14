//! Installation and desktop integration: launcher, start at login and the
//! registration with tuxhub.
//!
//! | | Linux | Windows |
//! |---|---|---|
//! | installation | `~/.local/share/tuxhub-systems/app/` | `%LOCALAPPDATA%\tuxhub-systems\app\` |
//! | start at login | systemd user unit `tuxhub-systems.service` | `Run` key `tuxhub-systems` |
//! | launcher | `~/.local/share/applications/<APP_ID>.desktop` | (through tuxhub) |
//! | registration | `~/.local/share/tuxhub/apps/systems.toml` | (through tuxhub) |
//!
//! The data next to `app/` (history) and the settings stay when the tool is
//! removed, unless `--purge` is given.

use crate::config::Settings;
use crate::{client, paths};
use std::io;
use std::path::{Path, PathBuf};

pub const APP_ID: &str = "io.github.sirsnolte.TuxhubSystems";
pub const TOOL_ID: &str = "systems";
pub const EXE_NAME: &str = if cfg!(windows) {
    "tuxhub-systems.exe"
} else {
    "tuxhub-systems"
};
#[cfg(unix)]
const REPO: &str = "SirSnolte/tuxhub-systems";
#[cfg(unix)]
const RELEASE_ASSET: &str = "*x86_64-linux.tar.gz";
/// Data folder of tuxhub, to detect an installation made through it.
const HUB_DATA_DIR: &str = "io.github.sirsnolte.tuxhub";

/// Folder of the running installation: the folder of the executable, if it
/// contains the tool files. Development builds have none.
pub fn tool_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join("tuxhub.toml").is_file().then(|| dir.to_path_buf())
}

fn standalone_dir() -> io::Result<PathBuf> {
    Ok(paths::data_dir()?.join("app"))
}

#[cfg(unix)]
fn write_if_changed(path: &Path, content: &[u8]) -> io::Result<()> {
    if std::fs::read(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    crate::config::write_atomic(path, content)
}

#[cfg(unix)]
fn remove_if_exists(path: &Path) -> io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Creates the launcher and the login start for the running installation.
/// Called by the service on every start, so both always point to the
/// current executable, also after tuxhub installed or moved the tool.
pub fn refresh(settings: &Settings) -> io::Result<()> {
    match tool_root() {
        Some(root) => refresh_at(&root, settings),
        None => Ok(()),
    }
}

/// Path of the installation made through tuxhub, if there is one.
fn hub_installation() -> Option<PathBuf> {
    let record = paths::data_home()
        .ok()?
        .join(HUB_DATA_DIR)
        .join("tools")
        .join(TOOL_ID)
        .join("tool.json");
    record.is_file().then_some(record)
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Installs the tool for the current user from an extracted release folder.
pub fn install(force: bool) -> io::Result<PathBuf> {
    let src = tool_root().ok_or_else(|| {
        io::Error::other(
            "run `install` from the extracted release folder, which contains tuxhub.toml",
        )
    })?;
    if !force && let Some(record) = hub_installation() {
        return Err(io::Error::other(format!(
            "Systems is already installed through tuxhub ({}). Update it there, or pass --force \
             to install a second copy.",
            record.parent().unwrap().display()
        )));
    }
    let dest = standalone_dir()?;
    client::stop_service();
    if src != dest {
        // Copy to a staging folder first, so an interrupted installation
        // never leaves a broken copy behind.
        let staging = dest.with_extension("new");
        let old = dest.with_extension("old");
        let _ = std::fs::remove_dir_all(&staging);
        copy_dir(&src, &staging)?;
        if dest.exists() {
            let _ = std::fs::remove_dir_all(&old);
            std::fs::rename(&dest, &old)?;
        }
        std::fs::rename(&staging, &dest)?;
        let _ = std::fs::remove_dir_all(&old);
    }
    install_extras(&dest)?;
    refresh_at(&dest, &Settings::load(&paths::config_dir()?))?;
    client::start_service_at(&dest.join(EXE_NAME))?;
    Ok(dest)
}

/// Removes the integration of this installation. An installation made with
/// `install` is removed completely; one made through tuxhub keeps its
/// files, which tuxhub removes afterwards.
pub fn uninstall(purge: bool) -> io::Result<Vec<PathBuf>> {
    let root = tool_root();
    let standalone = standalone_dir()?;
    client::stop_service();
    if let Err(e) = crate::fans::run_remove(&paths::config_dir()?) {
        eprintln!(
            "The helper stays installed ({e}); remove it with `tuxhub-systems helper remove`."
        );
    }
    // Menu entries that start through Systems get their originals back.
    #[cfg(unix)]
    crate::redirect::sync(&[], Path::new(""))?;
    #[cfg(windows)]
    crate::shortcuts::sync(&[], Path::new(""), &paths::data_dir()?)?;
    let mut removed = remove_integration(root.as_deref(), &standalone)?;
    if root.as_deref() == Some(standalone.as_path()) {
        std::fs::remove_dir_all(&standalone)?;
        removed.push(standalone);
    }
    if purge {
        for dir in [paths::config_dir()?, paths::data_dir()?] {
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
                removed.push(dir);
            }
        }
    }
    Ok(removed)
}

// ------------------------------------------------------------------ Linux

#[cfg(unix)]
fn registration_file() -> io::Result<PathBuf> {
    Ok(paths::data_home()?
        .join("tuxhub/apps")
        .join(format!("{TOOL_ID}.toml")))
}

#[cfg(unix)]
fn launcher_file() -> io::Result<PathBuf> {
    Ok(paths::data_home()?
        .join("applications")
        .join(format!("{APP_ID}.desktop")))
}

#[cfg(unix)]
fn icon_file() -> io::Result<PathBuf> {
    Ok(paths::data_home()?
        .join("icons/hicolor/scalable/apps")
        .join(format!("{APP_ID}.svg")))
}

#[cfg(unix)]
const UNIT_NAME: &str = "tuxhub-systems.service";

#[cfg(unix)]
fn unit_file() -> io::Result<PathBuf> {
    Ok(paths::config_home()?.join("systemd/user").join(UNIT_NAME))
}

/// The link that `systemctl --user enable` would create.
#[cfg(unix)]
fn unit_wants_link() -> io::Result<PathBuf> {
    Ok(paths::config_home()?
        .join("systemd/user/default.target.wants")
        .join(UNIT_NAME))
}

#[cfg(unix)]
fn bin_link() -> io::Result<PathBuf> {
    Ok(paths::home()?.join(".local/bin").join(EXE_NAME))
}

/// Quotes a path for the `Exec` key of a desktop entry.
pub fn desktop_quote(path: &Path) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    // The Exec key itself treats backslashes as escapes once more.
    out.replace('\\', "\\\\")
}

/// Quotes a path for `ExecStart` of a systemd unit.
#[cfg(unix)]
fn unit_quote(path: &Path) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            // `%` starts a specifier in unit files.
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(unix)]
fn refresh_at(root: &Path, settings: &Settings) -> io::Result<()> {
    let exe = root.join(EXE_NAME);
    let icon = root.join("assets/icon.svg");
    if icon.is_file() {
        write_if_changed(&icon_file()?, &std::fs::read(icon)?)?;
    }
    let launcher = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Systems\n\
         GenericName=System monitor and automations\n\
         GenericName[de]=Systemmonitor und Automationen\n\
         Comment=Monitor and control programs and hardware of this PC\n\
         Comment[de]=Programme und Hardware dieses PCs überwachen und steuern\n\
         Exec={}\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=System;Monitor;\n\
         Keywords=task manager;monitor;specs;automation;firewall;\n\
         StartupWMClass={APP_ID}\n",
        desktop_quote(&exe)
    );
    write_if_changed(&launcher_file()?, launcher.as_bytes())?;
    let (unit, wants) = (unit_file()?, unit_wants_link()?);
    if settings.start_at_login {
        let text = format!(
            "# Written by {EXE_NAME}; changed with its setting \"Start at login\".\n\
             [Unit]\n\
             Description=Systems background service (tuxhub)\n\
             \n\
             [Service]\n\
             ExecStart={} daemon\n\
             Restart=on-failure\n\
             RestartSec=5\n\
             # Programs started by Systems outlive it.\n\
             KillMode=process\n\
             \n\
             [Install]\n\
             WantedBy=default.target\n",
            unit_quote(&exe)
        );
        write_if_changed(&unit, text.as_bytes())?;
        if std::fs::read_link(&wants).ok().as_deref() != Some(unit.as_path()) {
            remove_if_exists(&wants)?;
            std::fs::create_dir_all(wants.parent().unwrap())?;
            std::os::unix::fs::symlink(&unit, &wants)?;
        }
    } else {
        remove_if_exists(&wants)?;
        remove_if_exists(&unit)?;
    }
    Ok(())
}

#[cfg(unix)]
fn install_extras(dest: &Path) -> io::Result<()> {
    let registration = format!(
        "# Written by {EXE_NAME}. tuxhub uses this file to find the installation.\n\
         id = \"{TOOL_ID}\"\n\
         path = {}\n\
         repo = \"{REPO}\"\n\
         asset = \"{RELEASE_ASSET}\"\n\
         category = \"system\"\n",
        serde_json::to_string(&dest.to_string_lossy()).unwrap()
    );
    write_if_changed(&registration_file()?, registration.as_bytes())?;
    let link = bin_link()?;
    if link
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        std::fs::remove_file(&link)?;
    }
    if !link.exists() {
        std::fs::create_dir_all(link.parent().unwrap())?;
        std::os::unix::fs::symlink(dest.join(EXE_NAME), &link)?;
    }
    Ok(())
}

#[cfg(unix)]
fn remove_integration(root: Option<&Path>, standalone: &Path) -> io::Result<Vec<PathBuf>> {
    let mut removed = Vec::new();
    for path in [
        unit_wants_link()?,
        unit_file()?,
        launcher_file()?,
        icon_file()?,
    ] {
        if remove_if_exists(&path)? {
            removed.push(path);
        }
    }
    // Only remove the registration and the command link if they belong to
    // this installation.
    let belongs = |p: &Path| p.starts_with(standalone) || root.is_some_and(|r| p.starts_with(r));
    let registration = registration_file()?;
    let registered = std::fs::read_to_string(&registration)
        .ok()
        .is_some_and(|s| {
            let quoted = |p: &Path| serde_json::to_string(&p.to_string_lossy()).unwrap();
            s.contains(&quoted(standalone)) || root.is_some_and(|r| s.contains(&quoted(r)))
        });
    if registered && remove_if_exists(&registration)? {
        removed.push(registration);
    }
    let link = bin_link()?;
    if let Ok(target) = std::fs::read_link(&link)
        && belongs(&target)
    {
        std::fs::remove_file(&link)?;
        removed.push(link);
    }
    Ok(removed)
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(windows)]
fn refresh_at(root: &Path, settings: &Settings) -> io::Result<()> {
    let key = windows_registry::CURRENT_USER
        .create(RUN_KEY)
        .map_err(io::Error::other)?;
    if settings.start_at_login {
        let command = format!("\"{}\" daemon", root.join(EXE_NAME).display());
        key.set_string("tuxhub-systems", &command)
            .map_err(io::Error::other)?;
    } else {
        let _ = key.remove_value("tuxhub-systems");
    }
    Ok(())
}

#[cfg(windows)]
fn install_extras(_dest: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn remove_integration(_root: Option<&Path>, _standalone: &Path) -> io::Result<Vec<PathBuf>> {
    let key = windows_registry::CURRENT_USER
        .create(RUN_KEY)
        .map_err(io::Error::other)?;
    let _ = key.remove_value("tuxhub-systems");
    Ok(Vec::new())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn quotes_exec_paths() {
        assert_eq!(desktop_quote(Path::new("/opt/a b/x")), "\"/opt/a b/x\"");
        assert_eq!(desktop_quote(Path::new("/a$b")), "\"/a\\\\$b\"");
        assert_eq!(unit_quote(Path::new("/a b/%x\"")), "\"/a b/%%x\\\"\"");
    }
}
