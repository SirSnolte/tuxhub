//! Installation and desktop integration: application launcher, start at
//! login, and registration with tuxhub.
//!
//! A tool works the same whether it was installed on its own or through
//! tuxhub. An installation on its own registers itself in
//! `~/.local/share/tuxhub/apps/`, where tuxhub finds it when it is installed
//! later.

use crate::{Tool, client, paths};
use std::io;
use std::path::{Path, PathBuf};

/// Data folder of tuxhub, to detect an installation made through it.
const HUB_DATA_DIR: &str = "io.github.sirsnolte.tuxhub";

impl Tool {
    /// Folder of the running installation: the folder of the executable, if
    /// it contains the tool files. Development builds have none.
    pub fn root(&self) -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        dir.join("tuxhub.toml").is_file().then(|| dir.to_path_buf())
    }

    fn standalone_dir(&self) -> io::Result<PathBuf> {
        let data = self.data_dir()?;
        Ok(self.install_folder.map_or(data.clone(), |f| data.join(f)))
    }

    fn registration_file(&self) -> io::Result<PathBuf> {
        Ok(paths::data_home()?
            .join("tuxhub/apps")
            .join(format!("{}.toml", self.id)))
    }

    fn desktop_file(&self) -> String {
        format!("{}.desktop", self.app_id)
    }

    fn launcher_file(&self) -> io::Result<PathBuf> {
        Ok(paths::data_home()?
            .join("applications")
            .join(self.desktop_file()))
    }

    fn icon_file(&self) -> io::Result<PathBuf> {
        Ok(paths::data_home()?
            .join("icons/hicolor/scalable/apps")
            .join(format!("{}.svg", self.app_id)))
    }

    fn autostart_file(&self) -> io::Result<PathBuf> {
        Ok(paths::config_home()?
            .join("autostart")
            .join(self.desktop_file()))
    }

    fn bin_link(&self) -> io::Result<PathBuf> {
        Ok(paths::home()?.join(".local/bin").join(self.exe))
    }

    /// Creates the launcher and, with `start_at_login`, the login entry for
    /// the running installation. Called by the service on every start, so both
    /// always point to the current executable, also after tuxhub installed or
    /// moved the tool.
    pub fn refresh(&self, start_at_login: bool) -> io::Result<()> {
        match self.root() {
            Some(root) => self.refresh_at(&root, start_at_login),
            None => Ok(()),
        }
    }

    /// Like [`Tool::refresh`], for the installation in `root`.
    pub fn refresh_at(&self, root: &Path, start_at_login: bool) -> io::Result<()> {
        let exe = desktop_quote(&root.join(self.exe));
        let icon = root.join("assets/icon.svg");
        if icon.is_file() {
            write_if_changed(&self.icon_file()?, &std::fs::read(icon)?)?;
        }
        write_if_changed(&self.launcher_file()?, self.launcher(&exe).as_bytes())?;
        let autostart = self.autostart_file()?;
        if start_at_login {
            write_if_changed(&autostart, self.login_entry(&exe).as_bytes())
        } else {
            remove_if_exists(&autostart).map(drop)
        }
    }

    fn launcher(&self, exe: &str) -> String {
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name={}\n\
             GenericName={}\n\
             GenericName[de]={}\n\
             Comment={}\n\
             Comment[de]={}\n\
             Exec={exe}\n\
             Icon={app_id}\n\
             Terminal=false\n\
             Categories={}\n\
             Keywords={}\n\
             StartupWMClass={app_id}\n",
            self.name,
            self.generic_name.en,
            self.generic_name.de,
            self.comment.en,
            self.comment.de,
            self.categories,
            self.keywords,
            app_id = self.app_id,
        )
    }

    fn login_entry(&self, exe: &str) -> String {
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name={name}\n\
             Comment=Background service of {name}\n\
             Exec={exe} daemon\n\
             Icon={}\n\
             Terminal=false\n\
             NoDisplay=true\n\
             X-GNOME-Autostart-enabled=true\n\
             X-KDE-autostart-phase=2\n",
            self.app_id,
            name = self.name,
        )
    }

    /// Starts the service of the installation in `root`.
    pub fn start_service_in(&self, root: &Path) -> io::Result<()> {
        client::start_service_at(&root.join(self.exe))
    }

    /// Record of the installation made through tuxhub, if there is one.
    fn hub_installation(&self) -> Option<PathBuf> {
        let record = paths::data_home()
            .ok()?
            .join(HUB_DATA_DIR)
            .join("tools")
            .join(self.id)
            .join("tool.json");
        record.is_file().then_some(record)
    }

    /// Installs the tool for the current user from an extracted release folder
    /// and returns its folder. The caller then calls [`Tool::refresh_at`] with it.
    pub fn install(&self, force: bool) -> io::Result<PathBuf> {
        let src = self.root().ok_or_else(|| {
            io::Error::other(
                "run `install` from the extracted release folder, which contains tuxhub.toml",
            )
        })?;
        if !force && let Some(record) = self.hub_installation() {
            return Err(io::Error::other(format!(
                "{} is already installed through tuxhub ({}). Update it there, or pass --force to \
             install a second copy.",
                self.name,
                record.parent().unwrap().display()
            )));
        }
        let dest = self.standalone_dir()?;
        self.stop_service();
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

        let registration = format!(
            "# Written by {exe}. tuxhub uses this file to find the installation.\n\
         id = \"{id}\"\n\
         path = {path}\n\
         repo = \"SirSnolte/{exe}\"\n\
         asset = \"*x86_64-linux.tar.gz\"\n\
         category = \"input\"\n",
            exe = self.exe,
            id = self.id,
            path = quoted(&dest),
        );
        write_if_changed(&self.registration_file()?, registration.as_bytes())?;

        let link = self.bin_link()?;
        if link
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            std::fs::remove_file(&link)?;
        }
        if !link.exists() {
            std::fs::create_dir_all(link.parent().unwrap())?;
            std::os::unix::fs::symlink(dest.join(self.exe), &link)?;
        }

        Ok(dest)
    }

    /// Whether another installation of the tool stays once this one is
    /// removed. The system files of the access setup serve all of them.
    pub fn another_installation_remains(&self) -> io::Result<bool> {
        let hub = self
            .hub_installation()
            .and_then(|record| record.parent().map(Path::to_path_buf));
        Ok(other_remains(
            self.exe,
            self.root().as_deref(),
            &self.standalone_dir()?,
            hub.as_deref(),
        ))
    }

    /// Removes the desktop integration of this installation. An installation
    /// made with `install` is removed completely; an installation made through
    /// tuxhub keeps its files, which tuxhub removes afterwards.
    ///
    /// `purge` also removes the settings and `data`, the folders with other data
    /// of the tool.
    pub fn uninstall(&self, purge: bool, data: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
        let root = self.root();
        let standalone = self.standalone_dir()?;
        self.stop_service();

        let mut removed = Vec::new();
        for path in [
            self.autostart_file()?,
            self.launcher_file()?,
            self.icon_file()?,
        ] {
            if remove_if_exists(&path)? {
                removed.push(path);
            }
        }
        // Only remove the registration and the command link if they belong to
        // this installation.
        let registration = self.registration_file()?;
        let registered = std::fs::read_to_string(&registration)
            .ok()
            .is_some_and(|s| {
                s.contains(&quoted(&standalone))
                    || root.as_deref().is_some_and(|r| s.contains(&quoted(r)))
            });
        if registered && remove_if_exists(&registration)? {
            removed.push(registration);
        }
        let link = self.bin_link()?;
        if let Ok(target) = std::fs::read_link(&link)
            && (target.starts_with(&standalone)
                || root.as_deref().is_some_and(|r| target.starts_with(r)))
        {
            std::fs::remove_file(&link)?;
            removed.push(link);
        }
        if root.as_deref() == Some(standalone.as_path()) {
            std::fs::remove_dir_all(&standalone)?;
            removed.push(standalone);
        }
        if purge {
            for dir in std::iter::once(self.config_dir()?).chain(data.iter().cloned()) {
                if dir.exists() {
                    std::fs::remove_dir_all(&dir)?;
                    removed.push(dir);
                }
            }
        }
        // The data folder is left when it is empty now.
        let _ = std::fs::remove_dir(self.data_dir()?);
        Ok(removed)
    }
}

fn other_remains(exe: &str, root: Option<&Path>, standalone: &Path, hub: Option<&Path>) -> bool {
    let other = |dir: &Path| root != Some(dir);
    (standalone.join(exe).is_file() && other(standalone)) || hub.is_some_and(other)
}

/// A path as a string of the registration file.
fn quoted(path: &Path) -> String {
    serde_json::Value::from(path.to_string_lossy()).to_string()
}

/// Quotes a path for the `Exec` key of a desktop entry.
fn desktop_quote(path: &Path) -> String {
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

fn write_if_changed(path: &Path, content: &[u8]) -> io::Result<()> {
    if std::fs::read(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(tmp, path)
}

fn remove_if_exists(path: &Path) -> io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEMO;

    #[test]
    fn knows_whether_another_installation_remains() {
        let dir =
            std::env::temp_dir().join(format!("tuxhub-kit-installations-{}", std::process::id()));
        let standalone = dir.join("app");
        let hub = dir.join("hub/tools/demo");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&standalone).unwrap();

        // Only a development build, nothing installed.
        assert!(!other_remains(DEMO.exe, None, &standalone, None));
        std::fs::write(standalone.join(DEMO.exe), "").unwrap();
        // The standalone installation removes itself.
        assert!(!other_remains(
            DEMO.exe,
            Some(&standalone),
            &standalone,
            None
        ));
        assert!(other_remains(DEMO.exe, None, &standalone, None));
        // tuxhub's installation stays while the standalone one goes.
        assert!(other_remains(
            DEMO.exe,
            Some(&standalone),
            &standalone,
            Some(&hub)
        ));
        // tuxhub removes its installation; the standalone one stays.
        assert!(other_remains(DEMO.exe, Some(&hub), &standalone, Some(&hub)));
        std::fs::remove_file(standalone.join(DEMO.exe)).unwrap();
        assert!(!other_remains(
            DEMO.exe,
            Some(&hub),
            &standalone,
            Some(&hub)
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn quotes_exec_paths() {
        assert_eq!(desktop_quote(Path::new("/opt/a b/x")), "\"/opt/a b/x\"");
        assert_eq!(desktop_quote(Path::new("/a$b")), "\"/a\\\\$b\"");
    }

    #[test]
    fn launcher_and_login_entry_are_complete() {
        let launcher = DEMO.launcher("\"/opt/demo\"");
        for line in [
            "Name=Demo",
            "GenericName[de]=Beispiel",
            "Comment=Shows how it works",
            "Exec=\"/opt/demo\"",
            "StartupWMClass=io.github.sirsnolte.TuxhubDemo",
        ] {
            assert!(launcher.lines().any(|l| l == line), "{line}");
        }
        let login = DEMO.login_entry("\"/opt/demo\"");
        assert!(login.lines().any(|l| l == "Exec=\"/opt/demo\" daemon"));
    }
}
