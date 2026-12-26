//! `tuxhub-systems-helper fans`: the fan service. It runs as root in its own
//! unit (`tuxhub-systems-fans.service`), controls the fans 4 times a second
//! and answers the users from `/etc/tuxhub-systems-helper.conf` on its socket,
//! one JSON request per line. `fans-restore` gives every fan back; systemd
//! runs it after every end of the service, also after a crash.

use crate::base::backend::System;
use crate::base::root::{MAX_REQUEST, Request, Root, restore_all};
use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SOCKET: &str = "/run/tuxhub-systems-fans/socket";
const STATE: &str = "/var/lib/tuxhub-systems-fans";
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
        users: fixed(crate::serve::USERS, "TUXHUB_SYSTEMS_FANS_USERS"),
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

    let listener = crate::serve::bind(&p.socket)?;
    {
        let root = Arc::clone(&root);
        let users = p.users.clone();
        std::thread::spawn(move || {
            crate::serve::serve(&listener, &users, MAX_REQUEST, |_, line| {
                let request: Request =
                    serde_json::from_str(line).map_err(|e| format!("invalid request: {e}"))?;
                root.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .request(request)
            });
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
