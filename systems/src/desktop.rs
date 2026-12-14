//! What the desktop knows: how long the user has been idle, which window is
//! in the foreground, and whether tuxhub tools are switched on. Each is only
//! watched while an automation needs it.
//!
//! Linux: idle time from the Wayland protocol `ext_idle_notifier_v1` (KDE,
//! Sway, Hyprland and others; a playing video counts as activity) or from
//! GNOME; the foreground window from KWin. Windows: both from the system.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The window in the foreground. Titles are never read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Focus {
    pub pid: u32,
    /// Id of its menu entry (Linux).
    pub entry: String,
}

#[derive(Default)]
struct State {
    /// Since when the user is idle; `None` while active.
    idle: Option<Instant>,
    idle_known: bool,
    focus: Option<Focus>,
    tools: BTreeMap<String, bool>,
    wanted_tools: BTreeSet<String>,
}

type Shared = Arc<Mutex<State>>;

#[derive(Default)]
pub struct Desktop {
    state: Shared,
    idle: bool,
    focus: bool,
    tools: bool,
}

/// Whether the foreground window can be told on this desktop.
pub fn knows_focus() -> bool {
    cfg!(windows)
        || std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d == "KDE"))
}

impl Desktop {
    /// Starts to watch what automations need.
    pub fn need(&mut self, idle: bool, focus: bool, tools: BTreeSet<String>) {
        if idle && !self.idle {
            self.idle = true;
            os::watch_idle(self.state.clone());
        }
        if focus && !self.focus && knows_focus() {
            self.focus = true;
            os::watch_focus(self.state.clone());
        }
        let start = !tools.is_empty() && !self.tools;
        self.state.lock().unwrap().wanted_tools = tools;
        if start {
            self.tools = true;
            let state = self.state.clone();
            std::thread::spawn(move || {
                loop {
                    let wanted = state.lock().unwrap().wanted_tools.clone();
                    let now = wanted
                        .into_iter()
                        .filter_map(|t| crate::holds::tool_enabled(&t).map(|on| (t, on)))
                        .collect();
                    state.lock().unwrap().tools = now;
                    std::thread::sleep(Duration::from_secs(3));
                }
            });
        }
    }

    /// Seconds without input; `None` when the desktop does not tell.
    pub fn idle_s(&self) -> Option<u64> {
        let s = self.state.lock().unwrap();
        s.idle_known
            .then(|| s.idle.map_or(0, |t| t.elapsed().as_secs()))
    }

    pub fn focus(&self) -> Option<Focus> {
        self.state.lock().unwrap().focus.clone()
    }

    /// Whether a tool is switched on; `None` when it does not run.
    pub fn tool(&self, id: &str) -> Option<bool> {
        self.state.lock().unwrap().tools.get(id).copied()
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        if self.focus {
            os::unwatch_focus();
        }
    }
}

#[cfg(unix)]
mod os {
    use super::*;
    use std::io::{self, Read, Write};
    use std::os::unix::net::UnixStream;
    use zbus::fdo;

    /// Shortest idle time that is noticed.
    const STEP_MS: u32 = 10_000;

    pub fn watch_idle(state: Shared) {
        std::thread::spawn(move || {
            loop {
                let _ = wayland(&state);
                // No such protocol, or the compositor ended.
                if let Some(ms) = gnome() {
                    let mut s = state.lock().unwrap();
                    s.idle_known = true;
                    s.idle = (ms >= u64::from(STEP_MS))
                        .then(|| Instant::now().checked_sub(Duration::from_millis(ms)))
                        .flatten();
                } else {
                    let mut s = state.lock().unwrap();
                    (s.idle, s.idle_known) = (None, false);
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }

    fn gnome() -> Option<u64> {
        let name = "org.gnome.Mutter.IdleMonitor";
        zbus::block_on(async {
            let conn = zbus::Connection::session().await.ok()?;
            let r = conn
                .call_method(
                    Some(name),
                    "/org/gnome/Mutter/IdleMonitor/Core",
                    Some(name),
                    "GetIdletime",
                    &(),
                )
                .await
                .ok()?;
            r.body().deserialize().ok()
        })
    }

    fn message(object: u32, opcode: u32, args: &[u8]) -> Vec<u8> {
        let size = 8 + args.len() as u32;
        [
            &object.to_ne_bytes()[..],
            &(size << 16 | opcode).to_ne_bytes(),
            args,
        ]
        .concat()
    }

    /// `wl_registry.bind`: number, interface, version, new object.
    fn bind(name: u32, interface: &str, id: u32) -> Vec<u8> {
        let mut a = name.to_ne_bytes().to_vec();
        a.extend((interface.len() as u32 + 1).to_ne_bytes());
        a.extend(interface.as_bytes());
        a.resize(4 + 4 + (interface.len() + 1).next_multiple_of(4), 0);
        a.extend(1u32.to_ne_bytes());
        a.extend(id.to_ne_bytes());
        message(2, 0, &a)
    }

    fn word(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }

    /// Number and interface of a `wl_registry.global` event.
    fn global(body: &[u8]) -> Option<(u32, &str)> {
        let len = word(body, 4)? as usize;
        Some((
            word(body, 0)?,
            std::str::from_utf8(body.get(8..8 + len.checked_sub(1)?)?).ok()?,
        ))
    }

    fn socket() -> Option<UnixStream> {
        let dir = crate::paths::runtime_dir().ok()?;
        // The service may have started before the session set the variable.
        let named = std::env::var_os("WAYLAND_DISPLAY");
        named
            .into_iter()
            .chain(["wayland-0".into(), "wayland-1".into()])
            .find_map(|n| UnixStream::connect(dir.join(n)).ok())
    }

    /// Talks to the compositor until it ends. Objects: 1 display,
    /// 2 registry, 3 sync callback, 4 seat, 5 notifier, 6 notification;
    /// the numbers must be given out without gaps.
    fn wayland(state: &Shared) -> io::Result<()> {
        let mut s = socket().ok_or(io::ErrorKind::NotFound)?;
        s.write_all(&message(1, 1, &2u32.to_ne_bytes()))?;
        // The answer to `sync` (object 3) follows the last global.
        s.write_all(&message(1, 0, &3u32.to_ne_bytes()))?;
        let (mut seat, mut notifier) = (None, None);
        loop {
            let mut head = [0u8; 8];
            s.read_exact(&mut head)?;
            let (object, info) = (word(&head, 0).unwrap_or(0), word(&head, 4).unwrap_or(0));
            let mut body = vec![0; ((info >> 16) as usize).saturating_sub(8)];
            s.read_exact(&mut body)?;
            match (object, info & 0xFFFF) {
                (1, 0) => return Err(io::ErrorKind::Other.into()),
                (2, 0) => match global(&body) {
                    Some((n, "wl_seat")) if seat.is_none() => seat = Some(n),
                    Some((n, "ext_idle_notifier_v1")) => notifier = Some(n),
                    _ => {}
                },
                (3, 0) => {
                    let (Some(seat), Some(notifier)) = (seat, notifier) else {
                        return Err(io::ErrorKind::Unsupported.into());
                    };
                    s.write_all(&bind(seat, "wl_seat", 4))?;
                    s.write_all(&bind(notifier, "ext_idle_notifier_v1", 5))?;
                    s.write_all(&message(
                        5,
                        1,
                        &[6u32, STEP_MS, 4].map(u32::to_ne_bytes).concat(),
                    ))?;
                    state.lock().unwrap().idle_known = true;
                }
                (6, 0) => {
                    state.lock().unwrap().idle =
                        Instant::now().checked_sub(Duration::from_millis(STEP_MS.into()))
                }
                (6, 1) => state.lock().unwrap().idle = None,
                _ => {}
            }
        }
    }

    const KWIN: &str = "org.kde.KWin";
    const BUS_NAME: &str = "io.github.sirsnolte.TuxhubSystems.Focus";
    const OBJECT: &str = "/io/github/sirsnolte/TuxhubSystems";
    const PLUGIN: &str = "tuxhub-systems";
    /// Reports process and menu entry of the active window, nothing else.
    const SCRIPT: &str = r#"function send() {
  const w = workspace.activeWindow;
  callDBus("io.github.sirsnolte.TuxhubSystems.Focus", "/io/github/sirsnolte/TuxhubSystems", "io.github.sirsnolte.TuxhubSystems.Focus", "Update", w && w.pid > 0 ? w.pid : 0, String((w && w.desktopFileName) || ""));
}
workspace.windowActivated.connect(send);
send();
"#;

    struct Receiver {
        state: Shared,
        kwin: Arc<Mutex<String>>,
    }

    #[zbus::interface(name = "io.github.sirsnolte.TuxhubSystems.Focus")]
    impl Receiver {
        fn update(
            &self,
            pid: i32,
            entry: &str,
            #[zbus(header)] header: zbus::message::Header<'_>,
        ) -> fdo::Result<()> {
            // Only the running KWin may report windows.
            if header.sender().map(|s| s.as_str()) != Some(self.kwin.lock().unwrap().as_str()) {
                return Err(fdo::Error::AccessDenied(
                    "only KWin may report windows".into(),
                ));
            }
            self.state.lock().unwrap().focus = Some(Focus {
                pid: pid.max(0) as u32,
                entry: entry.into(),
            });
            Ok(())
        }
    }

    async fn scripting<B: serde::Serialize + zbus::DynamicType>(
        conn: &zbus::Connection,
        method: &str,
        body: &B,
    ) -> zbus::Result<()> {
        conn.call_method(
            Some(KWIN),
            "/Scripting",
            Some("org.kde.kwin.Scripting"),
            method,
            body,
        )
        .await
        .map(|_| ())
    }

    fn script_file() -> io::Result<std::path::PathBuf> {
        Ok(crate::paths::runtime_dir()?.join("tuxhub-systems-kwin.js"))
    }

    pub fn watch_focus(state: Shared) {
        std::thread::spawn(move || {
            let result = zbus::block_on(async {
                let conn = zbus::Connection::session().await?;
                let kwin = Arc::new(Mutex::new(String::new()));
                conn.object_server()
                    .at(
                        OBJECT,
                        Receiver {
                            state: state.clone(),
                            kwin: kwin.clone(),
                        },
                    )
                    .await?;
                conn.request_name(BUS_NAME).await?;
                let file = script_file()?;
                crate::config::write_atomic(&file, SCRIPT.as_bytes())?;
                let dbus = fdo::DBusProxy::new(&conn).await?;
                loop {
                    let owner = dbus
                        .get_name_owner(KWIN.try_into()?)
                        .await
                        .map(|o| o.to_string())
                        .unwrap_or_default();
                    if owner != *kwin.lock().unwrap() {
                        // KWin started (again): load the script into it.
                        state.lock().unwrap().focus = None;
                        kwin.lock().unwrap().clone_from(&owner);
                        if !owner.is_empty() {
                            let _ = scripting(&conn, "unloadScript", &(PLUGIN,)).await;
                            let loaded = scripting(
                                &conn,
                                "loadScript",
                                &(file.to_string_lossy().as_ref(), PLUGIN),
                            )
                            .await;
                            if loaded.is_err() || scripting(&conn, "start", &()).await.is_err() {
                                kwin.lock().unwrap().clear();
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_secs(5));
                }
                #[allow(unreachable_code)]
                Ok::<(), zbus::Error>(())
            });
            if let Err(e) = result {
                eprintln!("foreground window: {e}");
            }
        });
    }

    pub fn unwatch_focus() {
        let _ = zbus::block_on(async {
            scripting(
                &zbus::Connection::session().await?,
                "unloadScript",
                &(PLUGIN,),
            )
            .await
        });
        let _ = script_file().map(std::fs::remove_file);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn wayland_messages_have_the_wire_format() {
            assert_eq!(
                message(1, 1, &2u32.to_ne_bytes()),
                [1u32, 12 << 16 | 1, 2].map(u32::to_ne_bytes).concat()
            );
            let b = bind(11, "wl_seat", 3);
            assert_eq!((b.len(), word(&b, 4)), (32, Some(32 << 16)));
            assert_eq!(&b[16..24], b"wl_seat\0");
            let event = [
                &19u32.to_ne_bytes()[..],
                &8u32.to_ne_bytes(),
                b"wl_seat\0",
                &9u32.to_ne_bytes(),
            ]
            .concat();
            assert_eq!(global(&event), Some((19, "wl_seat")));
            assert_eq!(global(&[0; 3]), None);
        }

        #[test]
        fn the_kwin_script_reads_no_titles() {
            assert!(
                !SCRIPT.contains("caption") && SCRIPT.contains(BUS_NAME) && SCRIPT.contains(OBJECT)
            );
        }
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };

    pub fn watch_idle(state: Shared) {
        std::thread::spawn(move || {
            loop {
                let mut info = LASTINPUTINFO {
                    cbSize: size_of::<LASTINPUTINFO>() as u32,
                    dwTime: 0,
                };
                // SAFETY: the structure has its size and is written by the call.
                let ms = unsafe {
                    (GetLastInputInfo(&mut info) != 0)
                        .then(|| GetTickCount().wrapping_sub(info.dwTime))
                };
                {
                    let mut s = state.lock().unwrap();
                    s.idle_known = ms.is_some();
                    s.idle = ms.filter(|ms| *ms >= 10_000).and_then(|ms| {
                        Instant::now().checked_sub(Duration::from_millis(ms.into()))
                    });
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    pub fn watch_focus(state: Shared) {
        std::thread::spawn(move || {
            loop {
                let mut pid = 0;
                // SAFETY: a window that is gone only gives process 0.
                unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
                state.lock().unwrap().focus = Some(Focus {
                    pid,
                    entry: String::new(),
                });
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }

    pub fn unwatch_focus() {}
}
