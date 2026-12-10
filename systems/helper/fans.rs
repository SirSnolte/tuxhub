//! `tuxhub-systems-helper fans`: the fan service. It runs as root in its own
//! unit (`tuxhub-systems-fans.service`), controls the fans 4 times a second
//! and answers the users from `/etc/tuxhub-systems-helper.conf` on its socket,
//! one JSON request per line. `fans-restore` gives every fan back; systemd
//! runs it after every end of the service, also after a crash.

use crate::base::backend::System;
use crate::base::root::{MAX_REQUEST, Request, Root, restore_all};
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SOCKET: &str = "/run/tuxhub-systems-fans/socket";
const STATE: &str = "/var/lib/tuxhub-systems-fans";
const USERS: &str = "/etc/tuxhub-systems-helper.conf";
const TICK: Duration = Duration::from_millis(250);

static STOP: AtomicBool = AtomicBool::new(false);

struct Paths {
    sys: PathBuf,
    state: PathBuf,
    socket: PathBuf,
    users: PathBuf,
}

/// Fixed paths. Debug builds (tests) may move them with environment
/// variables; release builds cannot.
fn paths() -> Paths {
    let fixed = |default: &str, _var: &str| {
        #[cfg(debug_assertions)]
        if let Some(v) = std::env::var_os(_var) {
            return PathBuf::from(v);
        }
        PathBuf::from(default)
    };
    Paths {
        sys: fixed("/sys", "TUXHUB_SYSTEMS_SYS_ROOT"),
        state: fixed(STATE, "TUXHUB_SYSTEMS_FANS_STATE"),
        socket: fixed(SOCKET, "TUXHUB_SYSTEMS_FANS_SOCKET"),
        users: fixed(USERS, "TUXHUB_SYSTEMS_FANS_USERS"),
    }
}

/// Tells systemd how it goes (`Type=notify`, `WatchdogSec`), without a crate.
fn notify(message: &str) {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let Ok(socket) = UnixDatagram::unbound() else {
        return;
    };
    let bytes = path.as_encoded_bytes();
    let _ = match bytes.strip_prefix(b"@") {
        Some(name) => {
            use std::os::linux::net::SocketAddrExt;
            std::os::unix::net::SocketAddr::from_abstract_name(name)
                .and_then(|addr| socket.send_to_addr(message.as_bytes(), &addr))
        }
        None => socket.send_to(message.as_bytes(), &path),
    };
}

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// Reads until a point in time.
struct Within<'a>(&'a UnixStream, Instant);

impl Read for Within<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.0.set_read_timeout(Some(left))?;
        self.0.read(buf)
    }
}

/// User id of the other side, from the kernel.
fn peer(stream: &UnixStream) -> Option<u32> {
    let mut c = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the structure and its length are valid for the call.
    let r = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut c).cast(),
            &mut len,
        )
    };
    (r == 0).then_some(c.uid)
}

fn allowed(users: &std::path::Path, uid: u32) -> bool {
    std::fs::read_to_string(users).is_ok_and(|t| t.lines().any(|l| l.trim().parse() == Ok(uid)))
}

/// One request: the whole line within a second, at most 256 KiB.
fn handle(
    stream: &UnixStream,
    users: &std::path::Path,
    root: &Mutex<Root<System>>,
) -> Result<Value, String> {
    peer(stream)
        .filter(|u| allowed(users, *u))
        .ok_or("not allowed")?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let mut line = String::new();
    BufReader::new(
        Within(stream, Instant::now() + Duration::from_secs(1)).take(MAX_REQUEST as u64 + 1),
    )
    .read_line(&mut line)
    .map_err(|e| e.to_string())?;
    if line.len() > MAX_REQUEST {
        return Err("request too large".into());
    }
    let request: Request =
        serde_json::from_str(&line).map_err(|e| format!("invalid request: {e}"))?;
    let mut root = root.lock().unwrap_or_else(|e| e.into_inner());
    root.request(request)
}

pub fn run() -> io::Result<()> {
    let p = paths();
    // SAFETY: the handler only stores into an atomic.
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
    }
    std::fs::create_dir_all(&p.state)?;
    let root = Arc::new(Mutex::new(Root::new(System::new(&p.sys), &p.state)));
    let start = Instant::now();
    root.lock().unwrap_or_else(|e| e.into_inner()).tick(0.0);

    let _ = std::fs::remove_file(&p.socket);
    let listener = UnixListener::bind(&p.socket)?;
    // Everyone may connect; each request is checked by its user id.
    std::fs::set_permissions(&p.socket, std::fs::Permissions::from_mode(0o666))?;
    {
        let root = Arc::clone(&root);
        let users = p.users.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let answer = match handle(&stream, &users, &root) {
                    Ok(v) => json!({ "result": v }),
                    Err(e) => json!({ "error": e }),
                };
                let _ = (&stream).write_all(format!("{answer}\n").as_bytes());
            }
        });
    }
    notify("READY=1");
    eprintln!("fan control started");

    let mut next = Instant::now();
    while !STOP.load(Ordering::SeqCst) {
        next += TICK;
        {
            let mut r = root.lock().unwrap_or_else(|e| e.into_inner());
            r.tick(start.elapsed().as_secs_f64());
        }
        notify("WATCHDOG=1");
        // A slow tick does not make the next ones come in a rush.
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    notify("STOPPING=1");
    root.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
    let _ = std::fs::remove_file(&p.socket);
    eprintln!("fan control stopped, fans given back");
    Ok(())
}

/// Gives every fan back (`ExecStopPost`).
pub fn restore() -> io::Result<()> {
    let p = paths();
    let report = restore_all(&mut System::new(&p.sys), &p.state);
    for line in &report {
        eprintln!("{line}");
    }
    if report.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other("not every fan could be given back"))
    }
}
