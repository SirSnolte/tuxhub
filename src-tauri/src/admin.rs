//! Tasks that need root, run through pkexec with a clear password prompt.
//!
//! The rpm and deb packages install a polkit policy with one action per
//! purpose and a small helper program for each (`src-tauri/polkit/`). pkexec
//! then shows the action's own text, for example "Install a tuxhub update",
//! instead of the raw command, and the helper checks its arguments and does
//! only its one task. Without the policy (a development build or the
//! AppImage) tuxhub runs the package manager through pkexec directly.
//!
//! Either way the hub says right before the prompt what it is for: every
//! prompt is announced as an `admin-prompt` event (see [`Prompt`]).

use crate::local_updates::CANCELLED;
use crate::tools::{self, Programs};
use serde::Serialize;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// File name of the policy under `/usr/share/polkit-1/actions`.
pub const POLICY_FILE: &str = "io.github.sirsnolte.tuxhub.policy";
/// Where polkit reads the policies of installed packages.
pub const POLICY_DIR: &str = "/usr/share/polkit-1/actions";
/// Where the packages put the helpers: rpm, then deb.
pub const HELPER_DIRS: [&str; 2] = ["/usr/libexec/tuxhub", "/usr/lib/tuxhub"];

/// What a password prompt is for. Each purpose has its own polkit action
/// and helper of the same name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Purpose {
    /// Install a downloaded tuxhub update. Windows updates need no
    /// permission (the installer is per user).
    #[cfg_attr(not(unix), allow(dead_code))]
    SelfUpdate,
    /// Install an app's package from the workshop.
    PackagesInstall,
    /// Install the updates of installed packages.
    PackagesUpdate,
    /// Remove installed packages.
    PackagesRemove,
    /// Install the packages of a backup from the repositories.
    RestorePackages,
}

impl Purpose {
    #[cfg(all(test, unix))]
    pub const ALL: [Purpose; 5] = [
        Purpose::SelfUpdate,
        Purpose::PackagesInstall,
        Purpose::PackagesUpdate,
        Purpose::PackagesRemove,
        Purpose::RestorePackages,
    ];

    /// File name of the helper and last part of the polkit action id.
    pub fn name(self) -> &'static str {
        match self {
            Purpose::SelfUpdate => "self-update",
            Purpose::PackagesInstall => "packages-install",
            Purpose::PackagesUpdate => "packages-update",
            Purpose::PackagesRemove => "packages-remove",
            Purpose::RestorePackages => "restore-packages",
        }
    }

    #[cfg(all(test, unix))]
    pub fn action_id(self) -> String {
        format!("io.github.sirsnolte.tuxhub.{}", self.name())
    }
}

/// The helper pkexec runs for `purpose`, when the policy and the helper are
/// installed; otherwise `None` and the caller runs the program directly.
pub fn helper(programs: &Programs, purpose: Purpose) -> Option<PathBuf> {
    if !programs.polkit_actions.join(POLICY_FILE).is_file() {
        return None;
    }
    programs
        .admin_helpers
        .iter()
        .map(|dir| dir.join(purpose.name()))
        .find(|path| path.is_file())
}

/// The helper `packages-install` as one shell script, for systems without the
/// installed helpers (the AppImage): the package goes in on standard input
/// there too, never as a path another program could swap during the prompt.
pub fn install_script() -> String {
    const LIB: &str = include_str!("../polkit/helpers/lib.sh");
    const INSTALL: &str = include_str!("../polkit/helpers/packages-install");
    format!("{LIB}\n{}", INSTALL.replace(". \"${0%/*}/lib.sh\"\n", ""))
}

/// Where programs that run as root come from. Never the user's PATH: any
/// program of the user can put a file of the same name in there.
const SYSTEM_DIRS: &[&str] = &[
    "/usr/bin",
    "/usr/sbin",
    "/bin",
    "/sbin",
    "/run/wrappers/bin",
    "/run/current-system/sw/bin",
];

/// A program pkexec runs, and pkexec itself: only by its full path.
pub fn absolute(program: &Path) -> Result<PathBuf, String> {
    if program.is_absolute() {
        return Ok(program.to_path_buf());
    }
    SYSTEM_DIRS
        .iter()
        .map(|dir| Path::new(dir).join(program))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("{} is missing", program.display()))
}

/// The prompt that is about to appear (`active`) or has closed. `items`
/// says what it is about: package names, or the version of an update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prompt {
    pub purpose: Purpose,
    pub items: Vec<String>,
    pub active: bool,
}

type Listener = Box<dyn Fn(&Prompt) + Send + Sync>;
static LISTENER: OnceLock<Listener> = OnceLock::new();

/// Sets where prompts are announced (the window, as an event). Once.
pub fn on_prompt(listener: impl Fn(&Prompt) + Send + Sync + 'static) {
    let _ = LISTENER.set(Box::new(listener));
}

/// Announces a prompt of the system, also one tuxhub does not start through
/// pkexec (Windows asking for permission).
pub fn announce(purpose: Purpose, items: &[String], active: bool) {
    if let Some(listener) = LISTENER.get() {
        listener(&Prompt {
            purpose,
            items: items.to_vec(),
            active,
        });
    }
}

/// Runs `program args` as root through pkexec, announced as `purpose` about
/// `items`. `input` goes to the program's standard input. A closed prompt
/// (pkexec's exit codes 126 and 127) gives [`CANCELLED`].
pub async fn pkexec<I, S>(
    programs: &Programs,
    purpose: Purpose,
    items: &[String],
    program: &Path,
    args: I,
    input: Option<&[u8]>,
) -> Result<(), String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    announce(purpose, items, true);
    let result = run(programs, program, args, input).await;
    announce(purpose, items, false);
    result
}

async fn run<I, S>(
    programs: &Programs,
    program: &Path,
    args: I,
    input: Option<&[u8]>,
) -> Result<(), String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut child = Command::new(absolute(&programs.pkexec)?)
        .arg(program)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("could not run pkexec: {e}"))?;
    let stdin = child.stdin.take();
    let write = async {
        if let (Some(mut stdin), Some(bytes)) = (stdin, input) {
            // A closed prompt ends pkexec before it reads: the exit code
            // tells, not the broken pipe.
            let _ = stdin.write_all(bytes).await;
        }
    };
    let (_, out) = tokio::join!(write, child.wait_with_output());
    let out = out.map_err(|e| format!("could not run pkexec: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(()),
        // The password prompt was closed or the user may not do this.
        Some(126) | Some(127) => Err(CANCELLED.into()),
        _ => Err(tools::failure_text(&out)),
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::tools::Fakes;
    use std::sync::Mutex;

    #[test]
    fn root_programs_come_from_the_system_only() {
        let sh = absolute(Path::new("sh")).unwrap();
        assert!(SYSTEM_DIRS.iter().any(|d| sh.starts_with(d)), "{sh:?}");
        assert!(absolute(Path::new("tuxhub-no-such-program")).is_err());
        assert_eq!(absolute(Path::new("/x/dnf")).unwrap(), Path::new("/x/dnf"));
    }

    const HELPERS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/polkit/helpers");
    const POLICY_RPM: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/polkit/io.github.sirsnolte.tuxhub.policy"
    );
    const POLICY_DEB: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/polkit/deb/io.github.sirsnolte.tuxhub.policy"
    );

    /// Installs the real policy and helpers into the fakes: the helpers run
    /// the fake package managers, and pkexec just runs its program.
    pub(crate) fn install_helpers(f: &Fakes) {
        let actions = f.dir.join("polkit-actions");
        let libexec = f.dir.join("libexec");
        std::fs::create_dir_all(&actions).unwrap();
        std::fs::create_dir_all(&libexec).unwrap();
        std::fs::copy(POLICY_RPM, actions.join(POLICY_FILE)).unwrap();
        for p in Purpose::ALL {
            f.set_from(&libexec.join(p.name()), Path::new(HELPERS).join(p.name()));
        }
        let lib = std::fs::read_to_string(Path::new(HELPERS).join("lib.sh")).unwrap();
        assert!(lib.contains("\nBIN=/usr/bin\n"));
        let lib = lib.replace(
            "\nBIN=/usr/bin\n",
            &format!("\nBIN='{}'\n", f.dir.display()),
        );
        std::fs::write(libexec.join("lib.sh"), lib).unwrap();
        f.set("pkexec", "exec \"$@\"");
    }

    pub(crate) fn calls(f: &Fakes) -> Vec<String> {
        std::fs::read_to_string(f.dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    /// Runs a helper the way pkexec would, with `input` on standard input.
    async fn helper_run(
        f: &Fakes,
        purpose: Purpose,
        args: &[&str],
        input: &[u8],
    ) -> Result<(), String> {
        let helper = helper(&f.programs, purpose).expect("helper installed");
        pkexec(&f.programs, purpose, &[], &helper, args, Some(input)).await
    }

    #[test]
    fn helper_needs_policy_and_program() {
        let f = Fakes::new("admin-find");
        assert_eq!(helper(&f.programs, Purpose::PackagesUpdate), None);
        install_helpers(&f);
        assert_eq!(
            helper(&f.programs, Purpose::PackagesUpdate),
            Some(f.dir.join("libexec/packages-update"))
        );
        std::fs::remove_file(f.dir.join("polkit-actions").join(POLICY_FILE)).unwrap();
        assert_eq!(helper(&f.programs, Purpose::PackagesUpdate), None);
    }

    #[test]
    fn real_programs_look_in_the_system_folders() {
        let p = Programs::default();
        assert_eq!(p.polkit_actions, Path::new(POLICY_DIR));
        assert_eq!(p.admin_helpers, HELPER_DIRS.map(PathBuf::from).to_vec());
    }

    /// Every action of the policy: one per purpose, with English and German
    /// texts and the helper of the same name.
    fn check_policy(path: &str, dir: &str) {
        let ok = std::process::Command::new("xmllint")
            .args(["--noout", path])
            .status();
        if let Ok(status) = ok {
            assert!(status.success(), "{path} is not well-formed XML");
        }
        let xml = std::fs::read_to_string(path).unwrap();
        let actions: Vec<&str> = xml.split("<action id=\"").skip(1).collect();
        assert_eq!(actions.len(), Purpose::ALL.len(), "{path}");
        for p in Purpose::ALL {
            let id = p.action_id();
            let action = actions
                .iter()
                .find(|a| a.starts_with(&format!("{id}\"")))
                .unwrap_or_else(|| panic!("{path} has no action {id}"));
            for tag in [
                "<description>",
                "<description xml:lang=\"de\">",
                "<message>",
                "<message xml:lang=\"de\">",
            ] {
                let text = action.split(tag).nth(1).and_then(|r| r.split('<').next());
                assert!(
                    text.is_some_and(|t| !t.trim().is_empty()),
                    "{id} lacks {tag}"
                );
            }
            assert!(
                action.contains(&format!(
                    "<annotate key=\"org.freedesktop.policykit.exec.path\">{dir}/{}</annotate>",
                    p.name()
                )),
                "{id} runs the wrong program"
            );
            assert!(action.contains("<allow_active>auth_admin</allow_active>"));
            assert!(action.contains("<allow_any>auth_admin</allow_any>"));
            assert!(action.contains("<allow_inactive>auth_admin</allow_inactive>"));
        }
    }

    #[test]
    fn policies_have_one_action_per_purpose_with_texts_and_helper() {
        check_policy(POLICY_RPM, HELPER_DIRS[0]);
        check_policy(POLICY_DEB, HELPER_DIRS[1]);
        // The deb policy differs only in the folder of the helpers.
        let rpm = std::fs::read_to_string(POLICY_RPM).unwrap();
        let deb = std::fs::read_to_string(POLICY_DEB).unwrap();
        assert_eq!(rpm.replace(HELPER_DIRS[0], HELPER_DIRS[1]), deb);
    }

    #[test]
    fn bundles_ship_policy_and_helpers() {
        let conf: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tauri.conf.json"))
                .unwrap(),
        )
        .unwrap();
        for (format, dir, policy) in [
            (
                "rpm",
                HELPER_DIRS[0],
                "polkit/io.github.sirsnolte.tuxhub.policy",
            ),
            (
                "deb",
                HELPER_DIRS[1],
                "polkit/deb/io.github.sirsnolte.tuxhub.policy",
            ),
        ] {
            let files = &conf["bundle"]["linux"][format]["files"];
            assert_eq!(
                files[format!("{POLICY_DIR}/{POLICY_FILE}")],
                policy,
                "{format}"
            );
            for name in Purpose::ALL.map(Purpose::name).iter().chain(&["lib.sh"]) {
                assert_eq!(
                    files[format!("{dir}/{name}")],
                    format!("polkit/helpers/{name}"),
                    "{format} {name}"
                );
            }
        }
        // Helpers must be executable in the package.
        use std::os::unix::fs::PermissionsExt;
        for p in Purpose::ALL {
            let mode = std::fs::metadata(Path::new(HELPERS).join(p.name()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755, "{}", p.name());
        }
    }

    static SEEN: Mutex<Vec<Prompt>> = Mutex::new(Vec::new());

    /// The prompts announced so far in this test run (all tests share them).
    pub(crate) fn announced() -> Vec<Prompt> {
        on_prompt(|p| SEEN.lock().unwrap().push(p.clone()));
        SEEN.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn prompt_is_announced_around_pkexec() {
        announced();
        let f = Fakes::new("admin-announce");
        f.set("pkexec", "exit 0");
        let items = vec!["announce-probe".to_string()];
        pkexec(
            &f.programs,
            Purpose::PackagesRemove,
            &items,
            Path::new("/x"),
            ["a"],
            None,
        )
        .await
        .unwrap();
        let seen: Vec<bool> = announced()
            .iter()
            .filter(|p| p.items == items && p.purpose == Purpose::PackagesRemove)
            .map(|p| p.active)
            .collect();
        assert_eq!(seen, [true, false]);
    }

    #[tokio::test]
    async fn closed_prompt_is_cancelled_not_an_error() {
        let f = Fakes::new("admin-cancel");
        for code in ["126", "127"] {
            f.set("pkexec", &format!("exit {code}"));
            let r = pkexec(
                &f.programs,
                Purpose::PackagesUpdate,
                &[],
                Path::new("/x"),
                ["y"],
                None,
            )
            .await;
            assert_eq!(r, Err(CANCELLED.to_string()));
        }
        f.set("pkexec", "echo 'disk full' >&2; exit 1");
        let r = pkexec(
            &f.programs,
            Purpose::PackagesUpdate,
            &[],
            Path::new("/x"),
            ["y"],
            None,
        )
        .await;
        assert_eq!(r, Err("disk full".to_string()));
    }

    #[tokio::test]
    async fn cancel_before_reading_input_is_still_cancelled() {
        let f = Fakes::new("admin-cancel-input");
        f.set("pkexec", "exit 126");
        let big = vec![0u8; 4 << 20];
        let r = pkexec(
            &f.programs,
            Purpose::SelfUpdate,
            &[],
            Path::new("/x"),
            ["rpm"],
            Some(&big),
        )
        .await;
        assert_eq!(r, Err(CANCELLED.to_string()));
    }

    #[tokio::test]
    async fn update_helper_checks_manager_and_names() {
        let f = Fakes::new("admin-update");
        install_helpers(&f);
        f.set("dnf", "exit 0");
        f.set("apt-get", "exit 0");
        helper_run(
            &f,
            Purpose::PackagesUpdate,
            &["dnf", "firefox", "gimp"],
            b"",
        )
        .await
        .unwrap();
        helper_run(&f, Purpose::PackagesUpdate, &["apt-get", "vlc"], b"")
            .await
            .unwrap();
        for bad in [
            &["dnf"][..],
            &["rpm", "firefox"],
            &["zypper", "firefox"],
            &["dnf", "-y"],
            &["dnf", "--setopt=x"],
            &["dnf", "a b"],
            &["dnf", "../etc"],
            &["dnf", "."],
            &["dnf", "fire;fox"],
            &["dnf", "$(id)"],
            &["dnf", ""],
            &["dnf", "ok", "/bin/sh"],
            // apt-get would remove "ufw", dnf would take a local file.
            &["apt-get", "ufw-"],
            &["dnf", "evil.rpm"],
            &["apt-get", "evil.deb"],
        ] {
            let r = helper_run(&f, Purpose::PackagesUpdate, bad, b"").await;
            assert!(r.is_err(), "{bad:?} was accepted");
            assert_ne!(r, Err(CANCELLED.to_string()), "{bad:?}");
        }
        let long = "a".repeat(256);
        assert!(
            helper_run(&f, Purpose::PackagesUpdate, &["dnf", &long], b"")
                .await
                .is_err()
        );
        let calls = calls(&f);
        let managers: Vec<_> = calls
            .iter()
            .filter(|c| c.starts_with("dnf ") || c.starts_with("apt-get "))
            .collect();
        assert_eq!(
            managers,
            [
                "dnf -y upgrade firefox gimp",
                "apt-get -y install --only-upgrade vlc"
            ]
        );
    }

    #[tokio::test]
    async fn remove_and_restore_helpers_run_their_one_command() {
        let f = Fakes::new("admin-remove");
        install_helpers(&f);
        for m in ["dnf", "zypper", "apt-get"] {
            f.set(m, "exit 0");
        }
        helper_run(&f, Purpose::PackagesRemove, &["dnf", "gimp"], b"")
            .await
            .unwrap();
        helper_run(&f, Purpose::PackagesRemove, &["zypper", "gimp"], b"")
            .await
            .unwrap();
        helper_run(&f, Purpose::PackagesRemove, &["apt-get", "gimp"], b"")
            .await
            .unwrap();
        helper_run(&f, Purpose::RestorePackages, &["dnf", "a", "b"], b"")
            .await
            .unwrap();
        helper_run(&f, Purpose::RestorePackages, &["apt-get", "a"], b"")
            .await
            .unwrap();
        assert!(
            helper_run(&f, Purpose::RestorePackages, &["zypper", "a"], b"")
                .await
                .is_err()
        );
        assert!(
            helper_run(&f, Purpose::PackagesRemove, &["dnf", "-x"], b"")
                .await
                .is_err()
        );
        let calls: Vec<_> = calls(&f)
            .into_iter()
            .filter(|c| !c.starts_with("pkexec"))
            .collect();
        assert_eq!(
            calls,
            [
                "dnf -y remove gimp",
                "zypper --non-interactive remove gimp",
                "apt-get -y remove gimp",
                "dnf -y install a b",
                "apt-get -y install a",
            ]
        );
    }

    /// "name+" and names with a dot mean something else to apt-get, unless a
    /// package has exactly that name.
    #[tokio::test]
    async fn apt_names_with_a_second_meaning_must_exist_exactly() {
        let f = Fakes::new("admin-apt-names");
        install_helpers(&f);
        f.set("apt-get", "exit 0");
        f.set(
            "dpkg-query",
            "case $3 in g++|python3.11) exit 0;; *) exit 1;; esac",
        );
        f.set(
            "apt-cache",
            "printf '%s\\n' g++ g++-13 python3.11 python3.11-dev",
        );
        for p in [
            Purpose::PackagesRemove,
            Purpose::PackagesUpdate,
            Purpose::RestorePackages,
        ] {
            helper_run(&f, p, &["apt-get", "g++", "python3.11", "vlc"], b"")
                .await
                .unwrap();
            for bad in ["openssh-server+", "l.b", "python3.1"] {
                let r = helper_run(&f, p, &["apt-get", "vlc", bad], b"").await;
                assert!(r.is_err(), "{p:?} took {bad}");
            }
        }
        let runs = calls(&f)
            .iter()
            .filter(|c| c.starts_with("apt-get"))
            .count();
        assert_eq!(runs, 3);
    }

    #[tokio::test]
    async fn helper_failure_is_not_taken_for_a_closed_prompt() {
        let f = Fakes::new("admin-127");
        install_helpers(&f);
        f.set("dnf", "echo 'no such package' >&2; exit 127");
        let r = helper_run(&f, Purpose::PackagesUpdate, &["dnf", "x"], b"").await;
        assert_eq!(r, Err("no such package".to_string()));
    }

    #[tokio::test]
    async fn install_helper_reads_the_package_from_standard_input() {
        let f = Fakes::new("admin-install");
        install_helpers(&f);
        // The fake package manager shows the package it got.
        let show = "for a; do case $a in *.rpm|*.deb) cat \"$a\" >> \"${0%/*}/got\";; esac; done";
        for m in ["dnf", "zypper", "apt-get"] {
            f.set(m, show);
        }
        helper_run(&f, Purpose::PackagesInstall, &["dnf", "rpm"], b"RPM1")
            .await
            .unwrap();
        helper_run(&f, Purpose::PackagesInstall, &["zypper", "rpm"], b"RPM2")
            .await
            .unwrap();
        helper_run(&f, Purpose::PackagesInstall, &["apt-get", "deb"], b"DEB3")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(f.dir.join("got")).unwrap(),
            "RPM1RPM2DEB3"
        );
        for bad in [
            &["dnf", "deb"][..],
            &["apt-get", "rpm"],
            &["dnf"],
            &["rpm", "rpm"],
            &["dnf", "rpm", "x"],
        ] {
            assert!(
                helper_run(&f, Purpose::PackagesInstall, bad, b"X")
                    .await
                    .is_err(),
                "{bad:?}"
            );
        }
        assert!(
            helper_run(&f, Purpose::PackagesInstall, &["dnf", "rpm"], b"")
                .await
                .is_err()
        );
        let calls = calls(&f);
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("dnf -y install /") && c.ends_with("/package.rpm"))
        );
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("zypper --non-interactive install --allow-unsigned-rpm /"))
        );
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("apt-get -y install /") && c.ends_with("/package.deb"))
        );
        // The temporary package is gone afterwards.
        let tmp = calls
            .iter()
            .find_map(|c| c.strip_prefix("dnf -y install "))
            .unwrap();
        assert!(!Path::new(tmp).exists());
    }

    /// The fake `tuxhub-verify` accepts the package `PKG` with the signature
    /// `signed` as version 0.20.0; the real one has its own tests.
    pub(crate) fn fake_verify(f: &Fakes) {
        f.set(
            "libexec/tuxhub-verify",
            "[ \"$(cat \"$2\")\" = PKG ] && [ \"$3\" = signed ] && echo 0.20.0",
        );
    }

    /// `signed`, as the updater hands signatures on.
    pub(crate) const SIGNED: &str = "c2lnbmVk";

    #[tokio::test]
    async fn self_update_helper_installs_only_a_signed_tuxhub() {
        let f = Fakes::new("admin-self");
        install_helpers(&f);
        fake_verify(&f);
        // The package tools report what `package` says.
        let package = f.dir.join("package");
        let tell = format!("cat '{}'", package.display());
        f.set("rpm", &format!("case $1 in -qp) {tell};; esac"));
        f.set("dpkg-deb", &tell);
        f.set("dpkg", "exit 0");
        let run = async |name: &str, args: &[&str], input: &[u8]| {
            std::fs::write(&package, name).unwrap();
            helper_run(&f, Purpose::SelfUpdate, args, input).await
        };
        run("tuxhub 0.20.0", &["rpm", SIGNED], b"PKG")
            .await
            .unwrap();
        run("tuxhub 0.20.0", &["deb", SIGNED], b"PKG")
            .await
            .unwrap();
        for (name, args, input) in [
            ("evil 0.20.0", &["rpm", SIGNED][..], &b"PKG"[..]),
            ("tuxhub-extra 0.20.0", &["deb", SIGNED], b"PKG"),
            // Not the version that was signed.
            ("tuxhub 0.18.0", &["rpm", SIGNED], b"PKG"),
            ("tuxhub 0.18.0", &["deb", SIGNED], b"PKG"),
            ("tuxhub 0.20.0", &["rpm", SIGNED], b"another package"),
            ("tuxhub 0.20.0", &["rpm", "b3RoZXI="], b"PKG"),
            ("tuxhub 0.20.0", &["rpm", "no base64!"], b"PKG"),
            ("tuxhub 0.20.0", &["rpm", ""], b"PKG"),
            ("tuxhub 0.20.0", &["rpm"], b"PKG"),
            ("tuxhub 0.20.0", &["tar", SIGNED], b"PKG"),
        ] {
            let r = run(name, args, input).await;
            assert!(r.is_err(), "{name} {args:?} was installed");
            assert_ne!(r, Err(CANCELLED.to_string()));
        }
        // Without the program that checks, nothing is installed.
        std::fs::remove_file(f.dir.join("libexec/tuxhub-verify")).unwrap();
        assert!(
            run("tuxhub 0.20.0", &["rpm", SIGNED], b"PKG")
                .await
                .is_err()
        );
        let installs: Vec<_> = calls(&f)
            .into_iter()
            .filter(|c| c.starts_with("rpm -U") || c.starts_with("dpkg -i"))
            .collect();
        assert_eq!(installs.len(), 2, "{installs:?}");
        assert!(installs[0].starts_with("rpm -U --nosignature /"));
        assert!(installs[1].starts_with("dpkg -i /"));
    }
}
