//! Installing the apps of a backup again.
//!
//! Linux: Flatpaks in the installation they came from (`--user` without a
//! question, `--system` after one in the interface), distribution packages
//! all together with one password prompt (see `admin`), everything else
//! "install manually".
//! Windows: `winget install --id <id> --exact --silent`, one app at a time.
//! The other system's apps go through their counterpart in the app map;
//! an unknown counterpart is never guessed. Workshop tools are installed by
//! the hub with its own installer. Programs always get an argument list,
//! never a shell.

use super::format::{self, Install, LinuxInstall, WindowsInstall};
use super::registry::AppMap;
use crate::admin::{self, Purpose};
use crate::tools::{Installation, Platform, Programs};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

/// How an item is installed on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Plan {
    Workshop {
        id: String,
    },
    Flatpak {
        id: String,
        remote: String,
        system: bool,
    },
    Package {
        name: String,
    },
    Winget {
        id: String,
    },
    /// tuxhub cannot install it (an AppImage or own program).
    Manual,
    /// No counterpart on this system is known: the user can search one.
    Unknown,
}

/// The plan for `install` on `os`.
pub fn plan(install: &Install, os: Platform, app_map: &AppMap) -> Plan {
    if let Some(id) = &install.workshop {
        return Plan::Workshop { id: id.clone() };
    }
    match os {
        Platform::Windows => {
            let w = install
                .windows
                .clone()
                .or_else(|| install.linux.as_ref().and_then(|l| app_map.windows_for(l)));
            match w.and_then(|w| w.winget) {
                Some(id) if format::valid_winget(&id) => Plan::Winget { id },
                _ => Plan::Unknown,
            }
        }
        Platform::Linux => {
            let l = install
                .linux
                .clone()
                .or_else(|| install.windows.as_ref().and_then(|w| app_map.linux_for(w)));
            match l {
                Some(LinuxInstall {
                    flatpak: Some(id),
                    remote,
                    scope,
                    ..
                }) if format::valid_package(&id) => Plan::Flatpak {
                    id,
                    remote: remote
                        .filter(|r| format::valid_package(r))
                        .unwrap_or_else(|| "flathub".into()),
                    system: scope.as_deref() == Some("system"),
                },
                Some(LinuxInstall {
                    package: Some(name),
                    ..
                }) if valid_distro_package(&name) => Plan::Package { name },
                Some(_) => Plan::Manual,
                None => Plan::Unknown,
            }
        }
    }
}

/// The result of installing one app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Outcome {
    Installed,
    AlreadyInstalled,
    /// Not installed on purpose; `reason` is a code the interface translates.
    Skipped {
        reason: String,
    },
    Failed {
        message: String,
    },
}

pub const CANCELLED: &str = "cancelled";

/// The programs the installation uses.
pub struct Installer {
    pub programs: Programs,
    pub winget: PathBuf,
}

impl Default for Installer {
    fn default() -> Self {
        Self {
            programs: Programs::default(),
            winget: "winget".into(),
        }
    }
}

/// The package manager to install packages with: its name for tuxhub's
/// helper, and the program to run without the helper.
/// A name of a distribution package from a backup.
fn valid_distro_package(name: &str) -> bool {
    format::valid_package(name) && crate::tools::valid_package_name(name)
}

fn package_manager(programs: &Programs) -> Option<(&'static str, PathBuf)> {
    let found = |p: &Path| {
        if p.is_absolute() {
            p.is_file().then(|| p.to_path_buf())
        } else {
            crate::embed::which(&p.to_string_lossy())
        }
    };
    if let Some(dnf) = found(&programs.dnf) {
        return Some(("dnf", dnf));
    }
    found(&programs.apt_get).map(|apt| ("apt-get", apt))
}

fn failure(out: &std::process::Output) -> String {
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let text: String = line.chars().take(300).collect();
    if text.is_empty() {
        format!("exit code {:?}", out.status.code())
    } else {
        text
    }
}

impl Installer {
    async fn run(&self, program: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
    }

    /// Whether the app of `plan` is already on this computer.
    pub async fn installed(&self, plan: &Plan) -> bool {
        match plan {
            Plan::Flatpak { id, system, .. } => {
                let i = if *system {
                    Installation::System
                } else {
                    Installation::User
                };
                // Either installation counts: the app is there.
                self.programs.flatpak_installed(id, i).await
                    || self
                        .programs
                        .flatpak_installed(
                            id,
                            if *system {
                                Installation::User
                            } else {
                                Installation::System
                            },
                        )
                        .await
            }
            Plan::Package { name } => {
                self.programs
                    .query(&self.programs.rpm, &["-q", "--quiet", name])
                    .await
                    .is_some_and(|o| o.status.success())
                    || self
                        .programs
                        .query(&self.programs.dpkg_query, &["-W", "-f=${Status}", name])
                        .await
                        .is_some_and(|o| o.status.success() && o.stdout.ends_with(b" installed"))
            }
            Plan::Winget { id } => self
                .run(
                    &self.winget,
                    &["list", "--id", id, "--exact", "--disable-interactivity"],
                )
                .await
                .is_ok_and(|o| o.status.success()),
            _ => false,
        }
    }

    /// Installs one Flatpak in its installation. The remote `flathub` is
    /// added when the installation lacks it; other remotes must exist.
    pub async fn flatpak(&self, id: &str, remote: &str, system: bool) -> Outcome {
        if !format::valid_package(id) || !format::valid_package(remote) {
            return Outcome::Failed {
                message: "invalid name".into(),
            };
        }
        let flag = if system { "--system" } else { "--user" };
        let flatpak = &self.programs.flatpak;
        if remote == "flathub" {
            let _ = self
                .run(
                    flatpak,
                    &[
                        "remote-add",
                        flag,
                        "--if-not-exists",
                        "flathub",
                        "https://dl.flathub.org/repo/flathub.flatpakrepo",
                    ],
                )
                .await;
        }
        match self
            .run(
                flatpak,
                &["install", flag, "--noninteractive", "-y", remote, id],
            )
            .await
        {
            Ok(o) if o.status.success() => Outcome::Installed,
            Ok(o) => Outcome::Failed {
                message: failure(&o),
            },
            Err(e) => Outcome::Failed {
                message: format!("could not run flatpak: {e}"),
            },
        }
    }

    /// The first name apt-get would take for something else: "name+" and
    /// names with a dot are only packages when one is called exactly that
    /// (the helper checks the same as root).
    async fn unknown_apt_package<'a>(
        &self,
        apt_get: &Path,
        names: &'a [String],
    ) -> Option<&'a str> {
        let cache = apt_get.with_file_name("apt-cache");
        for name in names {
            if !name.ends_with('+') && !name.contains('.') {
                continue;
            }
            let out = self.programs.query(&cache, &["pkgnames", name]).await;
            let known = out.is_some_and(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .any(|l| l == name)
            });
            if !known {
                return Some(name);
            }
        }
        None
    }

    /// Installs all `names` with one password prompt: tuxhub's helper
    /// `restore-packages <manager> …`, or `pkexec <manager> -y install …`
    /// without it. A closed password prompt skips them all.
    pub async fn packages(&self, names: &[String]) -> Outcome {
        if names.is_empty() {
            return Outcome::Installed;
        }
        if names.iter().any(|n| !valid_distro_package(n)) {
            return Outcome::Failed {
                message: "invalid package name".into(),
            };
        }
        let Some((manager, program)) = package_manager(&self.programs) else {
            return Outcome::Skipped {
                reason: "no-package-manager".into(),
            };
        };
        let mut names: Vec<String> = names.to_vec();
        names.sort_unstable();
        names.dedup();
        if manager == "apt-get"
            && let Some(name) = self.unknown_apt_package(&program, &names).await
        {
            return Outcome::Failed {
                message: format!("no such package: {name}"),
            };
        }
        let purpose = Purpose::RestorePackages;
        let result = match admin::helper(&self.programs, purpose) {
            Some(helper) => {
                let args = std::iter::once(manager).chain(names.iter().map(String::as_str));
                admin::pkexec(&self.programs, purpose, &names, &helper, args, None).await
            }
            None => {
                let args = ["-y", "install"]
                    .into_iter()
                    .chain(names.iter().map(String::as_str));
                admin::pkexec(&self.programs, purpose, &names, &program, args, None).await
            }
        };
        match result {
            Ok(()) => Outcome::Installed,
            Err(e) if e == CANCELLED => Outcome::Skipped { reason: e },
            Err(message) => Outcome::Failed { message },
        }
    }

    /// `winget install --id <id> --exact --silent`.
    pub async fn winget(&self, id: &str) -> Outcome {
        if !format::valid_winget(id) {
            return Outcome::Failed {
                message: "invalid winget id".into(),
            };
        }
        let args = [
            "install",
            "--id",
            id,
            "--exact",
            "--silent",
            "--disable-interactivity",
            "--accept-package-agreements",
            "--accept-source-agreements",
        ];
        // An installer for all users makes Windows ask for permission.
        let items = [id.to_string()];
        admin::announce(Purpose::RestorePackages, &items, true);
        let out = self.run(&self.winget, &args).await;
        admin::announce(Purpose::RestorePackages, &items, false);
        match out {
            Ok(o) if o.status.success() => Outcome::Installed,
            // ERROR_CANCELLED: the user said no to the administrator prompt.
            Ok(o) if o.status.code() == Some(1223) => Outcome::Skipped {
                reason: CANCELLED.into(),
            },
            Ok(o) => Outcome::Failed {
                message: failure(&o),
            },
            Err(e) => Outcome::Failed {
                message: format!("could not run winget: {e}"),
            },
        }
    }

    /// Searches the other system's name in the local store, for "Find…".
    /// Returns (id, name) pairs; the user chooses, nothing is installed.
    pub async fn search(&self, os: Platform, query: &str) -> Vec<(String, String)> {
        let query: String = query
            .chars()
            .filter(|c| c.is_alphanumeric() || " .-+".contains(*c))
            .take(60)
            .collect();
        let query = query.trim();
        if query.is_empty() {
            return vec![];
        }
        let out = match os {
            Platform::Linux => {
                self.run(
                    &self.programs.flatpak,
                    &["search", "--columns=application,name", query],
                )
                .await
            }
            Platform::Windows => {
                self.run(
                    &self.winget,
                    &["search", "--query", query, "--disable-interactivity"],
                )
                .await
            }
        };
        let Ok(out) = out else {
            return vec![];
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let mut found = vec![];
        for line in text.lines() {
            let pair = match os {
                Platform::Linux => line
                    .split_once('\t')
                    .map(|(id, name)| (id.trim().to_string(), name.trim().to_string()))
                    .filter(|(id, _)| format::valid_package(id)),
                // winget prints a table: Name, Id, Version, …; the id is the
                // first column that looks like one.
                Platform::Windows => line
                    .split_whitespace()
                    .find(|w| w.contains('.') && format::valid_winget(w))
                    .map(|id| {
                        let name = line.split(id).next().unwrap_or("").trim().to_string();
                        (id.to_string(), name)
                    }),
            };
            if let Some(p) = pair
                && !found.contains(&p)
            {
                found.push(p);
            }
            if found.len() >= 20 {
                break;
            }
        }
        found
    }
}

/// A Linux installation chosen with "Find…".
pub fn found_linux(id: &str) -> Option<Install> {
    format::valid_package(id).then(|| Install {
        linux: Some(LinuxInstall {
            flatpak: Some(id.into()),
            remote: Some("flathub".into()),
            scope: Some("user".into()),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// A Windows installation chosen with "Find…".
pub fn found_windows(id: &str) -> Option<Install> {
    format::valid_winget(id).then(|| Install {
        windows: Some(WindowsInstall {
            winget: Some(id.into()),
        }),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> AppMap {
        AppMap::parse(
            r#"{"apps":[{"flatpak":"com.discordapp.Discord","winget":"Discord.Discord"}]}"#,
        )
        .unwrap()
    }

    fn flatpak_install(id: &str, scope: &str) -> Install {
        Install {
            linux: Some(LinuxInstall {
                flatpak: Some(id.into()),
                remote: Some("flathub".into()),
                scope: Some(scope.into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn plans_on_both_systems() {
        let m = map();
        let d = flatpak_install("com.discordapp.Discord", "system");
        assert_eq!(
            plan(&d, Platform::Linux, &m),
            Plan::Flatpak {
                id: "com.discordapp.Discord".into(),
                remote: "flathub".into(),
                system: true
            }
        );
        assert_eq!(
            plan(&d, Platform::Windows, &m),
            Plan::Winget {
                id: "Discord.Discord".into()
            }
        );
        // Edge case 11: no counterpart known.
        let u = flatpak_install("org.example.Unknown", "user");
        assert_eq!(plan(&u, Platform::Windows, &m), Plan::Unknown);
        let w = Install {
            windows: Some(WindowsInstall {
                winget: Some("Discord.Discord".into()),
            }),
            ..Default::default()
        };
        assert!(matches!(
            plan(&w, Platform::Linux, &m),
            Plan::Flatpak { system: false, .. }
        ));
        let appimage = Install {
            linux: Some(LinuxInstall {
                desktop_id: Some("x.desktop".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(plan(&appimage, Platform::Linux, &m), Plan::Manual);
        let ws = Install {
            workshop: Some("push-to-mute".into()),
            ..Default::default()
        };
        assert_eq!(
            plan(&ws, Platform::Windows, &m),
            Plan::Workshop {
                id: "push-to-mute".into()
            }
        );
        let pkg = Install {
            linux: Some(LinuxInstall {
                package: Some("dosbox-staging".into()),
                manager: Some("rpm".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            plan(&pkg, Platform::Linux, &m),
            Plan::Package {
                name: "dosbox-staging".into()
            }
        );
    }

    #[test]
    fn found_ids_are_checked() {
        assert!(found_linux("org.example.App").is_some());
        assert!(found_linux("--from=x").is_none());
        assert!(found_windows("Example.App").is_some());
        assert!(found_windows("a b").is_none());
    }

    #[cfg(unix)]
    mod programs {
        use super::*;
        use crate::tools::Fakes;

        fn installer(f: &Fakes) -> Installer {
            Installer {
                programs: f.programs.clone(),
                winget: f.dir.join("winget"),
            }
        }

        #[tokio::test]
        async fn flatpak_installs_in_its_installation() {
            let f = Fakes::new("bk-flatpak");
            f.set("flatpak", "exit 0");
            let i = installer(&f);
            assert_eq!(
                i.flatpak("com.discordapp.Discord", "flathub", false).await,
                Outcome::Installed
            );
            let calls = f.calls();
            assert!(
                calls
                    .iter()
                    .any(|c| c.starts_with("flatpak remote-add --user --if-not-exists flathub"))
            );
            assert!(
                calls.contains(
                    &"flatpak install --user --noninteractive -y flathub com.discordapp.Discord"
                        .to_string()
                )
            );
            assert!(matches!(
                i.flatpak("--evil", "flathub", false).await,
                Outcome::Failed { .. }
            ));
        }

        #[tokio::test]
        async fn other_remotes_are_never_added() {
            let f = Fakes::new("bk-remote");
            f.set("flatpak", "exit 0");
            installer(&f)
                .flatpak("org.example.App", "fedora", true)
                .await;
            assert!(f.calls().iter().all(|c| !c.contains("remote-add")));
            assert!(f.calls().contains(
                &"flatpak install --system --noninteractive -y fedora org.example.App".to_string()
            ));
        }

        #[tokio::test]
        async fn packages_go_through_one_pkexec() {
            let f = Fakes::new("bk-pkexec");
            f.set("dnf", "exit 0");
            f.set("pkexec", "exit 0");
            let i = installer(&f);
            let out = i.packages(&["b".into(), "a".into(), "a".into()]).await;
            assert_eq!(out, Outcome::Installed);
            let pk: Vec<_> = f
                .calls()
                .into_iter()
                .filter(|c| c.starts_with("pkexec"))
                .collect();
            assert_eq!(
                pk,
                [format!(
                    "pkexec {} -y install a b",
                    f.dir.join("dnf").display()
                )]
            );
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn with_the_helper_packages_go_through_its_own_prompt() {
            let f = Fakes::new("bk-helper");
            crate::admin::tests::install_helpers(&f);
            f.set("dnf", "exit 0");
            let out = installer(&f).packages(&["b".into(), "a".into()]).await;
            assert_eq!(out, Outcome::Installed);
            let helper = f.dir.join("libexec/restore-packages");
            assert_eq!(
                f.calls(),
                [
                    format!("pkexec {} dnf a b", helper.display()),
                    "dnf -y install a b".to_string()
                ]
            );
        }

        /// apt-get removes "ufw-", installs "x+" and takes "l.b" for a pattern.
        #[tokio::test]
        async fn a_backup_cannot_turn_a_package_name_into_another_request() {
            let f = Fakes::new("bk-apt-names");
            f.set("apt-get", "exit 0");
            f.set("apt-cache", "echo g++; echo lib.a");
            f.set("pkexec", "exit 0");
            let i = installer(&f);
            for bad in ["ufw-", "ssh+", "l.b", "evil.deb"] {
                let out = i.packages(&["vlc".into(), bad.into()]).await;
                assert!(matches!(out, Outcome::Failed { .. }), "{bad}");
            }
            assert!(f.calls().iter().all(|c| !c.starts_with("pkexec")));
            let out = i.packages(&["g++".into(), "lib.a".into()]).await;
            assert_eq!(out, Outcome::Installed);
        }

        /// Edge case 12: the password prompt is closed.
        #[tokio::test]
        async fn cancelled_password_prompt_skips_the_packages() {
            let f = Fakes::new("bk-cancel");
            f.set("dnf", "exit 0");
            f.set("pkexec", "exit 126");
            let out = installer(&f).packages(&["a".into()]).await;
            assert_eq!(
                out,
                Outcome::Skipped {
                    reason: CANCELLED.into()
                }
            );
        }

        #[tokio::test]
        async fn winget_installs_by_exact_id() {
            let f = Fakes::new("bk-winget");
            f.set("winget", "[ \"$1\" = list ] && exit 1\nexit 0");
            let i = installer(&f);
            let plan = Plan::Winget {
                id: "Discord.Discord".into(),
            };
            assert!(!i.installed(&plan).await);
            assert_eq!(i.winget("Discord.Discord").await, Outcome::Installed);
            assert!(
                f.calls()
                    .iter()
                    .any(|c| c.starts_with("winget install --id Discord.Discord --exact --silent"))
            );
            f.set("winget", "exit 0");
            assert!(i.installed(&plan).await);
            assert!(matches!(i.winget("x;rm").await, Outcome::Failed { .. }));
        }

        /// Edge case 9: an installed app is found as such.
        #[tokio::test]
        async fn installed_flatpak_in_either_installation_counts() {
            let f = Fakes::new("bk-installed");
            f.flatpak_with(&[Installation::System]);
            let i = installer(&f);
            let p = Plan::Flatpak {
                id: "a.b".into(),
                remote: "flathub".into(),
                system: false,
            };
            assert!(i.installed(&p).await);
            f.flatpak_with(&[]);
            assert!(!i.installed(&p).await);
        }

        #[tokio::test]
        async fn search_lists_ids_and_names() {
            let f = Fakes::new("bk-search");
            f.set(
                "flatpak",
                "printf 'org.example.App\\tExample App\\n--bad\\tBad\\n'",
            );
            let i = installer(&f);
            assert_eq!(
                i.search(Platform::Linux, "example; rm -rf").await,
                [("org.example.App".to_string(), "Example App".to_string())]
            );
            assert!(
                f.calls()
                    .iter()
                    .any(|c| c.contains("search") && !c.contains(';'))
            );
            f.set(
                "winget",
                "printf 'Name  Id  Version\\n------\\nDiscord  Discord.Discord  1.0\\n'",
            );
            assert_eq!(
                i.search(Platform::Windows, "discord").await,
                [("Discord.Discord".to_string(), "Discord".to_string())]
            );
        }
    }
}
