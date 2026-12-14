//! Desktop integration: launcher and start at login, and the cleanup of an
//! installation made before Systems became part of tuxhub.
//!
//! | | Linux | Windows |
//! |---|---|---|
//! | program | `<tuxhub data>/tools/systems/files/` (copied there by tuxhub) | same |
//! | start at login | systemd user unit `tuxhub-systems.service` | `Run` key `tuxhub-systems` |
//! | launcher | `~/.local/share/applications/<APP_ID>.desktop` | (through tuxhub) |
//!
//! Before 0.18.0, `tuxhub-systems install` could install a copy of its own
//! below `~/.local/share/tuxhub-systems/app/` (Windows:
//! `%LOCALAPPDATA%\tuxhub-systems\app\`), registered for tuxhub in
//! `~/.local/share/tuxhub/apps/systems.toml`. [`migrate_standalone`] removes
//! that copy; settings, history and automations stay.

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

/// Folder of the running installation: the folder of the executable, if it
/// contains the tool files. Development builds have none.
pub fn tool_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join("tuxhub.toml").is_file().then(|| dir.to_path_buf())
}

#[cfg(windows)]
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

/// When tuxhub was removed, takes back the login start and the launcher of
/// the running copy, so it no longer starts on its own; settings and history
/// stay. Returns the removed files, or `None` while tuxhub is there. A
/// reinstalled tuxhub starts the service, which writes both again.
pub fn withdraw_without_tuxhub() -> io::Result<Option<Vec<PathBuf>>> {
    let Some(root) = tool_root() else {
        return Ok(None);
    };
    if !crate::hub::tuxhub_removed(std::env::var_os("PATH").as_deref(), Some(&root)) {
        return Ok(None);
    }
    withdraw_at(&root, &Desktop::current()?).map(Some)
}

/// What [`migrate_standalone`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Migration {
    /// There is no copy of its own.
    Nothing,
    /// The copy and these files of its integration are gone.
    Removed(Vec<PathBuf>),
    /// The registration is not trusted; nothing was touched.
    Kept(String),
}

/// Removes an installation made with the former `tuxhub-systems install`,
/// after its service stopped: its folder, command link, launcher, login
/// start and, last, its registration, so a failure is tried again at the
/// next start of tuxhub. Settings, history and automations stay.
pub fn migrate_standalone() -> io::Result<Migration> {
    let places = Places::current()?;
    let own = tool_root();
    migrate_at(&places, own.as_deref(), client::stop_service)
}

/// Whether `dir` holds a copy of Systems.
fn holds_systems(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("tuxhub.toml"))
        .is_ok_and(|s| s.lines().any(|l| l.trim() == format!("id = \"{TOOL_ID}\"")))
}

/// Removes the helper, its services, the polkit actions and the programs
/// below `/usr/local/libexec/tuxhub-systems`. For the package scripts of
/// tuxhub, which run it as root when tuxhub is removed; the home folders
/// are not touched.
pub fn package_remove() -> io::Result<()> {
    #[cfg(unix)]
    {
        // SAFETY: geteuid cannot fail.
        let euid = unsafe { libc::geteuid() };
        package_remove_as(euid, |script| {
            let status = std::process::Command::new("/bin/sh")
                .args(["-c", script])
                .status()?;
            if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("the removal ended with {status}")))
            }
        })
    }
    #[cfg(windows)]
    {
        crate::helper::remove().map_err(io::Error::other)
    }
}

#[cfg(unix)]
fn package_remove_as(euid: u32, run: impl FnOnce(&str) -> io::Result<()>) -> io::Result<()> {
    if euid != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "package-remove must run as root; it is meant for the package scripts of tuxhub",
        ));
    }
    run(crate::helper::REMOVE_HELPER)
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

/// The launcher and login start [`refresh_at`] writes.
#[cfg(unix)]
struct Desktop {
    launcher: PathBuf,
    icon: PathBuf,
    unit: PathBuf,
    wants: PathBuf,
}

#[cfg(unix)]
impl Desktop {
    fn current() -> io::Result<Self> {
        Ok(Self {
            launcher: launcher_file()?,
            icon: icon_file()?,
            unit: unit_file()?,
            wants: unit_wants_link()?,
        })
    }
}

/// Removes launcher and login start, but only those that start the program
/// in `root`; another copy's stay.
#[cfg(unix)]
fn withdraw_at(root: &Path, desktop: &Desktop) -> io::Result<Vec<PathBuf>> {
    let exe = root.join(EXE_NAME);
    let starts =
        |file: &Path, quoted: &str| std::fs::read_to_string(file).is_ok_and(|s| s.contains(quoted));
    let mut removed = Vec::new();
    if starts(&desktop.unit, &format!("ExecStart={} ", unit_quote(&exe))) {
        if std::fs::read_link(&desktop.wants).is_ok_and(|t| t == desktop.unit) {
            std::fs::remove_file(&desktop.wants)?;
            removed.push(desktop.wants.clone());
        }
        if remove_if_exists(&desktop.unit)? {
            removed.push(desktop.unit.clone());
        }
    }
    if starts(
        &desktop.launcher,
        &format!("Exec={}\n", desktop_quote(&exe)),
    ) {
        if remove_if_exists(&desktop.launcher)? {
            removed.push(desktop.launcher.clone());
        }
        if remove_if_exists(&desktop.icon)? {
            removed.push(desktop.icon.clone());
        }
    }
    Ok(removed)
}

/// Where an installation of its own kept its files.
#[cfg(unix)]
struct Places {
    /// The user's own folders: home and data folder. Nothing outside them
    /// is ever removed.
    roots: Vec<PathBuf>,
    registration: PathBuf,
    launcher: PathBuf,
    unit: PathBuf,
    wants: PathBuf,
    bin_link: PathBuf,
}

#[cfg(unix)]
impl Places {
    fn current() -> io::Result<Self> {
        Ok(Self {
            roots: vec![paths::home()?, paths::data_home()?],
            registration: registration_file()?,
            launcher: launcher_file()?,
            unit: unit_file()?,
            wants: unit_wants_link()?,
            bin_link: bin_link()?,
        })
    }
}

/// The `path` of a registration written by the former `install`:
/// `path = "<JSON string>"`.
#[cfg(unix)]
fn registered_path(text: &str) -> Option<PathBuf> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if key.trim() != "path" {
            return None;
        }
        serde_json::from_str::<String>(value.trim())
            .ok()
            .map(PathBuf::from)
    })
}

#[cfg(unix)]
fn migrate_at(places: &Places, own: Option<&Path>, stop: impl FnOnce()) -> io::Result<Migration> {
    let registration = &places.registration;
    let text = match std::fs::read_to_string(registration) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Migration::Nothing),
        Err(e) => return Err(e),
    };
    let kept = |why: &str| {
        Ok(Migration::Kept(format!(
            "{}: {why}",
            registration.display()
        )))
    };
    let Some(dir) = registered_path(&text) else {
        return kept("no valid path");
    };
    // Never follow a path outside the user's own folders, nor one that
    // climbs out of them.
    let inside_home = dir.is_absolute()
        && places
            .roots
            .iter()
            .any(|root| dir.starts_with(root) && dir != *root)
        && !dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
    if !inside_home {
        return kept("the path is not inside the home folder");
    }
    if own == Some(dir.as_path()) {
        return Ok(Migration::Nothing);
    }
    if dir.exists() && !holds_systems(&dir) {
        return kept("the path holds no copy of Systems");
    }
    stop();
    let mut removed = Vec::new();
    let points_into = |file: &Path| {
        std::fs::read_to_string(file).is_ok_and(|s| s.contains(&*dir.to_string_lossy()))
    };
    for file in [&places.launcher, &places.unit] {
        if points_into(file) && remove_if_exists(file)? {
            removed.push(file.clone());
        }
    }
    if std::fs::read_link(&places.wants).is_ok_and(|t| t == places.unit) && !places.unit.exists() {
        std::fs::remove_file(&places.wants)?;
        removed.push(places.wants.clone());
    }
    if std::fs::read_link(&places.bin_link).is_ok_and(|t| t.starts_with(&dir)) {
        std::fs::remove_file(&places.bin_link)?;
        removed.push(places.bin_link.clone());
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
        removed.push(dir);
    }
    std::fs::remove_file(registration)?;
    removed.push(registration.clone());
    Ok(Migration::Removed(removed))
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

/// The login start [`refresh_at`] writes.
#[cfg(windows)]
struct Desktop;

#[cfg(windows)]
impl Desktop {
    fn current() -> io::Result<Self> {
        Ok(Self)
    }
}

/// Removes the login start, but only one that starts the program in `root`.
#[cfg(windows)]
fn withdraw_at(root: &Path, _desktop: &Desktop) -> io::Result<Vec<PathBuf>> {
    let key = windows_registry::CURRENT_USER
        .create(RUN_KEY)
        .map_err(io::Error::other)?;
    let ours = format!("\"{}\" daemon", root.join(EXE_NAME).display());
    if key.get_string("tuxhub-systems").ok().as_deref() != Some(ours.as_str()) {
        return Ok(Vec::new());
    }
    key.remove_value("tuxhub-systems")
        .map_err(io::Error::other)?;
    Ok(vec![PathBuf::from(format!(
        r"HKCU\{RUN_KEY}\tuxhub-systems"
    ))])
}

/// Where an installation of its own kept its files.
#[cfg(windows)]
struct Places {
    standalone: PathBuf,
}

#[cfg(windows)]
impl Places {
    fn current() -> io::Result<Self> {
        Ok(Self {
            standalone: standalone_dir()?,
        })
    }
}

/// Windows has no registration: the copy of its own is the folder of the
/// former `install`. Its login start points to the copy of tuxhub once the
/// new service runs.
#[cfg(windows)]
fn migrate_at(places: &Places, own: Option<&Path>, stop: impl FnOnce()) -> io::Result<Migration> {
    let dir = &places.standalone;
    if own == Some(dir.as_path()) || !holds_systems(dir) {
        return Ok(Migration::Nothing);
    }
    stop();
    std::fs::remove_dir_all(dir)?;
    Ok(Migration::Removed(vec![dir.clone()]))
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

    /// A home folder with an installation of its own, as the former
    /// `install` left it, and the data Systems keeps next to it.
    struct Fixture {
        root: PathBuf,
        places: Places,
        app: PathBuf,
        data: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("systems-migrate-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let home = root.join("home");
            let share = home.join(".local/share");
            let config = home.join(".config");
            let places = Places {
                registration: share.join("tuxhub/apps/systems.toml"),
                launcher: share.join(format!("applications/{APP_ID}.desktop")),
                unit: config.join("systemd/user/tuxhub-systems.service"),
                wants: config.join("systemd/user/default.target.wants/tuxhub-systems.service"),
                bin_link: home.join(".local/bin/tuxhub-systems"),
                roots: vec![home, root.join("data")],
            };
            let app = share.join("tuxhub-systems/app");
            let data = share.join("tuxhub-systems/history.db");
            for dir in [
                &app,
                &places.registration.parent().unwrap().to_path_buf(),
                &places.launcher.parent().unwrap().to_path_buf(),
                &places.wants.parent().unwrap().to_path_buf(),
                &places.bin_link.parent().unwrap().to_path_buf(),
            ] {
                std::fs::create_dir_all(dir).unwrap();
            }
            std::fs::write(
                app.join("tuxhub.toml"),
                "id = \"systems\"\nversion = \"0.6.0\"\n",
            )
            .unwrap();
            std::fs::write(app.join(EXE_NAME), "old").unwrap();
            std::fs::write(&data, "history").unwrap();
            let exe = app.join(EXE_NAME);
            std::fs::write(&places.launcher, format!("Exec={}\n", desktop_quote(&exe))).unwrap();
            std::fs::write(
                &places.unit,
                format!("ExecStart={} daemon\n", unit_quote(&exe)),
            )
            .unwrap();
            std::os::unix::fs::symlink(&places.unit, &places.wants).unwrap();
            std::os::unix::fs::symlink(&exe, &places.bin_link).unwrap();
            let f = Self {
                root,
                places,
                app,
                data,
            };
            f.register(&serde_json::to_string(&f.app.to_string_lossy()).unwrap());
            f
        }

        fn register(&self, path: &str) {
            std::fs::write(
                &self.places.registration,
                format!("id = \"systems\"\npath = {path}\nrepo = \"SirSnolte/tuxhub-systems\"\n"),
            )
            .unwrap();
        }

        fn gone(&self, path: &Path) -> bool {
            std::fs::symlink_metadata(path).is_err()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The launcher and login start `refresh_at` writes for a copy.
    fn desktop_of(root: &Path, name: &str) -> (PathBuf, Desktop) {
        let base =
            std::env::temp_dir().join(format!("systems-withdraw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let config = base.join("config");
        let share = base.join("share");
        let desktop = Desktop {
            launcher: share.join(format!("applications/{APP_ID}.desktop")),
            icon: share.join(format!("icons/hicolor/scalable/apps/{APP_ID}.svg")),
            unit: config.join("systemd/user/tuxhub-systems.service"),
            wants: config.join("systemd/user/default.target.wants/tuxhub-systems.service"),
        };
        for file in [&desktop.launcher, &desktop.icon, &desktop.wants] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        }
        let exe = root.join(EXE_NAME);
        std::fs::write(&desktop.launcher, format!("Exec={}\n", desktop_quote(&exe))).unwrap();
        std::fs::write(&desktop.icon, "<svg/>").unwrap();
        std::fs::write(
            &desktop.unit,
            format!("ExecStart={} daemon\n", unit_quote(&exe)),
        )
        .unwrap();
        std::os::unix::fs::symlink(&desktop.unit, &desktop.wants).unwrap();
        (base, desktop)
    }

    #[test]
    fn without_tuxhub_the_login_start_and_the_launcher_go() {
        let root =
            std::env::temp_dir().join(format!("systems-withdraw-copy-{}", std::process::id()));
        let (base, d) = desktop_of(&root, "own");
        let data = base.join("share/tuxhub-systems/history.sqlite");
        std::fs::create_dir_all(data.parent().unwrap()).unwrap();
        std::fs::write(&data, "history").unwrap();
        let removed = withdraw_at(&root, &d).unwrap();
        for path in [&d.launcher, &d.icon, &d.unit, &d.wants] {
            assert!(
                std::fs::symlink_metadata(path).is_err(),
                "{} stays",
                path.display()
            );
            assert!(removed.contains(path), "{} not reported", path.display());
        }
        assert_eq!(std::fs::read_to_string(&data).unwrap(), "history");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn without_tuxhub_files_of_another_copy_stay() {
        // The other copy's folder starts with the name of this one's.
        let mine =
            std::env::temp_dir().join(format!("systems-withdraw-mine-{}", std::process::id()));
        let other = PathBuf::from(format!("{}-new", mine.display()));
        let (base, d) = desktop_of(&other, "other");
        assert!(withdraw_at(&mine, &d).unwrap().is_empty());
        for path in [&d.launcher, &d.icon, &d.unit, &d.wants] {
            assert!(
                std::fs::symlink_metadata(path).is_ok(),
                "{} removed",
                path.display()
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_installation_of_its_own_is_removed_and_the_data_stays() {
        let f = Fixture::new("own");
        let own = f.root.join("tools/systems/files");
        let mut stopped = false;
        let r = migrate_at(&f.places, Some(&own), || stopped = true).unwrap();
        assert!(stopped, "the old service is stopped first");
        let Migration::Removed(removed) = r else {
            panic!("{r:?}");
        };
        let p = &f.places;
        for path in [
            &f.app,
            &p.registration,
            &p.launcher,
            &p.unit,
            &p.wants,
            &p.bin_link,
        ] {
            assert!(f.gone(path), "{} stays", path.display());
            assert!(removed.contains(path), "{} not reported", path.display());
        }
        assert_eq!(std::fs::read_to_string(&f.data).unwrap(), "history");
    }

    #[test]
    fn files_that_belong_to_another_copy_stay() {
        let f = Fixture::new("other");
        let p = &f.places;
        let newer = "/elsewhere/tuxhub-systems";
        std::fs::write(&p.launcher, format!("Exec={newer}\n")).unwrap();
        std::fs::write(&p.unit, format!("ExecStart={newer} daemon\n")).unwrap();
        std::fs::remove_file(&p.bin_link).unwrap();
        std::os::unix::fs::symlink(newer, &p.bin_link).unwrap();
        assert!(matches!(
            migrate_at(p, None, || ()).unwrap(),
            Migration::Removed(_)
        ));
        for path in [&p.launcher, &p.unit, &p.wants, &p.bin_link] {
            assert!(!f.gone(path), "{} removed", path.display());
        }
        assert!(f.gone(&f.app) && f.gone(&p.registration));
    }

    #[test]
    fn an_installation_in_the_data_folder_outside_home_is_removed() {
        let f = Fixture::new("data-home");
        let app = f.places.roots[1].join("tuxhub-systems/app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::copy(f.app.join("tuxhub.toml"), app.join("tuxhub.toml")).unwrap();
        f.register(&serde_json::to_string(&app.to_string_lossy()).unwrap());
        assert!(matches!(
            migrate_at(&f.places, None, || ()).unwrap(),
            Migration::Removed(_)
        ));
        assert!(f.gone(&app) && f.gone(&f.places.registration));
    }

    #[test]
    fn without_a_registration_nothing_happens() {
        let f = Fixture::new("none");
        std::fs::remove_file(&f.places.registration).unwrap();
        let r = migrate_at(&f.places, None, || panic!("stopped the service"));
        assert_eq!(r.unwrap(), Migration::Nothing);
        assert!(f.app.exists());
    }

    #[test]
    fn the_running_copy_is_never_removed() {
        let f = Fixture::new("self");
        let r = migrate_at(&f.places, Some(&f.app), || panic!("stopped the service"));
        assert_eq!(r.unwrap(), Migration::Nothing);
        assert!(f.app.exists() && f.places.registration.exists());
    }

    #[test]
    fn a_broken_or_foreign_registration_is_left_alone() {
        let f = Fixture::new("broken");
        let home = f.places.roots[0].display().to_string();
        let outside = f.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("tuxhub.toml"), "id = \"systems\"\n").unwrap();
        let foreign = f.places.roots[0].join("Documents");
        std::fs::create_dir_all(&foreign).unwrap();
        for path in [
            "[broken".to_string(),
            "\"relative/app\"".to_string(),
            format!("\"{}\"", outside.display()),
            format!("\"{home}/../outside\""),
            format!("\"{home}\""),
            format!("\"{}\"", f.places.roots[1].display()),
            format!("\"{}\"", foreign.display()),
        ] {
            f.register(&path);
            let before = std::fs::read(&f.places.registration).unwrap();
            let r = migrate_at(&f.places, None, || panic!("stopped the service for {path}"));
            assert!(matches!(r.unwrap(), Migration::Kept(_)), "{path}");
            assert_eq!(std::fs::read(&f.places.registration).unwrap(), before);
            assert!(outside.exists() && foreign.exists() && f.app.exists());
        }
        f.register("");
        assert!(matches!(
            migrate_at(&f.places, None, || ()).unwrap(),
            Migration::Kept(_)
        ));
    }

    #[test]
    fn package_remove_needs_root() {
        let r = package_remove_as(1000, |_| panic!("ran the removal"));
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        let mut script = String::new();
        package_remove_as(0, |s| {
            script = s.to_string();
            Ok(())
        })
        .unwrap();
        assert!(script.contains("rm -rf /usr/local/libexec/tuxhub-systems"));
        assert!(script.contains("disable --now tuxhub-systems-fans.service"));
        assert!(!script.contains("$HOME") && !script.contains("/home"));
    }
}
