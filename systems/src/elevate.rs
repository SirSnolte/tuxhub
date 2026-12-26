//! Everything that needs administrator rights asks through here.
//!
//! On Linux each task has a polkit action of its own, so the system dialog
//! names the task instead of a command. pkexec starts a fixed program that
//! can do only that task and checks its arguments. The programs and the
//! policy are written along with the first request that needs a password
//! anyway; `uninstall` removes them. On Windows, UAC asks.
//!
//! Before every request the interface learns what it is for
//! (`password-prompt`), and again when it is over.

use serde_json::{Value, json};
use std::sync::{Mutex, OnceLock};

type Watcher = Box<dyn Fn(Value) + Send + Sync>;

static CURRENT: Mutex<Option<Value>> = Mutex::new(None);
static WATCHER: OnceLock<Watcher> = OnceLock::new();

/// The answer of a request the user closed or did not confirm: no error.
pub const CANCELLED: &str = "cancelled";

/// Calls `f` with the request that waits now, or `null` once it is over.
pub fn watch(f: impl Fn(Value) + Send + Sync + 'static) {
    let _ = WATCHER.set(Box::new(f));
}

/// The request that waits: `{for, os, first, ...}`, or `null`.
pub fn current() -> Value {
    CURRENT.lock().unwrap().clone().unwrap_or(Value::Null)
}

/// Announces a request for rights until it is dropped.
pub(crate) struct Asking;

impl Asking {
    /// `purpose` is one of the tasks; `detail` holds what the interface needs
    /// to name it (an object).
    pub(crate) fn new(purpose: &str, mut detail: Value) -> Self {
        if !detail.is_object() {
            detail = json!({});
        }
        detail["for"] = json!(purpose);
        detail["os"] = json!(std::env::consts::OS);
        if detail.get("first").is_none() {
            detail["first"] = json!(false);
        }
        set(Some(detail));
        Asking
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        set(None);
    }
}

fn set(v: Option<Value>) {
    *CURRENT.lock().unwrap() = v.clone();
    if let Some(w) = WATCHER.get() {
        w(v.unwrap_or(Value::Null));
    }
}

/// Runs a program with administrator rights (UAC) and waits for it, after
/// telling the interface what for.
#[cfg(windows)]
pub fn run_windows(
    purpose: &str,
    detail: Value,
    program: &std::path::Path,
    arguments: &str,
    seconds: u32,
) -> Result<(), String> {
    let _asking = Asking::new(purpose, detail);
    crate::platform::run_elevated_for(program, arguments, seconds)
}

#[cfg(unix)]
pub use linux::*;

#[cfg(unix)]
mod linux {
    use super::{Asking, CANCELLED};
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// Prefix of all action IDs.
    pub const ID: &str = "io.github.sirsnolte.tuxhub.systems";
    /// The fixed programs, one per task, owned by root.
    pub const DIR: &str = "/usr/local/libexec/tuxhub-systems";
    /// polkit reads actions only from this folder.
    pub const POLICY_DIR: &str = "/usr/share/polkit-1/actions";

    pub fn policy_path() -> PathBuf {
        Path::new(POLICY_DIR).join(format!("{ID}.policy"))
    }

    /// A task that needs the password, with the text of its system dialog.
    pub struct Action {
        pub name: &'static str,
        pub en: &'static str,
        pub de: &'static str,
        /// What the program accepts, checked before it does anything.
        pub check: &'static str,
    }

    pub const ACTIONS: [Action; 6] = [
        Action {
            name: "setup",
            en: "Systems: set up the helper and fan control",
            de: "Systems: Helfer und Lüftersteuerung einrichten",
            // User ID, size of the helper program, then the fan driver:
            // name, version, module, modules to block, module options.
            check: r#"[ $# -eq 7 ] || exit 2
case $1 in ''|*[!0-9]*) exit 2 ;; esac
case $2 in ''|*[!0-9]*) exit 2 ;; esac
case $3 in none|nct6687d|it87) ;; *) exit 2 ;; esac
case $4 in *[!0-9a-f]*) exit 2 ;; esac
case $5 in *[!a-z0-9_]*) exit 2 ;; esac
case $6 in *[!a-z0-9_\ ]*) exit 2 ;; esac
case $7 in *[!A-Za-z0-9_=,.\ ]*) exit 2 ;; esac
"#,
        },
        Action {
            name: "remove",
            en: "Systems: remove the helper and fan control",
            de: "Systems: Helfer und Lüftersteuerung entfernen",
            check: "[ $# -eq 0 ] || exit 2\n",
        },
        Action {
            name: "mok",
            en: "Systems: confirm the signing key of the fan driver again",
            de: "Systems: Signaturschlüssel des Lüftertreibers erneut bestätigen",
            check: "[ $# -eq 0 ] || exit 2\n",
        },
        Action {
            name: "overdrive",
            en: "Systems: switch Overdrive of the AMD graphics card",
            de: "Systems: Overdrive der AMD-Grafikkarte umschalten",
            check: r#"case $#:${1:-} in
  1:off) ;;
  2:on) case $2 in 0x|0x*[!0-9a-f]*) exit 2 ;; 0x*) ;; *) exit 2 ;; esac ;;
  *) exit 2 ;;
esac
"#,
        },
        Action {
            name: "cleanup",
            en: "Systems: free up disk space (package cache, old logs)",
            de: "Systems: Speicherplatz freigeben (Paket-Cache, alte Protokolle)",
            check: r#"[ $# -ge 1 ] && [ $# -le 3 ] || exit 2
for a in "$@"; do case $a in packages|journal|snaps) ;; *) exit 2 ;; esac; done
"#,
        },
        Action {
            name: "optimize",
            en: "Systems: fix what Optimize found",
            de: "Systems: Funde von „Optimieren“ beheben",
            // Triples of step number, action and name (a unit, packages
            // separated by spaces, a release, or `-`).
            check: r#"[ $# -ge 3 ] && [ $(($# % 3)) -eq 0 ] || exit 2
i=0
for a in "$@"; do
  case $((i % 3)) in
    0) case $a in ''|*[!0-9]*) exit 2 ;; esac ;;
    1) case $a in reset|restart|reinstall|remove|release|release-start|trim|vmware|coredumps|packages|journal|snaps) ;; *) exit 2 ;; esac ;;
    2) case $a in -) ;; ''|-*|*[!A-Za-z0-9@._+:~^\\\ -]*) exit 2 ;; esac ;;
  esac
  i=$((i + 1))
done
"#,
        },
    ];

    fn action(name: &str) -> Option<&'static Action> {
        ACTIONS.iter().find(|a| a.name == name)
    }

    /// What the program of a task does after its check.
    fn body(name: &str) -> String {
        match name {
            "setup" => crate::helper::setup_script(),
            "remove" => crate::helper::remove_script(),
            "mok" => crate::fans::setup::mok_request_script(""),
            "overdrive" => crate::fans::setup::OVERDRIVE_SCRIPT.replace("@ROOT@", ""),
            "cleanup" => crate::cleanup::system_program(),
            "optimize" => crate::optimize::root_script(),
            _ => unreachable!("unknown task {name}"),
        }
    }

    /// The program of a task as it is written to `DIR`.
    pub fn program(name: &str) -> String {
        let a = action(name).expect("a known task");
        format!(
            "#!/bin/sh\n# {ID}.{name}: written by tuxhub Systems, removed by its uninstall.\numask 022\n{}{}",
            a.check,
            body(name)
        )
    }

    fn xml(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    /// The polkit policy: one action per task.
    pub fn policy() -> String {
        let mut out = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE policyconfig PUBLIC "-//freedesktop//DTD PolicyKit Policy Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/PolicyKit/1/policyconfig.dtd">
<policyconfig>
  <vendor>tuxhub Systems</vendor>
  <vendor_url>https://github.com/SirSnolte/tuxhub-systems</vendor_url>
"#,
        );
        for a in &ACTIONS {
            out += &format!(
                r#"  <action id="{ID}.{name}">
    <description>{en}</description>
    <description xml:lang="de">{de}</description>
    <message>{en}</message>
    <message xml:lang="de">{de}</message>
    <defaults>
      <allow_any>auth_admin</allow_any>
      <allow_inactive>auth_admin</allow_inactive>
      <allow_active>auth_admin</allow_active>
    </defaults>
    <annotate key="org.freedesktop.policykit.exec.path">{DIR}/{name}</annotate>
  </action>
"#,
                name = a.name,
                en = xml(a.en),
                de = xml(a.de),
            );
        }
        out + "</policyconfig>\n"
    }

    /// Writes the programs and the policy from standard input, then starts
    /// the program of the task. Arguments: the size of each program in the
    /// order of `ACTIONS`, the size of the policy, the task, its arguments.
    /// Only for the first request, or after an update changed them.
    pub fn bootstrap(root: &str) -> String {
        let names: Vec<&str> = ACTIONS.iter().map(|a| a.name).collect();
        format!(
            r#"set -eu
umask 022
R="{root}"
dir="$R{DIR}"
actions="$R{POLICY_DIR}"
take() {{
  new=$(mktemp "$2/.tuxhub-systems.XXXXXX" 2>/dev/null) || {{ head -c "$1" >/dev/null; return 1; }}
  head -c "$1" > "$new"
  chmod "$3" "$new"
  mv -f "$new" "$2/$4"
}}
mkdir -p "$dir"
chmod 0755 "$dir"
for name in {list}; do
  case $1 in ''|*[!0-9]*) exit 2 ;; esac
  take "$1" "$dir" 0755 "$name"
  shift
done
case $1 in ''|*[!0-9]*) exit 2 ;; esac
# Image-based systems keep /usr read-only: their dialogs keep the general text.
take "$1" "$actions" 0644 {ID}.policy || true
shift
if command -v restorecon >/dev/null; then restorecon -R "$dir" "$actions/{ID}.policy" >/dev/null 2>&1 || true; fi
case $1 in {alternatives}) ;; *) exit 2 ;; esac
name=$1
shift
exec "$dir/$name" "$@"
"#,
            list = names.join(" "),
            alternatives = names.join("|"),
        )
    }

    /// Whether the program of a task and the policy below `root` are the ones
    /// of this version.
    pub fn installed_at(root: &Path, name: &str) -> bool {
        let at = |p: &str| root.join(p.trim_start_matches('/'));
        let same = |p: PathBuf, text: String| std::fs::read(p).is_ok_and(|b| b == text.as_bytes());
        same(at(&policy_path().to_string_lossy()), policy())
            && same(at(&format!("{DIR}/{name}")), program(name))
    }

    pub fn installed(name: &str) -> bool {
        action(name).is_some() && installed_at(Path::new("/"), name)
    }

    /// The arguments for pkexec and what comes on standard input before the
    /// task's own input.
    pub fn invocation(name: &str, args: &[&str], installed: bool) -> (Vec<String>, Vec<u8>) {
        let args = args.iter().map(|a| a.to_string());
        if installed {
            let mut all = vec![format!("{DIR}/{name}")];
            all.extend(args);
            return (all, Vec::new());
        }
        let mut input = Vec::new();
        let mut all = vec![
            "/bin/sh".to_string(),
            "-c".into(),
            bootstrap(""),
            "sh".into(),
        ];
        for a in &ACTIONS {
            let text = program(a.name);
            all.push(text.len().to_string());
            input.extend(text.as_bytes());
        }
        let policy = policy();
        all.push(policy.len().to_string());
        input.extend(policy.as_bytes());
        all.push(name.to_string());
        all.extend(args);
        (all, input)
    }

    /// What a task printed and how it ended.
    pub struct Outcome {
        pub code: Option<i32>,
        pub stdout: String,
    }

    impl Outcome {
        /// pkexec ends with 126 or 127 when the dialog was closed or the
        /// password was wrong; the task then printed nothing.
        pub fn cancelled(&self) -> bool {
            matches!(self.code, Some(126 | 127)) && self.stdout.is_empty()
        }

        pub fn success(&self) -> bool {
            self.code == Some(0)
        }

        /// `Ok(stdout)`, or `Err((stdout, why))`.
        pub fn result(self) -> Result<String, (String, String)> {
            if self.success() {
                Ok(self.stdout)
            } else if self.cancelled() {
                Err((self.stdout, CANCELLED.into()))
            } else {
                Err((self.stdout, "failed".into()))
            }
        }
    }

    /// Runs a task as root after its password dialog. `detail` tells the
    /// window what the task is about to do; `line` sees every line printed.
    pub fn run(
        name: &str,
        args: &[&str],
        input: &[u8],
        seconds: u64,
        detail: Value,
        line: impl FnMut(&str),
    ) -> Result<Outcome, String> {
        run_with(
            Path::new("/usr/bin/pkexec"),
            installed(name),
            name,
            args,
            input,
            seconds,
            detail,
            line,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_with(
        pkexec: &Path,
        installed: bool,
        name: &str,
        args: &[&str],
        input: &[u8],
        seconds: u64,
        mut detail: Value,
        line: impl FnMut(&str),
    ) -> Result<Outcome, String> {
        if action(name).is_none() {
            return Err(format!("unknown task {name}"));
        }
        let (all, mut stdin) = invocation(name, args, installed);
        stdin.extend_from_slice(input);
        if !detail.is_object() {
            detail = json!({});
        }
        detail["first"] = json!(!installed);
        let _asking = Asking::new(name, detail);
        let mut cmd = Command::new(pkexec);
        cmd.args(&all);
        let (_, code, stdout) = crate::progress::run_lines(&mut cmd, &stdin, seconds, line)
            .map_err(|e| e.to_string())?;
        Ok(Outcome { code, stdout })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    fn test_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tuxhub-systems-elevate-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_exe(path: &Path, text: &str) {
        // `cp` writes the program, not this process: a program another test
        // starts meanwhile would inherit the open file ("Text file busy").
        let draft = path.with_extension("text");
        std::fs::write(&draft, text).unwrap();
        std::fs::set_permissions(&draft, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cp = std::process::Command::new("cp")
            .arg("-p")
            .arg(&draft)
            .arg(path)
            .status();
        assert!(cp.unwrap().success());
        std::fs::remove_file(&draft).unwrap();
    }

    /// Runs the check of a task with these arguments: `true` if accepted.
    fn accepts(name: &str, args: &[&str]) -> bool {
        let a = ACTIONS.iter().find(|a| a.name == name).unwrap();
        let script = format!("{}echo accepted\n", a.check);
        let out = std::process::Command::new("sh")
            .args(["-c", &script, "sh"])
            .args(args)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout) == "accepted\n";
        assert_eq!(said, out.status.success(), "{name} {args:?}");
        said
    }

    #[test]
    fn every_task_has_texts_in_english_and_german_and_its_own_program() {
        let policy = policy();
        let mut paths = std::collections::BTreeSet::new();
        for a in &ACTIONS {
            assert!(a.en.starts_with("Systems: ") && a.de.starts_with("Systems: "));
            assert_ne!(a.en, a.de);
            assert!(policy.contains(&format!("<action id=\"{ID}.{}\">", a.name)));
            assert!(policy.contains(&format!("<message>{}</message>", a.en)));
            assert!(policy.contains(&format!("<message xml:lang=\"de\">{}</message>", a.de)));
            let path = format!("{DIR}/{}", a.name);
            assert!(policy.contains(&format!(
                "<annotate key=\"org.freedesktop.policykit.exec.path\">{path}</annotate>"
            )));
            assert!(paths.insert(path), "one program per task");
            let program = program(a.name);
            assert!(program.starts_with("#!/bin/sh\n"));
            assert!(program.contains(a.check));
            // Files root writes are never open to others, whoever asked.
            assert!(program.contains("\numask 022\n"));
        }
        assert_eq!(policy.matches("<action ").count(), ACTIONS.len());
        assert_eq!(
            policy
                .matches("<allow_active>auth_admin</allow_active>")
                .count(),
            ACTIONS.len()
        );
        assert_eq!(
            policy_path(),
            Path::new("/usr/share/polkit-1/actions/io.github.sirsnolte.tuxhub.systems.policy")
        );
    }

    #[test]
    fn programs_and_bootstrap_are_valid_shell() {
        let mut texts: Vec<String> = ACTIONS.iter().map(|a| program(a.name)).collect();
        texts.push(bootstrap(""));
        for text in texts {
            let out = std::process::Command::new("sh")
                .args(["-n", "-c", &text])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}\n{text}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn the_policy_is_valid_xml() {
        let dir = test_dir("xml");
        let file = dir.join("p.policy");
        std::fs::write(&file, policy()).unwrap();
        // xmllint comes with libxml2; without it, the structure is checked
        // above and the balance of the tags here.
        match std::process::Command::new("xmllint")
            .args(["--noout", "--nonet"])
            .arg(&file)
            .output()
        {
            Ok(out) => assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            ),
            Err(_) => {
                let p = policy();
                for tag in ["action", "description", "message", "defaults", "annotate"] {
                    assert_eq!(
                        p.matches(&format!("<{tag}")).count(),
                        p.matches(&format!("</{tag}>")).count(),
                        "{tag}"
                    );
                }
            }
        }
    }

    #[test]
    fn programs_accept_only_their_own_arguments() {
        let setup = [
            "1000", "123456", "nct6687d", "0a1b2c", "nct6687", "nct6683", "",
        ];
        assert!(accepts("setup", &setup));
        assert!(accepts("setup", &["1000", "1", "none", "", "", "", ""]));
        assert!(accepts(
            "setup",
            &[
                "1000",
                "1",
                "it87",
                "abc",
                "it87",
                "",
                "ignore_resource_conflict=1"
            ]
        ));
        for (n, bad) in [
            (0, "1000; reboot"),
            (1, "-1"),
            (2, "../../etc"),
            (3, "1; rm -rf /"),
            (4, "nct6687 x"),
            (5, "$(reboot)"),
            (6, "a;b"),
        ] {
            let mut args = setup;
            args[n] = bad;
            assert!(!accepts("setup", &args), "{bad}");
        }
        assert!(!accepts("setup", &setup[..6]));

        for name in ["remove", "mok"] {
            assert!(accepts(name, &[]));
            assert!(!accepts(name, &["x"]));
        }

        assert!(accepts("overdrive", &["off"]));
        assert!(accepts("overdrive", &["on", "0xfff7ffff"]));
        for bad in [
            &["on"][..],
            &["on", "0x"],
            &["on", "0xZZ"],
            &["on", "$(reboot)"],
            &["off", "0x1"],
            &["toggle"],
            &[],
        ] {
            assert!(!accepts("overdrive", bad), "{bad:?}");
        }

        assert!(accepts("cleanup", &["packages", "journal", "snaps"]));
        assert!(accepts("cleanup", &["journal"]));
        for bad in [
            &[][..],
            &["other"],
            &["journal", "/etc"],
            &["a", "b", "c", "d"],
        ] {
            assert!(!accepts("cleanup", bad), "{bad:?}");
        }

        for ok in [
            &["0", "restart", "app-my\\x2dapp@autostart.service"][..],
            &["0", "remove", "libfoo gtk2-devel python3.12+extra"],
            &["0", "release", "45", "1", "trim", "-"],
            &["3", "reinstall", "glibc"],
            &["0", "reinstall", "foo~beta"],
            &["0", "reinstall", "bar^git"],
        ] {
            assert!(accepts("optimize", ok), "{ok:?}");
        }
        for bad in [
            &[][..],
            &["0", "restart"],
            &["x", "restart", "a.service"],
            &["0", "run", "a"],
            &["0", "reinstall", "--setopt=x"],
            &["0", "remove", "a;b"],
            &["0", "remove", "$(reboot)"],
            &["0", "remove", ""],
            &["0", "release", "45", "1", "trim"],
        ] {
            assert!(!accepts("optimize", bad), "{bad:?}");
        }
    }

    #[test]
    fn the_first_request_sends_programs_and_policy_ahead_of_the_input() {
        let (args, input) = invocation("cleanup", &["journal"], false);
        assert_eq!(&args[..4], ["/bin/sh", "-c", &bootstrap(""), "sh"]);
        assert_eq!(args[args.len() - 2..], ["cleanup", "journal"]);
        let mut expected: Vec<u8> = Vec::new();
        for (a, size) in ACTIONS.iter().zip(&args[4..]) {
            let text = program(a.name);
            assert_eq!(size, &text.len().to_string());
            expected.extend(text.as_bytes());
        }
        assert_eq!(args[4 + ACTIONS.len()], policy().len().to_string());
        expected.extend(policy().as_bytes());
        assert_eq!(input, expected);
    }

    /// Runs the bootstrap against a test root with a reporter in place of
    /// every program (the real ones would really clean up).
    fn bootstrap_in(root: &Path, task: &[&str], input: &[u8]) -> std::process::Output {
        use std::io::Write;
        let reporter = "#!/bin/sh\necho \"ran $*\"; cat\n";
        let mut stdin = Vec::new();
        let mut sizes = Vec::new();
        for _ in &ACTIONS {
            stdin.extend(reporter.as_bytes());
            sizes.push(reporter.len().to_string());
        }
        sizes.push(policy().len().to_string());
        stdin.extend(policy().as_bytes());
        stdin.extend(input);
        let mut child = std::process::Command::new("sh")
            .args(["-c", &bootstrap(&root.to_string_lossy()), "sh"])
            .args(&sizes)
            .args(task)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&stdin).unwrap();
        child.wait_with_output().unwrap()
    }

    #[test]
    fn the_bootstrap_writes_programs_and_policy_then_runs_the_task() {
        let root = test_dir("bootstrap").join("root");
        std::fs::create_dir_all(root.join("usr/share/polkit-1/actions")).unwrap();
        let out = bootstrap_in(&root, &["optimize", "0", "trim", "-"], b"the task's input");
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "ran 0 trim -\nthe task's input"
        );
        let dir = root.join(DIR.trim_start_matches('/'));
        for a in &ACTIONS {
            let mode = std::fs::metadata(dir.join(a.name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755, "{}", a.name);
        }
        let policy_at = root.join(policy_path().to_string_lossy().trim_start_matches('/'));
        assert_eq!(std::fs::read_to_string(&policy_at).unwrap(), policy());
        assert_eq!(
            std::fs::metadata(policy_at).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(left.is_empty(), "no temporary files left");
    }

    #[test]
    fn without_a_policy_folder_the_task_still_runs() {
        // polkit missing, or /usr read-only on an image-based system.
        let root = test_dir("bootstrap-no-policy").join("root");
        let out = bootstrap_in(&root, &["mok"], b"12345678");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ran \n12345678");
        assert!(!root.join("usr/share/polkit-1/actions").exists());
    }

    #[test]
    fn installed_means_the_files_of_this_version() {
        let root = test_dir("installed").join("root");
        let dir = root.join(DIR.trim_start_matches('/'));
        let actions = root.join(POLICY_DIR.trim_start_matches('/'));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&actions).unwrap();
        assert!(!installed_at(&root, "cleanup"));
        for a in &ACTIONS {
            std::fs::write(dir.join(a.name), program(a.name)).unwrap();
        }
        assert!(!installed_at(&root, "cleanup"), "the policy is missing");
        std::fs::write(actions.join(format!("{ID}.policy")), policy()).unwrap();
        assert!(ACTIONS.iter().all(|a| installed_at(&root, a.name)));
        std::fs::write(dir.join("cleanup"), "#!/bin/sh\n# older\n").unwrap();
        assert!(!installed_at(&root, "cleanup"), "an update changed it");
        // The other tasks keep their own dialog.
        assert!(installed_at(&root, "optimize"));
    }

    #[test]
    fn the_bootstrap_refuses_unknown_tasks_and_odd_sizes() {
        let dir = test_dir("bootstrap-refuse");
        let script = bootstrap(&dir.to_string_lossy());
        let run = |args: &[&str]| {
            std::process::Command::new("sh")
                .args(["-c", &script, "sh"])
                .args(args)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap()
                .status
                .code()
        };
        let zeros = vec!["0"; ACTIONS.len() + 1];
        let mut args = zeros.clone();
        args.push("../../bin/bash");
        assert_eq!(run(&args), Some(2));
        let mut args = zeros.clone();
        args[0] = "1 2";
        args.push("cleanup");
        assert_eq!(run(&args), Some(2));
    }

    #[test]
    fn once_installed_pkexec_starts_the_program_of_the_task() {
        let (args, input) = invocation("overdrive", &["off"], true);
        assert_eq!(args, ["/usr/local/libexec/tuxhub-systems/overdrive", "off"]);
        assert!(input.is_empty());
    }

    #[test]
    fn a_request_tells_the_window_and_maps_a_closed_dialog_to_cancelled() {
        let dir = test_dir("run");
        let pkexec = dir.join("pkexec");
        let log = dir.join("args");
        // A fake pkexec: logs its arguments and ends like a closed dialog.
        write_exe(
            &pkexec,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\nexit 126\n",
                log.display()
            ),
        );
        let seen = std::sync::Arc::new(Mutex::new(Vec::<Value>::new()));
        let s = seen.clone();
        watch(move |v| s.lock().unwrap().push(v));
        let out = run_with(
            &pkexec,
            true,
            "mok",
            &[],
            b"12345678",
            10,
            json!({}),
            |_| {},
        )
        .unwrap();
        assert!(out.cancelled());
        assert_eq!(out.result().unwrap_err().1, CANCELLED);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            format!("{DIR}/mok\n")
        );
        let seen = seen.lock().unwrap();
        let mine: Vec<&Value> = seen
            .iter()
            .filter(|v| v.is_null() || v["for"] == "mok")
            .collect();
        assert!(
            mine.iter()
                .any(|v| v["for"] == "mok" && v["first"] == false && v["os"] == "linux")
        );
        assert!(mine.last().unwrap().is_null(), "over once pkexec ended");
        assert!(run_with(&pkexec, true, "other", &[], b"", 10, json!({}), |_| {}).is_err());
    }

    #[test]
    fn failures_with_output_are_no_cancel() {
        let o = Outcome {
            code: Some(126),
            stdout: "state=failed:key\n".into(),
        };
        assert!(!o.cancelled());
        assert_eq!(o.result().unwrap_err().1, "failed");
        assert!(
            Outcome {
                code: Some(0),
                stdout: String::new()
            }
            .result()
            .is_ok()
        );
    }
}
