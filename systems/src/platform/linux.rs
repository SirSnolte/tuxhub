//! Linux: Unix socket, `flock`, settings portal.

use crate::paths;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub type Stream = UnixStream;
pub type Listener = UnixListener;

const LOCK_NAME: &str = "tuxhub-systems.lock";

/// Path of the live socket.
pub fn endpoint() -> io::Result<PathBuf> {
    Ok(paths::runtime_dir()?.join("tuxhub/systems.sock"))
}

pub fn connect() -> io::Result<Stream> {
    UnixStream::connect(endpoint()?)
}

/// Listens on the live socket: creates its folder with mode 0700, replaces a
/// socket that nobody listens on, and never removes anything else.
pub fn listen() -> io::Result<Listener> {
    bind(&endpoint()?)
}

pub fn accept(listener: &Listener) -> io::Result<Stream> {
    listener.accept().map(|(s, _)| s)
}

/// Removes the socket when the service ends.
pub fn unlisten() {
    if let Ok(path) = endpoint() {
        let _ = std::fs::remove_file(path);
    }
}

pub(crate) fn bind(path: &Path) -> io::Result<UnixListener> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid socket path"))?;
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} is not a folder",
                dir.display()
            )));
        }
        Err(_) => {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() => {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("{} is in use", path.display()),
                ));
            }
            std::fs::remove_file(path)?;
        }
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} exists and is not a socket; remove it to start the service",
                path.display()
            )));
        }
        Err(_) => {}
    }
    let server = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(server)
}

/// The lock that makes sure only one service runs per user. Released when
/// it is dropped or the process exits.
pub struct InstanceLock(#[allow(dead_code)] std::fs::File);

impl InstanceLock {
    /// `None` if another process holds the lock.
    pub fn try_acquire() -> io::Result<Option<Self>> {
        let dir = paths::runtime_dir()?;
        std::fs::create_dir_all(&dir)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LOCK_NAME))?;
        // SAFETY: the descriptor is valid while `file` lives.
        let ok = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
        Ok(ok.then_some(Self(file)))
    }
}

/// Starts a process in its own session, so it outlives the caller.
pub fn spawn_detached(cmd: &mut Command) -> io::Result<Child> {
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn()
}

/// The local time.
pub fn local_time() -> crate::engine::LocalTime {
    // SAFETY: both structures are plain data, written by the calls.
    let t = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut t);
        t
    };
    crate::engine::LocalTime {
        weekday: t.tm_wday as u8,
        minute: (t.tm_hour * 60 + t.tm_min) as u32,
        day: t.tm_year * 366 + t.tm_yday,
    }
}

/// Asks a process to end (SIGTERM).
pub fn terminate(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        // SAFETY: kill has no memory effects.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
}

/// Ends a process at once.
pub fn kill(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        // SAFETY: kill has no memory effects.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

/// Tells after the end of a process whether it crashed: systemd stored a
/// core dump `core.<name>.<uid>.<boot>.<pid>.<time>` since it was watched.
pub struct ExitWatch(u32, u128);

fn micros() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros())
}

impl ExitWatch {
    pub fn new(pid: u32) -> Self {
        // The time in the name is cut to the second.
        Self(pid, micros().saturating_sub(1_000_000))
    }

    pub fn crashed(&self) -> bool {
        std::fs::read_dir("/var/lib/systemd/coredump")
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let name = e.file_name();
                let mut f = name
                    .to_str()
                    .unwrap_or_default()
                    .rsplit('.')
                    .skip_while(|p| p.parse::<u128>().is_err());
                let time = f.next().and_then(|t| t.parse::<u128>().ok());
                time.is_some_and(|t| t >= self.1) && f.next() == Some(&self.0.to_string())
            })
    }
}

/// Opens an `https://` link in the browser.
pub fn open_url(url: &str) {
    if url.starts_with("https://") {
        open_link(url);
    }
}

/// Opens a link of any kind; only for links Systems builds itself.
pub fn open_link(url: &str) {
    if let Ok(mut child) = Command::new("xdg-open").arg(url).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// Shows a file in the file manager, selected in its folder.
pub fn show_file(path: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for b in path.as_os_str().as_bytes() {
        match b {
            b'/' | b'.' | b'-' | b'_' | b'~' => uri.push(char::from(*b)),
            b if b.is_ascii_alphanumeric() => uri.push(char::from(*b)),
            b => uri.push_str(&format!("%{b:02X}")),
        }
    }
    let folder = path.parent().map(std::path::Path::to_path_buf);
    // The file manager may have to start first.
    std::thread::spawn(move || {
        let shown = zbus::block_on(async {
            let name = "org.freedesktop.FileManager1";
            let conn = zbus::Connection::session().await?;
            conn.call_method(
                Some(name),
                "/org/freedesktop/FileManager1",
                Some(name),
                "ShowItems",
                &(vec![uri], ""),
            )
            .await
        });
        if shown.is_err()
            && let Some(folder) = folder.as_deref().and_then(std::path::Path::to_str)
        {
            open_link(folder);
        }
    });
}

/// Language of the desktop session, "de" or "en".
pub fn desktop_locale() -> &'static str {
    let lang = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .unwrap_or_default();
    super::language_of(&lang)
}

/// Dark or light preference of the desktop, from the settings portal.
pub fn prefers_dark() -> Option<bool> {
    let out = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--timeout",
            "1",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Settings.ReadOne",
            "org.freedesktop.appearance",
            "color-scheme",
        ])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    // The reply looks like "(<uint32 1>,)": 1 is dark, 2 is light, 0 is no preference.
    match text.chars().rfind(char::is_ascii_digit)? {
        '1' => Some(true),
        '2' => Some(false),
        _ => None,
    }
}

/// Whether `dir` is a real folder (no symbolic link) of the current user
/// that nobody else can read.
pub fn check_private_dir(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|m| {
        m.is_dir()
            // SAFETY: getuid cannot fail.
            && m.uid() == unsafe { libc::getuid() }
            && m.mode() & 0o777 == 0o700
    })
}

/// Creates `dir` as a private folder (mode 0700); the parent must exist.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}
