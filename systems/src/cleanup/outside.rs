//! What other programs manage: containers, Flatpak, Steam games and data of
//! the system. Systems never deletes their folders itself but asks them to.

use super::rules;
#[cfg(unix)]
use super::scan::Cat;
use super::scan::{Item, Kind, unit};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Runs a program without a terminal and returns its output. English
/// output; a question is answered with no.
pub(crate) fn run(program: &str, args: &[&str], seconds: u64) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let _ = child.stdin.take().expect("piped").write_all(b"n\n");
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stdout.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let end = Instant::now() + Duration::from_secs(seconds);
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return reader.join().map_err(|_| "failed".into()),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timeout".into());
            }
            _ => return Err("failed".into()),
        }
    }
}

/// Games of the Steam libraries that were found.
pub fn steam(libraries: &[PathBuf]) -> Vec<Item> {
    let mut out = Vec::new();
    for dir in libraries {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            if !file.starts_with("appmanifest_") || !file.ends_with(".acf") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path()) else {
                continue;
            };
            let number = |k| rules::acf(&text, k).and_then(|v| v.parse::<u64>().ok());
            let (Some(id), Some(name)) = (number("appid"), rules::acf(&text, "name")) else {
                continue;
            };
            if rules::is_steam_tool(&name) {
                continue;
            }
            let mut item = unit("apps", name, "steam", Kind::Steam(id));
            item.size = number("SizeOnDisk");
            item.used = number("LastPlayed")
                .filter(|s| *s > 0)
                .and_then(|s| i64::try_from(s.checked_mul(1000)?).ok());
            out.push(item);
        }
    }
    out
}

/// The image storage of Podman, when it is installed.
#[cfg(unix)]
pub fn podman_storage() -> Option<PathBuf> {
    let root = run("podman", &["info", "--format", "{{.Store.GraphRoot}}"], 20).ok()?;
    std::fs::canonicalize(root.trim()).ok()
}

/// Images without a container, and what all images use.
#[cfg(unix)]
pub fn podman() -> Option<(Option<Item>, u64)> {
    let text = run("podman", &["system", "df", "--format", "json"], 60).ok()?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&text).ok()?;
    let images = list.iter().find(|v| v["Type"] == "Images")?;
    let total = list.iter().filter_map(|v| v["RawSize"].as_u64()).sum();
    Some((
        container_item("Podman", "podman", images["RawReclaimable"].as_u64()),
        total,
    ))
}

#[cfg(unix)]
fn container_item(name: &str, engine: &'static str, size: Option<u64>) -> Option<Item> {
    let mut item = unit(
        "containers",
        name.into(),
        "containers",
        Kind::Containers(engine),
    );
    item.size = size.filter(|s| *s > 0);
    item.cat = Some(Cat::Containers);
    item.size.is_some().then_some(item)
}

/// The socket of a Docker that runs without root.
#[cfg(unix)]
fn docker_host() -> Option<String> {
    let socket = crate::paths::runtime_dir().ok()?.join("docker.sock");
    socket
        .exists()
        .then(|| format!("unix://{}", socket.display()))
}

#[cfg(unix)]
pub fn docker() -> Option<Item> {
    let host = docker_host()?;
    let format = "{{.Type}}\t{{.Reclaimable}}";
    let text = run(
        "docker",
        &["-H", &host, "system", "df", "--format", format],
        60,
    )
    .ok()?;
    let size = text.lines().find_map(|l| l.strip_prefix("Images\t"))?;
    container_item(
        "Docker",
        "docker",
        rules::parse_size(size.split(" (").next()?),
    )
}

/// Deletes images that no container uses, stopped ones included. Containers
/// and volumes stay.
pub fn prune(engine: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        let host = docker_host();
        let mut args = Vec::new();
        if engine == "docker" {
            args.extend(["-H", host.as_deref().ok_or("failed")?]);
        }
        args.extend(["image", "prune", "--all", "--force"]);
        run(engine, &args, 1800).map(drop)
    }
    #[cfg(windows)]
    Err(format!("{engine} is not supported"))
}

/// Installed Flatpak apps and runtimes nothing needs.
#[cfg(unix)]
pub fn flatpak() -> Vec<Item> {
    let mut out = Vec::new();
    let columns = "--columns=application,name,size,installation";
    for line in run("flatpak", &["list", "--app", columns], 30)
        .unwrap_or_default()
        .lines()
    {
        let f: Vec<&str> = line.split('\t').collect();
        let [id, name, size, installation] = f[..] else {
            continue;
        };
        if !valid_flatpak(id) || !matches!(installation, "system" | "user") {
            continue;
        }
        let kind = Kind::Flatpak {
            id: id.into(),
            user: installation == "user",
        };
        let mut item = unit("apps", name.into(), "flatpak", kind);
        item.size = rules::parse_size(size);
        item.block = vec![id.into()];
        out.push(item);
    }
    // Without a terminal Flatpak answers its question itself with no.
    let text = run("flatpak", &["uninstall", "--unused"], 60).unwrap_or_default();
    let unused = parse_unused(&text);
    if !unused.is_empty() {
        let sizes = run(
            "flatpak",
            &["list", "--columns=application,branch,size"],
            30,
        );
        let size = sizes
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut f = l.split('\t');
                let key = (f.next()?.to_string(), f.next()?.to_string());
                unused
                    .contains(&key)
                    .then(|| f.next().and_then(rules::parse_size))?
            })
            .sum();
        let mut item = unit("runtimes", "Flatpak".into(), "runtimes", Kind::Runtimes);
        item.size = Some(size);
        item.cat = Some(Cat::System);
        out.push(item);
    }
    out
}

/// Lines like ` 1.  org.gnome.Platform  45  r` as id and branch.
#[cfg(unix)]
fn parse_unused(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            f.next()?.strip_suffix('.')?.parse::<u32>().ok()?;
            let id = f.find(|x| valid_flatpak(x))?;
            Some((id.to_string(), f.next()?.to_string()))
        })
        .collect()
}

#[cfg(unix)]
fn valid_flatpak(id: &str) -> bool {
    id.contains('.')
        && id.starts_with(|c: char| c.is_ascii_alphabetic())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

pub fn remove_runtimes() -> Result<(), String> {
    run(
        "flatpak",
        &["uninstall", "--unused", "-y", "--noninteractive"],
        1800,
    )
    .map(drop)
}

/// Removes an app; its settings and data in `~/.var/app` stay.
pub fn remove_flatpak(id: &str, user: bool) -> Result<(), String> {
    let place = if user { "--user" } else { "--system" };
    run(
        "flatpak",
        &["uninstall", "-y", "--noninteractive", place, id],
        1800,
    )
    .map(drop)
}

// ------------------------------------------------------- Data of the system

/// An update that installs itself at the next start needs its packages.
#[cfg(unix)]
pub(crate) fn update_waits() -> bool {
    ["/system-update", "/var/lib/PackageKit/prepared-update"]
        .iter()
        .any(|p| std::fs::symlink_metadata(p).is_ok())
}

/// Size of the files below `dir` with one of the endings.
#[cfg(unix)]
fn sum(dir: &Path, endings: &[&str]) -> u64 {
    let mut total = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            total += sum(&e.path(), endings);
        } else if m.is_file()
            && endings
                .iter()
                .any(|x| e.file_name().to_string_lossy().ends_with(x))
        {
            total += super::fs::allocated(&m);
        }
    }
    total
}

#[cfg(unix)]
const KEEP_JOURNAL: u64 = 500_000_000;

#[cfg(unix)]
pub fn system() -> Vec<Item> {
    if !Path::new("/usr/bin/pkexec").exists() {
        return Vec::new();
    }
    let packages: u64 = [
        ("/var/cache/PackageKit", ".rpm"),
        ("/var/cache/libdnf5", ".rpm"),
        ("/var/cache/dnf", ".rpm"),
        ("/var/cache/apt/archives", ".deb"),
    ]
    .iter()
    .map(|(dir, end)| sum(Path::new(dir), &[end]))
    .sum();
    let journal = sum(Path::new("/var/log/journal"), &[".journal", ".journal~"]);
    let snaps = if Path::new("/usr/bin/snap").exists() {
        let list = run("snap", &["list", "--all"], 20).unwrap_or_default();
        old_snaps(&list)
            .iter()
            .filter_map(|(name, rev)| {
                std::fs::metadata(format!("/var/lib/snapd/snaps/{name}_{rev}.snap")).ok()
            })
            .map(|m| m.len())
            .sum()
    } else {
        0
    };
    [
        ("packages", packages),
        ("journal", journal.saturating_sub(KEEP_JOURNAL)),
        ("snaps", snaps),
    ]
    .into_iter()
    .filter(|(_, size)| *size >= 10 << 20)
    .map(|(action, size)| {
        let hint = if action == "packages" {
            "downloads"
        } else {
            action
        };
        let mut item = unit("system", action.into(), hint, Kind::System(action));
        item.size = Some(size);
        if action == "packages" && update_waits() {
            item.block = vec!["system-update".into()];
        }
        item
    })
    .collect()
}

/// Name and revision of snaps that a newer version replaced.
#[cfg(unix)]
fn old_snaps(list: &str) -> Vec<(String, String)> {
    list.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let off = f.last()?.split(',').any(|n| n == "disabled");
            (off && f.len() >= 6).then(|| (f[0].to_string(), f[2].to_string()))
        })
        .collect()
}

#[cfg(windows)]
pub fn system() -> Vec<Item> {
    vec![unit(
        "system",
        "components".into(),
        "components",
        Kind::System("components"),
    )]
}

/// What "Optimize" removes with a password, with sizes.
#[cfg(unix)]
pub(crate) fn system_sizes() -> Vec<(&'static str, u64)> {
    let mut out: Vec<(&'static str, u64)> = (system().into_iter())
        .filter_map(|i| match i.kind {
            Kind::System(action) => Some((action, i.size?)),
            _ => None,
        })
        .collect();
    let dumps = std::fs::read_dir("/var/lib/systemd/coredump");
    let sizes = (dumps.into_iter().flatten().flatten()).filter_map(|e| e.metadata().ok());
    out.push(("coredumps", sizes.map(|m| m.len()).sum()));
    out
}

/// The commands run as root: fixed texts without any input.
#[cfg(unix)]
pub(crate) fn script(action: &str) -> Option<&'static str> {
    Some(match action {
        "packages" => {
            "if [ ! -e /system-update ] && [ ! -L /system-update ] && [ ! -e /var/lib/PackageKit/prepared-update ]; then
  if [ -d /var/cache/PackageKit ]; then /usr/bin/find /var/cache/PackageKit -xdev -type f -name '*.rpm' -delete || exit 1; fi
  if [ -x /usr/bin/dnf ]; then /usr/bin/dnf -q clean packages || exit 1; fi
  if [ -x /usr/bin/apt-get ]; then /usr/bin/apt-get clean || exit 1; fi
else
  exit 1
fi
"
        }
        "journal" => "/usr/bin/journalctl --quiet --vacuum-size=500M\n",
        "snaps" => {
            "LC_ALL=C /usr/bin/snap list --all | while read -r name version rev tracking publisher notes; do
  case \",$notes,\" in *,disabled,*) /usr/bin/snap remove \"$name\" --revision=\"$rev\" </dev/null;; esac
done
"
        }
        _ => return None,
    })
}

/// Exit code of the program when every action worked; each failed one adds
/// its bit. Far from the codes of pkexec (126, 127) and the shell.
#[cfg(unix)]
const DONE: i32 = 32;

/// The program of the cleanup: runs the actions named as arguments.
#[cfg(unix)]
pub(crate) fn program() -> String {
    let cases: String = ["packages", "journal", "snaps"]
        .iter()
        .map(|a| format!("    {a}) (\n{}) ;;\n", script(a).expect("a known action")))
        .collect();
    format!(
        "code={DONE}\nn=0\nfor action in \"$@\"; do\n  case $action in\n{cases}  esac || code=$((code + (1 << n)))\n  n=$((n + 1))\ndone\nexit $code\n"
    )
}

/// Cleans up data of the system. Asks for the password once. Returns the
/// actions that did not work, or `cancelled` when the dialog was closed.
#[cfg(unix)]
pub fn clean_system<'a>(actions: &[&'a str]) -> Result<Vec<&'a str>, String> {
    let actions: Vec<&'a str> = (actions.iter().copied())
        .filter(|a| script(a).is_some())
        .collect();
    if actions.is_empty() {
        return Ok(Vec::new());
    }
    let detail = serde_json::json!({ "actions": actions });
    let out = crate::elevate::run("cleanup", &actions, b"", 3600, detail, |_| {})?;
    if out.cancelled() {
        return Err(crate::elevate::CANCELLED.into());
    }
    failed_of(&actions, out.code)
}

/// The actions whose bit is set in the exit code of the program.
#[cfg(unix)]
fn failed_of<'a>(actions: &[&'a str], code: Option<i32>) -> Result<Vec<&'a str>, String> {
    match code {
        Some(code) if (DONE..DONE + 8).contains(&code) => Ok(actions
            .iter()
            .enumerate()
            .filter(|(n, _)| (code - DONE) & (1 << n) != 0)
            .map(|(_, a)| *a)
            .collect()),
        _ => Err("failed".into()),
    }
}

#[cfg(windows)]
pub fn clean_system<'a>(actions: &[&'a str]) -> Result<Vec<&'a str>, String> {
    if !actions.contains(&"components") {
        return Ok(Vec::new());
    }
    let dism = system_folder().ok_or("failed")?.join("Dism.exe");
    crate::elevate::run_windows(
        "cleanup",
        serde_json::json!({ "actions": ["components"] }),
        &dism,
        "/Online /Cleanup-Image /StartComponentCleanup /Quiet /NoRestart",
        3600,
    )
    .map(|()| Vec::new())
}

/// From Windows itself, not from the environment.
#[cfg(windows)]
fn system_folder() -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: the length matches the buffer.
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), 260)
    };
    (1..260)
        .contains(&n)
        .then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
}

/// Size of the recycle bin of a drive.
#[cfg(windows)]
pub fn recycle_bin(mount: &Path) -> Option<Item> {
    use windows_sys::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
    let root = wide(mount);
    // SAFETY: the structure has its size, the path is NUL-terminated.
    let size = unsafe {
        let mut i: SHQUERYRBINFO = std::mem::zeroed();
        i.cbSize = size_of::<SHQUERYRBINFO>() as u32;
        if SHQueryRecycleBinW(root.as_ptr(), &mut i) != 0 {
            return None;
        }
        u64::try_from(i.i64Size).ok().filter(|s| *s > 0)?
    };
    let mut item = unit("trash", "Trash".into(), "trash", Kind::RecycleBin);
    item.size = Some(size);
    Some(item)
}

#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

pub fn empty_recycle_bin(mount: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::SHEmptyRecycleBinW;
        // 7: no question, no progress window, no sound.
        // SAFETY: the path is NUL-terminated.
        let r = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), wide(mount).as_ptr(), 7) };
        if r != 0 {
            return Err("failed".into());
        }
        Ok(())
    }
    #[cfg(unix)]
    Err(format!("no recycle bin on {}", mount.display()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reads_the_lists_of_flatpak_and_snap() {
        let text = "\nThese runtimes are pinned:\n  runtime/org.x.Y/x86_64/1\n\n        ID      Branch  Op\n 1.     org.gnome.Platform      45      r\n 2.     [|] org.kde.Platform   6.6     r\n\nProceed with these changes? [Y/n]: n\n";
        let id = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            parse_unused(text),
            [
                id("org.gnome.Platform", "45"),
                id("org.kde.Platform", "6.6")
            ]
        );
        assert!(parse_unused("Nothing unused to uninstall\n").is_empty());
        assert!(!valid_flatpak("--all") && !valid_flatpak("a.b;c"));
        let snaps = "Name Version Rev Tracking Publisher Notes\nbare 1.0 5 latest/stable canonical** base\ncode 66 282 latest/stable vscode** disabled,classic\n";
        assert_eq!(old_snaps(snaps), [id("code", "282")]);
    }

    #[test]
    fn root_commands_are_a_fixed_list() {
        let ok = Command::new("sh").args(["-n", "-c", &program()]).status();
        assert!(ok.unwrap().success());
        for a in ["packages", "journal", "snaps"] {
            assert!(program().contains(script(a).unwrap()), "{a}");
        }
        assert_eq!(script("packages; rm -rf /"), None);
        assert_eq!(clean_system(&["other"]), Ok(Vec::new()));
    }

    #[test]
    fn each_failed_action_sets_its_bit() {
        // The program with stand-ins for the actions: `journal` fails.
        let text = program()
            .replace(script("packages").unwrap(), "true\n")
            .replace(script("journal").unwrap(), "false\n")
            .replace(script("snaps").unwrap(), "true\n");
        let code = |args: &[&str]| {
            Command::new("sh")
                .args(["-c", &text, "sh"])
                .args(args)
                .status()
                .unwrap()
                .code()
        };
        let all = ["packages", "journal", "snaps"];
        assert_eq!(failed_of(&all, code(&all)), Ok(vec!["journal"]));
        assert_eq!(failed_of(&["snaps"], code(&["snaps"])), Ok(vec![]));
        assert_eq!(
            failed_of(&["journal", "packages"], code(&["journal", "packages"])),
            Ok(vec!["journal"])
        );
        assert_eq!(failed_of(&all, Some(1)), Err("failed".into()));
    }

    #[test]
    fn a_program_that_hangs_is_ended() {
        assert_eq!(run("sleep", &["20"], 1), Err("timeout".into()));
    }
}
