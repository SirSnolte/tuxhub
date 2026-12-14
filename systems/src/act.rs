//! Files of automations: copying dropped files into
//! `scripts/<automation-id>/` and running them as the current user, always
//! with an argument list and never through a shell string.

use crate::backup::{MAX_SCRIPT_BYTES, valid_file_name};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The end of the output that is kept.
const MAX_OUTPUT: usize = 64 * 1024;

/// Copies a dropped file to `folder`. Errors are codes; a name that is
/// taken gets the suffix `-2`.
pub fn add_file(folder: &Path, source: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(source).map_err(|_| "files.not-a-file")?;
    if meta.is_dir() {
        return Err("files.is-dir".into());
    }
    if !meta.is_file() || !source.is_absolute() {
        return Err("files.not-a-file".into());
    }
    if meta.len() > MAX_SCRIPT_BYTES {
        return Err("files.too-large".into());
    }
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| valid_file_name(n) && n.len() <= 200)
        .ok_or("files.bad-name")?;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s, format!(".{e}")),
        None => (name, String::new()),
    };
    let copy = || -> io::Result<String> {
        std::fs::create_dir_all(folder)?;
        let mut target = name.to_string();
        let mut n = 2;
        while folder.join(&target).exists() {
            target = format!("{stem}-{n}{ext}");
            n += 1;
        }
        std::fs::copy(source, folder.join(&target))?;
        Ok(target)
    };
    copy().map_err(|e| format!("files.copy-failed: {e}"))
}

/// Stores file content sent by the interface (base64), like a dropped file.
pub fn add_data(folder: &Path, name: &str, data: &str) -> Result<String, String> {
    let data = decode_base64(data).ok_or("files.not-a-file")?;
    if !valid_file_name(name) {
        return Err("files.bad-name".into());
    }
    let dir =
        std::env::temp_dir().join(format!("tuxhub-systems-{}-{:p}", std::process::id(), &data));
    let store = || -> io::Result<()> {
        crate::platform::create_private_dir(&dir)?;
        std::fs::write(dir.join(name), &data)
    };
    let result = store()
        .map_err(|e| format!("files.copy-failed: {e}"))
        .and_then(|()| add_file(folder, &dir.join(name)));
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let (mut out, mut bits, mut n) = (Vec::with_capacity(text.len() * 3 / 4), 0u32, 0);
    for b in text.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6 | u32::from(v)) & 0xFF_FFFF;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

/// The command that runs a file, by its ending or its first bytes. Files
/// made for the other system are refused; unknown ones open in their app.
fn command(path: &Path) -> Result<Command, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let with = |program: &str, args: &[&str]| {
        let mut c = Command::new(program);
        c.args(args).arg(path);
        c
    };
    let python = if cfg!(windows) { "python" } else { "python3" };
    Ok(match (ext.as_str(), cfg!(windows)) {
        ("py", _) => with(python, &[]),
        ("sh", false) => with("bash", &[]),
        ("ps1", true) => with(
            "powershell",
            &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"],
        ),
        // The standard library quotes the arguments of batch files safely.
        ("bat" | "cmd" | "exe", true) => Command::new(path),
        ("sh", true) | ("ps1" | "bat" | "cmd" | "exe", false) => {
            return Err("files.other-system".into());
        }
        (_, true) => with("explorer", &[]),
        (_, false) if make_executable(path) => Command::new(path),
        (_, false) => with("xdg-open", &[]),
    })
}

/// Whether the file is a program or a script with an interpreter line;
/// gives it the right to run, which dropped files often lack.
#[cfg(unix)]
fn make_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mut head = [0u8; 4];
    let read = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    (head[..read].starts_with(b"#!") || &head == b"\x7fELF")
        && std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).is_ok()
}

#[cfg(windows)]
fn make_executable(_path: &Path) -> bool {
    false
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// Exit code; `None` when a signal ended it.
    pub code: Option<i32>,
    pub output: String,
    /// `timeout` or `cancelled` when it was stopped.
    pub stopped: Option<&'static str>,
}

/// Runs a file and waits for it, at most `timeout` or until `cancel`.
pub fn run_file(
    path: &Path,
    env: &[(&str, String)],
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Outcome, String> {
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Err("files.missing".into());
    }
    let mut cmd = command(path)?;
    cmd.envs(env.iter().map(|(k, v)| (*k, v)))
        .current_dir(
            crate::paths::home()
                .ok()
                .filter(|h| h.is_dir())
                .unwrap_or_else(std::env::temp_dir),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("files.start-failed: {e}"))?;
    let output = Arc::new(Mutex::new(Vec::new()));
    let readers = [
        child.stdout.take().map(|s| collect(s, output.clone())),
        child.stderr.take().map(|s| collect(s, output.clone())),
    ];
    let end = Instant::now() + timeout;
    let mut stopped = None;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if stopped.is_none() {
            stopped = if cancel.load(Ordering::Relaxed) {
                Some("cancelled")
            } else if Instant::now() >= end {
                Some("timeout")
            } else {
                None
            };
            if stopped.is_some() {
                kill_group(child.id());
                let _ = child.kill();
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // A program left in the background may keep the pipes open: do not
    // wait for it.
    let end = Instant::now() + Duration::from_millis(300);
    while readers.iter().flatten().any(|r| !r.is_finished()) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = String::from_utf8_lossy(&output.lock().unwrap()).into_owned();
    Ok(Outcome {
        code: status.code(),
        output,
        stopped,
    })
}

fn collect(
    mut from: impl Read + Send + 'static,
    to: Arc<Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n @ 1..) = from.read(&mut buf) {
            let mut out = to.lock().unwrap();
            out.extend_from_slice(&buf[..n]);
            let extra = out.len().saturating_sub(MAX_OUTPUT);
            out.drain(..extra);
        }
    })
}

/// Ends a script together with what it started.
#[cfg(unix)]
fn kill_group(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        // SAFETY: kill has no memory effects; the script leads its group.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
}

#[cfg(windows)]
fn kill_group(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Folder of an automation's files.
pub fn folder(config: &Path, automation: &str) -> PathBuf {
    crate::config::scripts_dir(config).join(automation)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tuxhub-systems-act-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(path: &Path, ms: u64) -> Result<Outcome, String> {
        run_file(
            path,
            &[("TUXHUB_SYSTEMS_EVENT", "test".into())],
            Duration::from_millis(ms),
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn content_from_the_interface_is_stored_like_a_dropped_file() {
        let dir = temp("data");
        for text in ["", "f", "fo", "foo", "foobar\u{fc}\n"] {
            let data = crate::collect::apps::base64(text.as_bytes());
            assert_eq!(decode_base64(&data).unwrap(), text.as_bytes());
        }
        assert_eq!(add_data(&dir, "a.sh", "ZWNobyBoaQ==").unwrap(), "a.sh");
        assert_eq!(
            std::fs::read_to_string(dir.join("a.sh")).unwrap(),
            "echo hi"
        );
        assert_eq!(add_data(&dir, "../a.sh", "").unwrap_err(), "files.bad-name");
        assert_eq!(
            add_data(&dir, "a.sh", "%%").unwrap_err(),
            "files.not-a-file"
        );
    }

    /// Edge case 7.
    #[test]
    fn dropped_files_are_copied_or_refused_with_a_code() {
        let dir = temp("add");
        let folder = dir.join("scripts/a");
        let src = dir.join("run.sh");
        std::fs::write(&src, "echo hi").unwrap();
        assert_eq!(add_file(&folder, &src).unwrap(), "run.sh");
        assert_eq!(add_file(&folder, &src).unwrap(), "run-2.sh");
        assert_eq!(add_file(&folder, &dir).unwrap_err(), "files.is-dir");
        assert_eq!(
            add_file(&folder, &dir.join("none")).unwrap_err(),
            "files.not-a-file"
        );
        let link = dir.join("link.sh");
        std::os::unix::fs::symlink(&src, &link).unwrap();
        assert_eq!(add_file(&folder, &link).unwrap_err(), "files.not-a-file");
        let big = dir.join("big.bin");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_SCRIPT_BYTES + 1)
            .unwrap();
        assert_eq!(add_file(&folder, &big).unwrap_err(), "files.too-large");
    }

    #[test]
    fn scripts_run_without_the_right_to_run_and_get_their_environment() {
        let dir = temp("run");
        let sh = dir.join("with space; touch x.sh");
        std::fs::write(&sh, "echo $TUXHUB_SYSTEMS_EVENT; echo err >&2; exit 3").unwrap();
        let o = run(&sh, 5000).unwrap();
        assert_eq!((o.code, o.stopped), (Some(3), None));
        assert!(o.output.contains("test") && o.output.contains("err"));
        let plain = dir.join("tool");
        std::fs::write(&plain, "#!/bin/sh\necho plain").unwrap();
        assert_eq!(run(&plain, 5000).unwrap().output, "plain\n");
        let bat = dir.join("x.bat");
        std::fs::write(&bat, "").unwrap();
        assert_eq!(run(&bat, 5000).unwrap_err(), "files.other-system");
        assert_eq!(
            run(&dir.join("gone.sh"), 5000).unwrap_err(),
            "files.missing"
        );
    }

    /// Edge case 9: the time limit also ends what the script started.
    #[test]
    fn the_time_limit_ends_a_script_and_its_children() {
        let dir = temp("limit");
        let sh = dir.join("slow.sh");
        std::fs::write(&sh, "sleep 30 & echo $!; wait").unwrap();
        let start = Instant::now();
        let o = run(&sh, 300).unwrap();
        assert_eq!(o.stopped, Some("timeout"));
        assert!(start.elapsed() < Duration::from_secs(3));
        let child = o.output.trim();
        let gone = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            std::fs::read_to_string(format!("/proc/{child}/stat"))
                .map_or(true, |s| s.contains(") Z "))
        });
        assert!(gone, "sleep {child} still runs");
    }

    #[test]
    fn only_the_end_of_long_output_is_kept_and_background_work_does_not_block() {
        let dir = temp("long");
        let sh = dir.join("long.sh");
        std::fs::write(
            &sh,
            "head -c 200000 /dev/zero | tr '\\0' a; echo end; sleep 3 &",
        )
        .unwrap();
        let start = Instant::now();
        let o = run(&sh, 10_000).unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(o.output.len(), MAX_OUTPUT);
        assert!(o.output.ends_with("end\n"));
    }
}
