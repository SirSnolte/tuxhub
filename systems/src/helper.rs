//! Client of the privileged helper (`helper/`), and its setup. Everything
//! else works without it.

use crate::engine::model::NetMode;
use serde_json::{Value, json};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

#[path = "../helper/rules.rs"]
pub mod rules;

/// Shown when the helper is not set up.
pub const MISSING: &str = "needs-helper";

/// Tests name another socket, so they never reach the real helper.
pub fn test_socket() -> Option<PathBuf> {
    std::env::var_os("TUXHUB_SYSTEMS_TEST_HELPER").map(PathBuf::from)
}

/// The pipe of the helper, without the right to create one.
#[cfg(windows)]
fn open() -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let name = test_socket().unwrap_or_else(|| rules::PIPE.into());
    let pipe = std::fs::OpenOptions::new()
        .access_mode(0x0012_019B)
        .security_qos_flags(0x0001_0000)
        .open(name)?;
    // While the helper does not run, every account can take the name.
    if !crate::platform::is_trusted_pipe(&pipe) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(pipe)
}

fn request(r: &rules::Request) -> Result<Value, String> {
    send(&serde_json::to_value(r).map_err(|e| e.to_string())?)
}

/// Any request to the helper; on Windows also the fan requests (`fans.*`).
pub fn send(r: &Value) -> Result<Value, String> {
    use std::io::{BufRead, BufReader, Write};
    #[cfg(windows)]
    let stream = open().map_err(|_| MISSING)?;
    #[cfg(unix)]
    let socket = test_socket().unwrap_or_else(|| rules::SOCKET.into());
    #[cfg(unix)]
    let stream = std::os::unix::net::UnixStream::connect(socket).map_err(|_| MISSING)?;
    #[cfg(unix)]
    let t = Some(std::time::Duration::from_secs(2));
    #[cfg(unix)]
    let _ = (stream.set_read_timeout(t), stream.set_write_timeout(t));
    let mut line = r.to_string();
    line.push('\n');
    let text = |e: std::io::Error| format!("helper: {e}");
    (&stream).write_all(line.as_bytes()).map_err(text)?;
    let mut answer = String::new();
    BufReader::new(&stream)
        .read_line(&mut answer)
        .map_err(text)?;
    let v: Value = serde_json::from_str(&answer).map_err(|e| format!("helper: {e}"))?;
    match v["error"].as_str() {
        Some(e) => Err(format!("helper: {e}")),
        None => Ok(v["result"].clone()),
    }
}

/// `{state: "ready" | "missing" | "outdated", version}`.
pub fn status() -> Value {
    match request(&rules::Request::Status {}) {
        Ok(v) if v["protocol"] == json!(rules::PROTOCOL) => {
            json!({ "state": "ready", "version": v["version"] })
        }
        Ok(v) => json!({ "state": "outdated", "version": v["version"] }),
        Err(e) if e == MISSING => json!({ "state": "missing" }),
        Err(e) => json!({ "state": "missing", "error": e }),
    }
}

/// Sets the network rules of all programs. Connections that are already
/// open do not belong to the program's scope; they are found by their port.
#[cfg(unix)]
pub fn apply_net(list: &[(&str, NetMode, &[u32])]) -> Result<(), String> {
    let rules = list
        .iter()
        .map(|(key, mode, pids)| {
            let port = |c: &crate::collect::conns::Connection| {
                c.local.rsplit(':').next()?.parse::<u16>().ok()
            };
            let open = if *mode == NetMode::Count {
                Vec::new()
            } else {
                crate::collect::conns::of(pids)
            };
            let ports = |protocol: &str| {
                let mut p: Vec<u16> = open
                    .iter()
                    .filter(|c| c.protocol == protocol)
                    .filter_map(port)
                    .filter(|p| *p != 0)
                    .collect();
                p.sort_unstable();
                p.dedup();
                p
            };
            rules::Rule {
                key: key.to_string(),
                mode: match mode {
                    NetMode::Block => rules::Net::Block,
                    NetMode::Lan => rules::Net::Lan,
                    NetMode::Count => rules::Net::Count,
                },
                tcp: ports("tcp"),
                udp: ports("udp"),
            }
        })
        .collect();
    request(&rules::Request::Apply { rules }).map(|_| ())
}

/// Program files of each program, seen so far or from its rule.
/// The files of a program, for its firewall rules.
#[cfg(windows)]
#[derive(Default)]
struct Files {
    list: Vec<String>,
    /// One of them cannot be in a rule.
    uncovered: Option<String>,
}

#[cfg(windows)]
static FILES: std::sync::Mutex<std::collections::BTreeMap<String, Files>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(windows)]
impl Files {
    fn add(&mut self, file: &str) {
        if self.list.iter().any(|f| f == file) {
            return;
        }
        if rules::valid_program(file) && self.list.len() < rules::MAX_FILES {
            self.list.push(file.into());
        } else {
            self.uncovered.get_or_insert_with(|| file.into());
        }
    }
}

/// Remembers a file of a program. The one that defines the program comes
/// first, so what it starts cannot push it out.
#[cfg(windows)]
pub fn learn(program: &str, file: &str) {
    let mut files = FILES.lock().unwrap();
    files.entry(program.into()).or_default().add(file);
}

/// Why the rules of a program do not cover all of its files.
#[cfg(windows)]
pub fn uncovered(program: &str) -> Option<String> {
    let files = FILES.lock().unwrap();
    let file = files.get(program)?.uncovered.as_ref()?;
    Some(format!("the network rule does not cover {file}"))
}

#[cfg(windows)]
pub fn apply_net(list: &[(&str, NetMode, &[u32])]) -> Result<(), String> {
    let rules: Vec<_> = {
        let files = FILES.lock().unwrap();
        list.iter()
            .filter_map(|(key, mode, _)| {
                let mode = match mode {
                    NetMode::Block => rules::Net::Block,
                    NetMode::Lan => rules::Net::Lan,
                    NetMode::Count => return None,
                };
                Some(rules::Rule {
                    key: key.to_string(),
                    mode,
                    tcp: vec![],
                    udp: vec![],
                    programs: files.get(*key)?.list.clone(),
                })
            })
            .collect()
    };
    if rules.iter().map(|r| r.programs.len()).sum::<usize>() > rules::MAX_ALL_FILES {
        return Err("too many programs with a network rule".into());
    }
    request(&rules::Request::Apply { rules }).map(|_| ())
}

/// Bytes sent and received per program: `{<id>: {out, in}}`.
pub fn counters() -> Option<Value> {
    #[cfg(unix)]
    return request(&rules::Request::Counters {}).ok();
    #[cfg(windows)]
    None
}

/// The helper program next to this one.
fn program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.join(format!(
        "tuxhub-systems-helper{}",
        std::env::consts::EXE_SUFFIX
    ));
    p.is_file().then_some(p)
}

#[cfg(unix)]
const UNIT: &str = "[Unit]
Description=Systems helper (network rules for programs)

[Service]
ExecStart=/usr/local/libexec/tuxhub-systems-helper
Restart=on-failure
RuntimeDirectory=tuxhub-systems-helper
RuntimeDirectoryMode=0755
MemoryMax=256M
CapabilityBoundingSet=CAP_NET_ADMIN
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectClock=yes
ProtectHostname=yes
RestrictAddressFamilies=AF_UNIX AF_NETLINK
RestrictNamespaces=yes
RestrictRealtime=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
";

/// The fan service: same program, own unit, no capabilities (writing hwmon
/// needs only the file rights of root). `fans-restore` runs after every end,
/// also after a crash or the watchdog, and gives the fans back (spec §6).
#[cfg(unix)]
const FANS_UNIT: &str = "[Unit]
Description=Systems fan control
After=systemd-modules-load.service

[Service]
Type=notify
ExecStart=/usr/local/libexec/tuxhub-systems-helper fans
ExecStopPost=/usr/local/libexec/tuxhub-systems-helper fans-restore
WatchdogSec=5
Restart=always
RestartSec=1
RuntimeDirectory=tuxhub-systems-fans
RuntimeDirectoryMode=0755
StateDirectory=tuxhub-systems-fans
StateDirectoryMode=0700
MemoryMax=256M
CapabilityBoundingSet=
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateNetwork=yes
RestrictAddressFamilies=AF_UNIX
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectClock=yes
ProtectHostname=yes
RestrictNamespaces=yes
RestrictRealtime=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallFilter=@system-service
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
";

/// The fixed script that installs the helper. The program comes on standard
/// input, read before the password dialog, so it cannot be exchanged while
/// the dialog is open; user id and the size of the program are arguments.
/// The fan driver part follows (`fans::setup::DRIVER_SCRIPT`).
#[cfg(unix)]
const SETUP: &str = r#"set -eu
mkdir -p /usr/local/libexec
new=$(mktemp /usr/local/libexec/.tuxhub-systems-helper.XXXXXX)
head -c "$2" > "$new"
# Whoever starts this can send any program: only the one of this version.
[ "$(sha256sum < "$new" | cut -d ' ' -f 1)" = "@HELPER@" ] || { rm -f "$new"; echo "state=failed:helper"; exit 1; }
chmod 0755 "$new"
mv -f "$new" /usr/local/libexec/tuxhub-systems-helper
cat > /etc/systemd/system/tuxhub-systems-helper.service <<'UNIT'
@UNIT@UNIT
cat > /etc/systemd/system/tuxhub-systems-fans.service <<'UNIT'
@FANS_UNIT@UNIT
touch /etc/tuxhub-systems-helper.conf
grep -qx -- "$1" /etc/tuxhub-systems-helper.conf || echo "$1" >> /etc/tuxhub-systems-helper.conf
chmod 0644 /etc/tuxhub-systems-helper.conf /etc/systemd/system/tuxhub-systems-helper.service /etc/systemd/system/tuxhub-systems-fans.service
if command -v restorecon >/dev/null; then restorecon /usr/local/libexec/tuxhub-systems-helper /etc/systemd/system/tuxhub-systems-helper.service /etc/systemd/system/tuxhub-systems-fans.service; fi
systemctl daemon-reload
systemctl enable tuxhub-systems-helper.service tuxhub-systems-fans.service
systemctl restart tuxhub-systems-helper.service tuxhub-systems-fans.service
"#;

#[cfg(unix)]
pub(crate) const REMOVE_HELPER: &str = "systemctl disable --now tuxhub-systems-fans.service tuxhub-systems-helper.service || true
rm -f /etc/systemd/system/tuxhub-systems-helper.service /etc/systemd/system/tuxhub-systems-fans.service /etc/tuxhub-systems-helper.conf /usr/local/libexec/tuxhub-systems-helper
rm -rf /var/lib/tuxhub-systems-fans
nft list tables 2>/dev/null | sed -n 's/^table inet \\(tuxhub_systems[_0-9]*\\)$/\\1/p' | while read -r t; do nft delete table inet \"$t\" || true; done
systemctl daemon-reload
rm -f /usr/share/polkit-1/actions/io.github.sirsnolte.tuxhub.systems.policy
rm -rf /usr/local/libexec/tuxhub-systems
";

/// Installs the helper. Windows asks for the rights (UAC).
#[cfg(windows)]
pub fn setup() -> Result<(), String> {
    let program = program().ok_or("the helper program is missing next to tuxhub-systems")?;
    let sid = crate::platform::own_sid_string().map_err(|e| e.to_string())?;
    crate::elevate::run_windows("setup", json!({}), &program, &format!("install {sid}"), 60)
}

#[cfg(windows)]
pub fn remove() -> Result<(), String> {
    if test_socket().is_some() || open().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Ok(());
    }
    // The installed one: only administrators can change it.
    let program = crate::platform::installed_helper().ok_or("the installed helper is missing")?;
    crate::elevate::run_windows("remove", json!({}), &program, "uninstall", 60)
}

/// Script of the setup: helper, fan service, then the fan driver.
#[cfg(unix)]
pub fn setup_script() -> String {
    setup_script_for(&program().and_then(|p| sha256(&p)).unwrap_or_default())
}

/// The SHA-256 of a file, from the program the setup itself uses.
#[cfg(unix)]
fn sha256(file: &Path) -> Option<String> {
    let out = std::process::Command::new("sha256sum")
        .stdin(std::fs::File::open(file).ok()?)
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let sum = text.split(' ').next()?;
    (out.status.success() && sum.len() == 64).then(|| sum.to_string())
}

#[cfg(unix)]
fn setup_script_for(helper: &str) -> String {
    let setup = SETUP
        .replace("@HELPER@", helper)
        .replace("@UNIT@", UNIT)
        .replace("@FANS_UNIT@", FANS_UNIT);
    format!(
        "{setup}{}",
        crate::fans::setup::driver_script().replace("@ROOT@", "")
    )
}

/// Asks MokManager again to confirm the signing key (one password dialog).
/// Returns `reboot`, or `enrolled` when it is confirmed already.
#[cfg(unix)]
pub fn mok_request(password: &str) -> Result<String, String> {
    let out = as_root("mok", &[], password.as_bytes(), json!({}));
    let text = match &out {
        Ok(t) | Err((t, _)) => t.clone(),
    };
    let state = text.lines().rev().find_map(|l| l.strip_prefix("state="));
    match (state, out) {
        (Some(s), Ok(_)) => Ok(s.to_string()),
        (Some(s), Err(_)) => Err(s.to_string()),
        (None, Err((_, e))) => Err(e),
        (None, Ok(_)) => Err("failed".into()),
    }
}

/// Script of the removal: driver, signing key, Overdrive, helper.
#[cfg(unix)]
pub fn remove_script() -> String {
    let overdrive = crate::fans::setup::OVERDRIVE_SCRIPT
        .replace("@ROOT@", "")
        .replace("set -eu\n", "");
    format!(
        "{}\n(set -- off; {overdrive}) || true\n{REMOVE_HELPER}",
        crate::fans::setup::driver_remove_script().replace("@ROOT@", "")
    )
}

/// Installs the helper, the fan service and, if `driver` is given, the
/// fan driver of the mainboard. Asks for the password once, in a system
/// dialog. Returns the state of the driver (`none`, `kernel`, `loaded`,
/// `reboot`, `immutable`, `failed:<step>`).
#[cfg(unix)]
pub fn setup(driver: Option<&crate::fans::setup::Board>, password: &str) -> Result<String, String> {
    let program = program().ok_or("the helper program is missing next to tuxhub-systems")?;
    let mut input = std::fs::read(program).map_err(|e| e.to_string())?;
    let size = input.len().to_string();
    let (name, version, module, blacklist, options) = match driver {
        Some(b) => {
            input.extend(
                crate::fans::setup::payload(&b.driver, password).map_err(|e| e.to_string())?,
            );
            (
                b.driver.clone(),
                crate::fans::setup::version(&b.driver)
                    .unwrap_or_default()
                    .to_string(),
                b.module.clone(),
                b.blacklist.join(" "),
                b.options.clone(),
            )
        }
        None => (
            "none".into(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ),
    };
    let detail = json!({ "driver": (name != "none").then_some(&name) });
    let out = as_root(
        "setup",
        &[
            &own_uid(),
            &size,
            &name,
            &version,
            &module,
            &blacklist,
            &options,
        ],
        &input,
        detail,
    );
    let state = |text: &str| {
        text.lines()
            .rev()
            .find_map(|l| l.strip_prefix("state="))
            .map(str::to_string)
    };
    match out {
        Ok(text) => Ok(state(&text).unwrap_or_else(|| "none".into())),
        Err((text, e)) => match state(&text) {
            Some(s) => Ok(s),
            None => Err(e),
        },
    }
}

/// Switches the Overdrive bit of amdgpu on or back (one password dialog).
#[cfg(unix)]
pub fn overdrive(on: bool, mask: &str) -> Result<(), String> {
    let args: &[&str] = if on { &["on", mask] } else { &["off"] };
    as_root("overdrive", args, b"", json!({ "on": on }))
        .map(|_| ())
        .map_err(|(_, e)| e)
}

/// Removes the helper, its rules and its files, the fan driver and the
/// Overdrive argument Systems set. A signing key Systems enrolled is
/// requested for deletion with `password` (asked by MokManager at the next
/// start).
#[cfg(unix)]
pub fn remove(password: &str) -> Result<(), String> {
    let left = ["/etc/tuxhub-systems-helper.conf", crate::elevate::DIR]
        .iter()
        .any(|p| Path::new(p).exists())
        || crate::elevate::policy_path().exists();
    if status()["state"] == "missing" && !left {
        return Ok(());
    }
    as_root("remove", &[], password.as_bytes(), json!({}))
        .map(|_| ())
        .map_err(|(_, e)| e)
}

#[cfg(unix)]
fn own_uid() -> String {
    // SAFETY: getuid cannot fail.
    unsafe { libc::getuid() }.to_string()
}

/// Runs a task of Systems as root after its password dialog. Returns what
/// it printed; on failure also that, with the error (`cancelled` when the
/// dialog was closed).
#[cfg(unix)]
fn as_root(
    task: &str,
    args: &[&str],
    input: &[u8],
    detail: Value,
) -> Result<String, (String, String)> {
    // Building a driver takes minutes; the dialog may wait as long.
    crate::elevate::run(task, args, input, 4 * 3600, detail, |_| {})
        .map_err(|e| (String::new(), e))?
        .result()
}

#[cfg(all(test, unix))]
mod tests {
    use super::rules::*;

    fn rule(key: &str, mode: Net, tcp: &[u16]) -> Rule {
        Rule {
            key: key.into(),
            mode,
            tcp: tcp.into(),
            udp: vec![],
        }
    }

    #[test]
    fn the_table_is_replaced_as_a_whole_and_covers_open_connections() {
        let rules = [
            rule("my-app", Net::Block, &[4000, 4001]),
            rule("b", Net::Lan, &[]),
            rule("c", Net::Count, &[1]),
        ];
        let t = table(1000, &rules.iter().collect::<Vec<_>>());
        let name = "table inet tuxhub_systems_1000";
        assert!(
            t.starts_with(&format!("{name}\ndelete {name}\n{name} {{\n")),
            "{t}"
        );
        let scope =
            "user.slice/user-1000.slice/user@1000.service/app.slice/tuxhub-prog-my-app.scope";
        assert!(t.contains(&format!(
            "oifname != \"lo\" socket cgroupv2 level 5 \"{scope}\" reject"
        )));
        assert!(t.contains("meta skuid 1000 tcp sport { 4000, 4001 } reject"));
        assert!(t.contains("ip daddr != { 10.0.0.0/8") && t.contains("ip6 daddr != { fe80::/10"));
        assert!(!t.contains("sport { 1 }") && t.contains("counter name \"out_1000_c\""));
        assert!(!table(1, &[]).contains("chain"));
    }

    #[test]
    fn requests_are_a_fixed_list() {
        for ok in [
            r#"{"command":"status"}"#,
            r#"{"command":"net.apply","rules":[{"key":"a","mode":"block"}]}"#,
        ] {
            assert!(serde_json::from_str::<Request>(ok).is_ok(), "{ok}");
        }
        for bad in [
            r#"{"command":"run","path":"/x"}"#,
            r#"{"command":"net.apply","rules":[{"key":"a","mode":"block","path":"x"}]}"#,
            r#"{"command":"net.apply","rules":[{"key":"a","mode":"open"}]}"#,
        ] {
            assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
        }
        assert!(valid_key("my-app") && !valid_key("a\"b") && !valid_key("../x") && !valid_key(""));
    }

    // Spec §6: the fan unit gives back after every end and may write /sys,
    // but has no capabilities and no network.
    #[test]
    fn the_fan_unit_is_locked_down_and_gives_back() {
        let unit = super::FANS_UNIT;
        for line in [
            "Type=notify",
            "WatchdogSec=5",
            "Restart=always",
            "ExecStopPost=/usr/local/libexec/tuxhub-systems-helper fans-restore",
            "StateDirectory=tuxhub-systems-fans",
            "CapabilityBoundingSet=",
            "PrivateNetwork=yes",
            "RestrictAddressFamilies=AF_UNIX",
            "SystemCallFilter=@system-service",
        ] {
            assert!(unit.lines().any(|l| l == line), "missing {line}");
        }
        // These would make /sys read-only.
        assert!(!unit.contains("ProtectKernelTunables"));
        assert!(!unit.contains("PrivateDevices"));
        let setup = super::setup_script();
        assert!(setup.contains(&format!("<<'UNIT'\n{unit}UNIT\n")));
        assert!(setup.contains(&format!("<<'UNIT'\n{}UNIT\n", super::UNIT)));
        for placeholder in ["@UNIT@", "@FANS_UNIT@", "@ROOT@", "@HELPER@"] {
            assert!(!setup.contains(placeholder), "{placeholder} is filled");
        }
        assert!(super::REMOVE_HELPER.contains("disable --now tuxhub-systems-fans.service"));
        // Uninstalling takes the programs and the policy of the dialogs too.
        assert!(super::REMOVE_HELPER.contains(&format!("rm -rf {}\n", crate::elevate::DIR)));
        assert!(
            super::REMOVE_HELPER.contains(&crate::elevate::policy_path().display().to_string())
        );
    }

    #[test]
    fn root_installs_only_the_helper_of_this_version() {
        let dir = std::env::temp_dir().join(format!("tuxhub-helper-sum-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("helper");
        std::fs::write(&file, "helper").unwrap();
        let sum = super::sha256(&file).unwrap();
        // The start of the script, up to where the program is in place.
        let script = super::setup_script_for(&sum)
            .replace("/usr/local/libexec", &dir.join("libexec").to_string_lossy());
        let (head, _) = script.split_once("cat > ").unwrap();
        let run = |input: &str| {
            let mut child = std::process::Command::new("sh")
                .args(["-c", head, "sh", "1000", "6"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            std::io::Write::write_all(&mut child.stdin.take().unwrap(), input.as_bytes()).unwrap();
            child.wait_with_output().unwrap().status.success()
        };
        let installed = dir.join("libexec/tuxhub-systems-helper");
        assert!(!run("hacker"));
        assert!(!installed.exists());
        assert_eq!(std::fs::read_dir(dir.join("libexec")).unwrap().count(), 0);
        assert!(run("helper"));
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), "helper");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn files_without_a_rule_are_named_and_the_first_stay() {
        let mut f = Files::default();
        f.add(r"C:\game\game.exe");
        f.add(r"C:\game\game.exe");
        assert!(f.list.len() == 1 && f.uncovered.is_none());
        f.add(r"\\server\share\part.exe");
        assert_eq!(f.uncovered.as_deref(), Some(r"\\server\share\part.exe"));
        let mut f = Files::default();
        for i in 0..=rules::MAX_FILES {
            f.add(&format!(r"C:\game\{i}.exe"));
        }
        assert_eq!(f.list.len(), rules::MAX_FILES);
        assert_eq!(f.list[0], r"C:\game\0.exe");
        assert_eq!(f.uncovered.as_deref(), Some(r"C:\game\50.exe"));
    }
}
