//! Running standalone applications inside tuxhub.
//!
//! Wayland does not allow embedding windows of other applications. tuxhub
//! therefore starts an xpra session per tool (its own X display and D-Bus),
//! runs the application in it and shows it through the xpra HTML5 client.
//! Each session runs its own portal services, so file dialogs open on the
//! virtual display, and a watcher maximizes the main window so it fills the
//! available area. All sessions listen on 127.0.0.1 only and ask for a random
//! password that only the page of tuxhub gets, because every program on this
//! computer can reach that address.

use crate::{Hub, RunState, tools};
use serde::Serialize;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager, Runtime};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, OwnedMutexGuard};

const WATCHER: &str = include_str!("xpra_watch.py");
const PORTALS_CONF: &str = "[preferred]\ndefault=gtk\n";

/// Error of [`start`] when the app already runs outside tuxhub. The app's
/// own D-Bus in the session hides that instance, so it would start twice.
pub const RUNNING_OUTSIDE: &str = "running-outside";

/// Error of [`start`] when tuxhub cannot tell whether an app added from this
/// computer already runs: it would maybe start a second time inside tuxhub.
pub const RUNNING_UNKNOWN: &str = "running-unknown";
/// How long a restart waits for the app to quit, quitting included.
pub const STOP_WAIT: Duration = Duration::from_secs(10);
/// How often a restart asks whether the app has quit.
const STOP_POLL: Duration = Duration::from_millis(250);

/// How long and how often a restart waits for the app to stop.
#[derive(Clone, Copy)]
struct Wait {
    timeout: Duration,
    poll: Duration,
}

struct Session {
    display: u32,
    port: u16,
    password: String,
    /// Marker file with the display number, used for cleanup after a crash.
    marker: PathBuf,
    xpra: Child,
    watcher: Option<Child>,
}

#[derive(Default)]
pub struct Sessions {
    running: Mutex<HashMap<String, Session>>,
    /// Tool id -> lock held while tuxhub starts its session
    starts: std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Sessions {
    /// One start per app at a time: whoever waited finds the session
    /// running, instead of quitting the app a second time.
    async fn start_turn(&self, id: &str) -> OwnedMutexGuard<()> {
        let lock = self
            .starts
            .lock()
            .unwrap()
            .entry(id.to_string())
            .or_default()
            .clone();
        lock.lock_owned().await
    }
}

#[derive(Clone, Serialize)]
pub struct EmbedInfo {
    pub url: String,
}

pub(crate) fn which(cmd: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(cmd))
            .find(|p| p.is_file())
    })
}

/// First existing path; distributions install the portal binaries in different places.
fn first_existing(candidates: &[&str]) -> Option<String> {
    candidates
        .iter()
        .find(|p| Path::new(p).is_file())
        .map(|p| p.to_string())
}

/// Name of the missing dependency for running applications inside tuxhub
/// (`xpra` or `python3`), or `None` when everything is available.
pub fn missing() -> Option<String> {
    ["xpra", "python3"]
        .into_iter()
        .find(|cmd| which(cmd).is_none())
        .map(String::from)
}

fn free_display(taken: &[u32]) -> Option<u32> {
    (110..400).find(|n| {
        !taken.contains(n)
            && !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
            && !Path::new(&format!("/tmp/.X{n}-lock")).exists()
    })
}

fn free_port() -> Result<u16, String> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| e.to_string())
}

/// Whether the current user listens on `127.0.0.1:port`, by the kernel's
/// table (`/proc/net/tcp`). Between the choice of a port and xpra's start
/// another user could take it, and the client would give them the password.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn own_listener(table: &str, port: u16, uid: u32) -> bool {
    let address = format!("0100007F:{port:04X}");
    table.lines().skip(1).any(|line| {
        let mut fields = line.split_ascii_whitespace().skip(1);
        // local address, remote address, state (0A = listening), queues,
        // timer, retransmits, uid
        fields.next() == Some(&address)
            && fields.nth(1) == Some("0A")
            && fields.nth(3).and_then(|u| u.parse().ok()) == Some(uid)
    })
}

/// Whether the session itself answers on `port`.
async fn session_answers(port: u16) -> bool {
    let connected = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok();
    #[cfg(target_os = "linux")]
    if connected {
        use std::os::unix::fs::MetadataExt;
        return std::fs::metadata("/proc/self").is_ok_and(|me| {
            std::fs::read_to_string("/proc/net/tcp").is_ok_and(|t| own_listener(&t, port, me.uid()))
        });
    }
    connected
}

/// A new random password for one session.
fn new_password() -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// A new file only the user can read.
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    // Always a new file, so one with wider permissions is never reused.
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Writes the password file of a session, readable only by the user.
fn write_password(path: &Path, password: &str) -> std::io::Result<()> {
    use std::io::Write;
    private_file(path)?.write_all(password.as_bytes())
}

/// Whether the installed xpra checks which page a connection comes from.
/// Older versions refuse to start with an option they do not know.
async fn checks_origin() -> bool {
    Command::new("xpra")
        .arg("--help")
        .stdin(Stdio::null())
        .output()
        .await
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("--http-origin"))
}

/// Options that decide who may connect to a session and what they may do.
fn access_args(
    port: u16,
    password_file: &Path,
    checks_origin: bool,
) -> Result<Vec<String>, String> {
    let file = password_file.to_string_lossy();
    // xpra splits the options of a socket at commas.
    if file.contains(',') {
        return Err(format!("the folder {file} must not contain a comma"));
    }
    let mut args = vec![
        format!("--bind-tcp=127.0.0.1:{port},auth=file,filename={file}"),
        // Otherwise every client may start any program.
        "--start-new-commands=no".into(),
    ];
    if checks_origin {
        // Without this xpra only accepts pages it served itself.
        let dev = if cfg!(debug_assertions) {
            ",http://localhost:1420"
        } else {
            ""
        };
        args.push(format!("--http-origin=tauri://localhost{dev}"));
    }
    Ok(args)
}

/// Why a session ended before it was ready, from its log.
fn start_error(log: &str, path: &Path) -> String {
    let missing = log
        .lines()
        .filter(|l| l.contains("failed to execute xvfb command"))
        .find_map(|l| l.split("No such file or directory: '").nth(1))
        .and_then(|rest| rest.split('\'').next());
    match missing {
        Some(program) => {
            format!(
                "xpra is set up to use {program} as its display server, but it is not installed"
            )
        }
        None => format!("the session did not start, see {}", path.display()),
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Launch script that runs inside the xpra session.
fn run_script(lc: &tools::LaunchCmd, portal_conf_dir: &Path) -> String {
    let mut s = String::from(
        "#!/bin/sh\n# Generated by tuxhub. Runs inside an xpra session with its own DISPLAY and D-Bus.\n\
         unset WAYLAND_DISPLAY\n\
         export GDK_BACKEND=x11 QT_QPA_PLATFORM=xcb SDL_VIDEODRIVER=x11 WEBKIT_DISABLE_DMABUF_RENDERER=1\n",
    );
    let gtk = first_existing(&[
        "/usr/libexec/xdg-desktop-portal-gtk",
        "/usr/lib/xdg-desktop-portal-gtk",
        "/usr/lib/x86_64-linux-gnu/xdg-desktop-portal-gtk",
    ]);
    let portal = first_existing(&[
        "/usr/libexec/xdg-desktop-portal",
        "/usr/lib/xdg-desktop-portal",
        "/usr/lib/x86_64-linux-gnu/xdg-desktop-portal",
    ]);
    if let (Some(gtk), Some(portal)) = (gtk, portal) {
        s += &format!(
            "{gtk} >/dev/null 2>&1 &\nsleep 0.5\n\
             XDG_CONFIG_DIRS={}:\"${{XDG_CONFIG_DIRS:-/etc/xdg}}\" {portal} --replace >/dev/null 2>&1 &\nsleep 1\n",
            sh_quote(&portal_conf_dir.to_string_lossy())
        );
    }
    if let Some(cwd) = &lc.cwd {
        s += &format!("cd {}\n", sh_quote(&cwd.to_string_lossy()));
    }
    let mut args: Vec<String> = lc.args.clone();
    if lc.flatpak {
        // Force Flatpak applications onto X11, otherwise they open on the Wayland desktop.
        let id = args.pop().unwrap_or_default();
        args.extend(
            [
                "--nosocket=wayland",
                "--socket=x11",
                "--env=GDK_BACKEND=x11",
                "--env=QT_QPA_PLATFORM=xcb",
            ]
            .map(String::from),
        );
        args.push(id);
    }
    s += "exec ";
    s += &sh_quote(&lc.program.to_string_lossy());
    for a in &args {
        s += " ";
        s += &sh_quote(a);
    }
    s += "\n";
    s
}

/// The xpra web client is bundled with the user interface (`static/xpra`) and
/// loaded from the same origin. As a cross-origin iframe, WebKitGTK denies it
/// access to sessionStorage and the client fails to start.
fn url(port: u16, password: &str) -> String {
    let mut url = format!(
        "/xpra/index.html?server=127.0.0.1&port={port}&ssl=false&floating_menu=false&sound=false&remote_logging=false"
    );
    // The client uses up one password per connection and reconnects up to five
    // times by itself.
    for i in 0..6 {
        url += &format!("&password{i}={password}");
    }
    url
}

/// Shows the app inside tuxhub, in its running session or a new one. An app
/// that already runs outside tuxhub (`probe` says [`RunState::Own`]) is not
/// started a second time: without `restart` this fails with
/// [`RUNNING_OUTSIDE`]; with it, the app is quit first (`quit`) and started
/// once it has stopped. An app added from this computer (`adopted`) whose
/// state cannot be found out fails with [`RUNNING_UNKNOWN`].
#[allow(clippy::too_many_arguments)]
pub async fn start<R, P, PF, Q, QF>(
    app: &AppHandle<R>,
    id: &str,
    name: &str,
    adopted: bool,
    restart: bool,
    probe: P,
    quit: Q,
) -> Result<EmbedInfo, String>
where
    R: Runtime,
    P: FnMut() -> PF,
    PF: Future<Output = RunState>,
    Q: FnOnce() -> QF,
    QF: Future<Output = Result<(), String>>,
{
    if let Some(dep) = missing() {
        return Err(format!("{dep} is not installed"));
    }
    let _turn = app.state::<Hub>().embeds.start_turn(id).await;
    guarded(
        name,
        adopted,
        restart,
        || status(app, id),
        probe,
        quit,
        || open(app, id),
        Wait {
            timeout: STOP_WAIT,
            poll: STOP_POLL,
        },
    )
    .await
}

/// Returns the `existing` session, or runs `launch` unless the app runs
/// outside tuxhub: then it fails with [`RUNNING_OUTSIDE`], or with `restart`
/// quits the app and waits until `probe` says it has stopped, at most
/// `wait.timeout` from the start of quitting. A state that cannot be found
/// out fails with [`RUNNING_UNKNOWN`] for an app added from this computer
/// (`adopted`: maybe started by the user, in the background); other apps
/// start as before.
#[allow(clippy::too_many_arguments)]
async fn guarded<E, EF, P, PF, Q, QF, L, LF, T>(
    name: &str,
    adopted: bool,
    restart: bool,
    existing: E,
    mut probe: P,
    quit: Q,
    launch: L,
    wait: Wait,
) -> Result<T, String>
where
    E: FnOnce() -> EF,
    EF: Future<Output = Option<T>>,
    P: FnMut() -> PF,
    PF: Future<Output = RunState>,
    Q: FnOnce() -> QF,
    QF: Future<Output = Result<(), String>>,
    L: FnOnce() -> LF,
    LF: Future<Output = Result<T, String>>,
{
    if let Some(running) = existing().await {
        return Ok(running);
    }
    let state = probe().await;
    if adopted && state == RunState::Unknown {
        return Err(RUNNING_UNKNOWN.into());
    }
    if state == RunState::Own {
        if !restart {
            return Err(RUNNING_OUTSIDE.into());
        }
        let deadline = tokio::time::Instant::now() + wait.timeout;
        quit().await?;
        while probe().await != RunState::Stopped {
            if tokio::time::Instant::now() >= deadline {
                return Err(format!("{name} did not quit in time"));
            }
            tokio::time::sleep(wait.poll).await;
        }
    }
    launch().await
}

/// Starts a new session for the app, or returns the running one.
async fn open<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<EmbedInfo, String> {
    let hub = app.state::<Hub>();
    let mut sessions = hub.embeds.running.lock().await;
    if let Some(s) = sessions.get_mut(id) {
        if matches!(s.xpra.try_wait(), Ok(None)) {
            return Ok(EmbedInfo {
                url: url(s.port, &s.password),
            });
        }
        sessions.remove(id);
    }

    let inst = tools::load(&hub.tools_dir, id)?;
    if inst.manifest(&hub.tools_dir).embed == Some(false) {
        return Err(format!("{} cannot run inside tuxhub", inst.entry.name));
    }
    let lc = tools::launch_cmd(&hub.tools_dir, &inst)?;
    let base = hub
        .tools_dir
        .parent()
        .unwrap_or(&hub.tools_dir)
        .join("embed");
    let dir = base.join(id);
    let conf = base.join("portalconf");
    std::fs::create_dir_all(conf.join("xdg-desktop-portal")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(conf.join("xdg-desktop-portal/portals.conf"), PORTALS_CONF)
        .map_err(|e| e.to_string())?;
    let watcher_py = base.join("xpra_watch.py");
    std::fs::write(&watcher_py, WATCHER).map_err(|e| e.to_string())?;
    let run_sh = dir.join("run.sh");
    std::fs::write(&run_sh, run_script(&lc, &conf)).map_err(|e| e.to_string())?;
    crate::platform::make_executable(&run_sh).map_err(|e| e.to_string())?;

    let taken: Vec<u32> = sessions.values().map(|s| s.display).collect();
    let display = free_display(&taken).ok_or("no free X display found")?;
    let port = free_port()?;
    let password = new_password().map_err(|e| e.to_string())?;
    let password_file = dir.join("password");
    write_password(&password_file, &password).map_err(|e| e.to_string())?;
    let access = access_args(port, &password_file, checks_origin().await)?;
    let log = private_file(&dir.join("xpra.log")).map_err(|e| e.to_string())?;
    let log2 = log.try_clone().map_err(|e| e.to_string())?;

    let xpra = Command::new("xpra")
        .arg("start")
        .arg(format!(":{display}"))
        .arg("--daemon=no")
        .args(access)
        .arg("--html=off")
        // Only an X server of its own: one that is already there belongs to
        // somebody else, who would see the app and its input.
        .arg("--use-display=no")
        .arg(format!("--start-child={}", run_sh.display()))
        .args([
            "--exit-with-children=yes",
            // Allow several clients. Otherwise each new client disconnects the
            // previous one and two views keep reconnecting each other.
            "--sharing=yes",
            "--dbus=yes",
            "--mdns=no",
            "--pulseaudio=no",
            "--notifications=no",
            "--systemd-run=no",
            "--webcam=no",
            "--printing=no",
            "--file-transfer=no",
            "--tray=no",
            "--splash=no",
        ])
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log2)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("could not start xpra: {e}"))?;
    let marker = dir.join("session");
    let _ = std::fs::write(&marker, display.to_string());
    let mut session = Session {
        display,
        port,
        password: password.clone(),
        marker,
        xpra,
        watcher: None,
    };

    // Wait until the session accepts connections.
    let mut ready = false;
    for _ in 0..80 {
        if session_answers(port).await {
            ready = true;
            break;
        }
        if !matches!(session.xpra.try_wait(), Ok(None)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if !ready {
        let _ = session.xpra.kill().await;
        let log = dir.join("xpra.log");
        let text = std::fs::read(&log).unwrap_or_default();
        return Err(start_error(&String::from_utf8_lossy(&text), &log));
    }

    session.watcher = Command::new("python3")
        .arg(&watcher_py)
        .arg(format!(":{display}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok();
    sessions.insert(id.to_string(), session);
    Ok(EmbedInfo {
        url: url(port, &password),
    })
}

pub async fn status<R: Runtime>(app: &AppHandle<R>, id: &str) -> Option<EmbedInfo> {
    let hub = app.state::<Hub>();
    let mut sessions = hub.embeds.running.lock().await;
    let s = sessions.get_mut(id)?;
    if matches!(s.xpra.try_wait(), Ok(None)) {
        Some(EmbedInfo {
            url: url(s.port, &s.password),
        })
    } else {
        // The application was closed, so the session ended by itself.
        sessions.remove(id);
        None
    }
}

pub async fn stop<R: Runtime>(app: &AppHandle<R>, id: &str) {
    let session = app.state::<Hub>().embeds.running.lock().await.remove(id);
    if let Some(s) = session {
        shutdown(s).await;
    }
}

pub async fn stop_all<R: Runtime>(app: &AppHandle<R>) {
    let all: Vec<Session> = app
        .state::<Hub>()
        .embeds
        .running
        .lock()
        .await
        .drain()
        .map(|(_, s)| s)
        .collect();
    for s in all {
        shutdown(s).await;
    }
}

/// At startup, stops sessions left behind by a previous tuxhub process (after a
/// crash, for example). Only displays recorded in tuxhub's own marker files
/// are affected.
pub async fn cleanup_stale(embed_dir: &Path) {
    // Only sessions older than this process, never one that is just starting.
    let hub_start = std::time::SystemTime::now();
    let Ok(rd) = std::fs::read_dir(embed_dir) else {
        return;
    };
    for entry in rd.flatten() {
        let marker = entry.path().join("session");
        let older = std::fs::metadata(&marker)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t < hub_start);
        if !older {
            continue;
        }
        let Some(display) = std::fs::read_to_string(&marker)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
        else {
            continue;
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(8),
            Command::new("xpra")
                .arg("stop")
                .arg(format!(":{display}"))
                .output(),
        )
        .await;
        let _ = std::fs::remove_file(marker);
    }
}

async fn shutdown(mut s: Session) {
    let _ = std::fs::remove_file(&s.marker);
    // Stop gracefully (cleans up the display and children), otherwise kill.
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new("xpra")
            .arg("stop")
            .arg(format!(":{}", s.display))
            .output(),
    )
    .await;
    if tokio::time::timeout(Duration::from_secs(3), s.xpra.wait())
        .await
        .is_err()
    {
        let _ = s.xpra.kill().await;
    }
    if let Some(mut w) = s.watcher {
        let _ = w.kill().await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_a_listener_of_the_own_user_is_the_session() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            \x20  0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1 0 100 0 0 10 0\n\
            \x20  1: 0100007F:1F91 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 2 1 0 100 0 0 10 0\n\
            \x20  2: 0100007F:1F92 0100007F:C000 01 00000000:00000000 00:00000000 00000000  1000        0 3 1 0 100 0 0 10 0\n";
        assert!(own_listener(table, 8080, 1000));
        assert!(!own_listener(table, 8081, 1000), "of another user");
        assert!(!own_listener(table, 8082, 1000), "not listening");
        assert!(!own_listener(table, 8083, 1000), "nobody");
    }

    #[tokio::test]
    async fn an_own_listener_answers() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(session_answers(port).await);
        drop(listener);
        // A program another test starts right now holds a copy of the socket
        // for the moment between fork and exec.
        let closed = async {
            while session_answers(port).await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        assert!(
            tokio::time::timeout(Duration::from_secs(5), closed)
                .await
                .is_ok(),
            "a closed port still answers"
        );
    }

    fn lc(flatpak: bool) -> tools::LaunchCmd {
        if flatpak {
            tools::LaunchCmd {
                program: "flatpak".into(),
                args: vec!["run".into(), "org.example.Game".into()],
                cwd: None,
                flatpak: true,
            }
        } else {
            tools::LaunchCmd {
                program: "/opt/my app/it's.AppImage".into(),
                args: vec!["--flag".into()],
                cwd: Some("/opt/my app".into()),
                flatpak: false,
            }
        }
    }

    #[test]
    fn script_quotes_and_forces_x11() {
        let s = run_script(&lc(false), Path::new("/tmp/conf"));
        assert!(s.contains("unset WAYLAND_DISPLAY"));
        assert!(s.contains("cd '/opt/my app'"));
        assert!(s.contains(r"exec '/opt/my app/it'\''s.AppImage' '--flag'"));

        let f = run_script(&lc(true), Path::new("/tmp/conf"));
        assert!(f.contains("'run' '--nosocket=wayland' '--socket=x11'"));
        assert!(f.trim_end().ends_with("'org.example.Game'"));
    }

    #[test]
    fn a_session_needs_its_password_and_starts_no_other_programs() {
        let file = Path::new("/data/embed/demo/password");
        let args = access_args(4000, file, true).unwrap();
        assert!(args.contains(
            &"--bind-tcp=127.0.0.1:4000,auth=file,filename=/data/embed/demo/password".to_string()
        ));
        assert!(args.contains(&"--start-new-commands=no".to_string()));
        let origin = args.iter().find(|a| a.starts_with("--http-origin="));
        assert!(origin.unwrap().contains("tauri://localhost"));
        assert!(!origin.unwrap().contains("any"));

        let old = access_args(4000, file, false).unwrap();
        assert!(old.iter().all(|a| !a.starts_with("--http-origin")));
        assert!(old[0].contains("auth=file"), "old versions ask as well");

        // A comma would add options of its own to the socket.
        assert!(access_args(4000, Path::new("/a,auth=none/p"), true).is_err());
    }

    #[test]
    fn passwords_are_random_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let (a, b) = (new_password().unwrap(), new_password().unwrap());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(url(4000, &a).contains(&format!("&password0={a}")));

        let dir = std::env::temp_dir().join(format!("tuxhub-embed-pw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("password");
        // A file left behind that everyone may read.
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_password(&file, &a).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), a);
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // An older log others could read is replaced, not reused.
        let log = dir.join("xpra.log");
        std::fs::write(&log, "old").unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
        private_file(&log).unwrap();
        let meta = std::fs::metadata(&log).unwrap();
        assert_eq!((meta.permissions().mode() & 0o777, meta.len()), (0o600, 0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_display_server_is_named() {
        let path = Path::new("/data/xpra.log");
        let log = "xpra initialization error:\nfailed to execute xvfb command ['Xvfb-for-Xpra-87', \
                   '-screen'] : [Errno 2] No such file or directory: 'Xvfb'\n";
        assert!(start_error(log, path).contains("use Xvfb as its display server"));
        assert!(start_error("something else", path).contains("/data/xpra.log"));
    }

    /// Runs the installed GIF Color Changer inside tuxhub. Requires xpra and the
    /// installed tool: `cargo test -- --ignored embed_real`
    #[tokio::test]
    #[ignore]
    async fn embed_real_app() {
        let home = std::env::var("HOME").unwrap();
        let real_tools = PathBuf::from(home).join(".local/share/io.github.sirsnolte.tuxhub/tools");
        let app = tauri::test::mock_app();
        let base = std::env::temp_dir().join(format!("tuxhub-embed-{}", std::process::id()));
        let tools_dir = base.join("tools");
        std::fs::create_dir_all(&tools_dir).unwrap();
        // Copy only tool.json; the files stay in place.
        let inst = tools::load(&real_tools, "gif-color-changer")
            .expect("GIF Color Changer must be installed");
        let root = inst.root_dir(&real_tools).unwrap();
        let link = tools_dir.join("gif-color-changer");
        std::fs::create_dir_all(&link).unwrap();
        std::os::unix::fs::symlink(
            real_tools.join("gif-color-changer/files"),
            link.join("files"),
        )
        .unwrap();
        std::fs::copy(
            real_tools.join("gif-color-changer/tool.json"),
            link.join("tool.json"),
        )
        .unwrap();
        assert!(root.exists());
        app.manage(crate::Hub::for_test(tools_dir, base.join("settings")));

        let info = start(
            app.handle(),
            "gif-color-changer",
            "GIF Color Changer",
            false,
            false,
            || async { RunState::Stopped },
            || async { Ok(()) },
        )
        .await
        .expect("session starts");
        println!("URL: {}", info.url);
        assert!(
            info.url
                .starts_with("/xpra/index.html?server=127.0.0.1&port=")
        );
        let port: u16 = info
            .url
            .split("port=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok(),
            "session is reachable"
        );
        assert!(status(app.handle(), "gif-color-changer").await.is_some());
        if std::env::var("TUXHUB_KEEP").is_ok() {
            println!("keeping the session open for 60 s");
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        stop(app.handle(), "gif-color-changer").await;
        assert!(status(app.handle(), "gif-color-changer").await.is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Calls of the fakes, in order.
    type Calls = std::sync::Mutex<Vec<&'static str>>;

    const FAST: Duration = Duration::from_millis(5);
    const SHORT: Wait = Wait {
        timeout: Duration::from_millis(20),
        poll: FAST,
    };

    /// Runs the check before a session with fakes: `states` are the answers
    /// of the run state probe in turn (the last one repeats), `quit` the
    /// result of quitting. No session runs yet.
    async fn guarded_with(
        restart: bool,
        states: &[RunState],
        quit: Result<(), String>,
        calls: &Calls,
        wait: Wait,
    ) -> Result<u16, String> {
        guarded_for(false, restart, states, quit, calls, wait).await
    }

    /// Like [`guarded_with`]; `adopted`: an app added from this computer.
    async fn guarded_for(
        adopted: bool,
        restart: bool,
        states: &[RunState],
        quit: Result<(), String>,
        calls: &Calls,
        wait: Wait,
    ) -> Result<u16, String> {
        let next = std::sync::Mutex::new(0usize);
        let next = &next;
        guarded(
            "Demo",
            adopted,
            restart,
            || async { None },
            move || async move {
                let mut i = next.lock().unwrap();
                *i += 1;
                states[(*i - 1).min(states.len() - 1)]
            },
            move || async move {
                calls.lock().unwrap().push("quit");
                quit
            },
            move || async move {
                calls.lock().unwrap().push("xpra");
                Ok(4000)
            },
            wait,
        )
        .await
    }

    #[tokio::test]
    async fn embed_refuses_when_running_outside() {
        let calls = Calls::default();
        let out = guarded_with(false, &[RunState::Own], Ok(()), &calls, SHORT).await;
        assert_eq!(out, Err(RUNNING_OUTSIDE.to_string()));
        assert!(calls.lock().unwrap().is_empty(), "no session, nothing quit");
    }

    #[tokio::test]
    async fn embed_restart_quits_first() {
        let calls = Calls::default();
        let states = [RunState::Own, RunState::Stopped];
        let out = guarded_with(true, &states, Ok(()), &calls, SHORT).await;
        assert_eq!(out, Ok(4000));
        assert_eq!(*calls.lock().unwrap(), ["quit", "xpra"]);
    }

    /// An app that takes a while to quit after being asked still starts.
    #[tokio::test]
    async fn embed_restart_waits_for_a_slow_quit() {
        let calls = Calls::default();
        let mut states = vec![RunState::Own; 6];
        states.push(RunState::Stopped);
        let wait = Wait {
            timeout: Duration::from_secs(5),
            poll: Duration::from_millis(1),
        };
        let out = guarded_with(true, &states, Ok(()), &calls, wait).await;
        assert_eq!(out, Ok(4000));
        assert_eq!(*calls.lock().unwrap(), ["quit", "xpra"]);
    }

    #[tokio::test]
    async fn embed_starts_a_stopped_or_unknown_app_as_before() {
        for state in [RunState::Stopped, RunState::Unknown] {
            for restart in [false, true] {
                let calls = Calls::default();
                let out = guarded_with(restart, &[state], Ok(()), &calls, SHORT).await;
                assert_eq!(out, Ok(4000), "{state:?}");
                assert_eq!(*calls.lock().unwrap(), ["xpra"], "{state:?}");
            }
        }
    }

    /// An app added from this computer whose state is unknown (a script or
    /// shared launcher) may already run: it is not started a second time.
    #[tokio::test]
    async fn embed_refuses_an_adopted_app_in_an_unknown_state() {
        for restart in [false, true] {
            let calls = Calls::default();
            let out = guarded_for(true, restart, &[RunState::Unknown], Ok(()), &calls, SHORT).await;
            assert_eq!(out, Err(RUNNING_UNKNOWN.to_string()));
            assert!(calls.lock().unwrap().is_empty(), "no session, nothing quit");
        }
        let calls = Calls::default();
        let out = guarded_for(true, false, &[RunState::Stopped], Ok(()), &calls, SHORT).await;
        assert_eq!(out, Ok(4000));
    }

    #[tokio::test]
    async fn embed_starts_nothing_when_quitting_fails() {
        let calls = Calls::default();
        let out = guarded_with(true, &[RunState::Own], Err("refused".into()), &calls, SHORT).await;
        assert_eq!(out, Err("refused".to_string()));
        assert_eq!(*calls.lock().unwrap(), ["quit"]);
    }

    #[tokio::test]
    async fn embed_starts_nothing_when_the_app_keeps_running() {
        for after in [RunState::Own, RunState::Unknown] {
            let calls = Calls::default();
            let out = guarded_with(true, &[RunState::Own, after], Ok(()), &calls, SHORT).await;
            assert_eq!(out, Err("Demo did not quit in time".to_string()));
            assert_eq!(*calls.lock().unwrap(), ["quit"]);
        }
    }

    /// Two starts at the same time: the second waits for the first and finds
    /// its session, instead of quitting the app (which `flatpak ps` also
    /// sees inside tuxhub) a second time.
    #[tokio::test]
    async fn embed_starts_once_when_asked_twice() {
        let sessions = Sessions::default();
        let calls = Calls::default();
        let outside = std::sync::Mutex::new(true);
        let session = std::sync::Mutex::new(None::<u16>);
        let (sessions, calls, outside, session) = (&sessions, &calls, &outside, &session);
        let one = move || async move {
            let _turn = sessions.start_turn("demo").await;
            guarded(
                "Demo",
                false,
                true,
                move || async move { *session.lock().unwrap() },
                move || async move {
                    if *outside.lock().unwrap() || session.lock().unwrap().is_some() {
                        RunState::Own
                    } else {
                        RunState::Stopped
                    }
                },
                move || async move {
                    calls.lock().unwrap().push("quit");
                    tokio::time::sleep(FAST).await;
                    *outside.lock().unwrap() = false;
                    Ok(())
                },
                move || async move {
                    calls.lock().unwrap().push("xpra");
                    tokio::time::sleep(FAST).await;
                    *session.lock().unwrap() = Some(4000);
                    Ok(4000)
                },
                Wait {
                    timeout: Duration::from_secs(5),
                    poll: FAST,
                },
            )
            .await
        };
        let (a, b) = tokio::join!(one(), one());
        assert_eq!((a, b), (Ok(4000), Ok(4000)));
        assert_eq!(*calls.lock().unwrap(), ["quit", "xpra"]);
    }

    #[test]
    fn display_and_port() {
        let d = free_display(&[110, 111]).unwrap();
        assert!(d > 111);
        assert!(free_port().unwrap() > 0);
    }
}
