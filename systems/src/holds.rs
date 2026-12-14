//! States that last as long as something holds them: keep awake, do not
//! disturb, power profile, tuxhub tools; and the latency of hosts. Each has
//! a thread; on Linux the session releases a hold by itself when its
//! D-Bus connection ends, also after a crash.

use crate::engine::state::Hold;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RETRY: Duration = Duration::from_secs(20);
const PING_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Hold(Hold),
    Tool(String),
    Ping(String),
}

type Errors = Arc<Mutex<BTreeMap<Key, String>>>;
type Latency = Arc<Mutex<BTreeMap<String, Option<f64>>>>;

#[derive(Default)]
pub struct Holds {
    active: BTreeMap<Key, (Sender<()>, std::thread::JoinHandle<()>, Instant)>,
    errors: Errors,
    latency: Latency,
}

impl Holds {
    pub fn set(
        &mut self,
        holds: &BTreeSet<Hold>,
        tools: &BTreeSet<String>,
        hosts: &BTreeSet<String>,
    ) {
        let wanted: BTreeSet<Key> = holds
            .iter()
            .map(|h| Key::Hold(*h))
            .chain(tools.iter().cloned().map(Key::Tool))
            .chain(hosts.iter().cloned().map(Key::Ping))
            .collect();
        // Dropping the sender releases the hold.
        // One that failed is tried again later: its service may come up.
        self.active.retain(|k, (_, t, since)| {
            wanted.contains(k) && !(t.is_finished() && since.elapsed() >= RETRY)
        });
        self.errors
            .lock()
            .unwrap()
            .retain(|k, _| wanted.contains(k));
        self.latency
            .lock()
            .unwrap()
            .retain(|h, _| hosts.contains(h));
        for key in wanted {
            if self.active.contains_key(&key) {
                continue;
            }
            let (tx, rx) = channel();
            let (k, errors, latency) = (key.clone(), self.errors.clone(), self.latency.clone());
            let thread = std::thread::spawn(move || {
                let result = match &k {
                    Key::Hold(h) => os::hold(*h, &rx),
                    Key::Tool(t) => tool(t, &rx),
                    Key::Ping(h) => {
                        measure(h, &rx, &latency);
                        Ok(())
                    }
                };
                let mut errors = errors.lock().unwrap();
                match result {
                    Ok(()) => errors.remove(&k),
                    Err(e) => errors.insert(k, e),
                };
            });
            self.active.insert(key, (tx, thread, Instant::now()));
        }
    }

    pub fn latency(&self) -> BTreeMap<String, Option<f64>> {
        self.latency.lock().unwrap().clone()
    }

    pub fn hold_error(&self, h: Hold) -> Option<String> {
        self.errors.lock().unwrap().get(&Key::Hold(h)).cloned()
    }

    pub fn tool_error(&self, t: &str) -> Option<String> {
        self.errors
            .lock()
            .unwrap()
            .get(&Key::Tool(t.into()))
            .cloned()
    }
}

impl Drop for Holds {
    /// Gives the threads a moment to undo their state when the service ends.
    fn drop(&mut self) {
        let threads: Vec<_> = std::mem::take(&mut self.active)
            .into_values()
            .map(|(_, t, _)| t)
            .collect();
        for _ in 0..50 {
            if threads.iter().all(|t| t.is_finished()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Waits until the hold is released.
fn wait(rx: &Receiver<()>) {
    let _ = rx.recv();
}

/// Asks a running tuxhub tool for its setting `enabled`.
#[cfg(unix)]
pub fn tool_enabled(id: &str) -> Option<bool> {
    let path = crate::paths::runtime_dir()
        .ok()?
        .join(format!("tuxhub/{id}.sock"));
    let s = std::os::unix::net::UnixStream::connect(path).ok()?;
    let v = crate::client::request_on(&s, "get", serde_json::json!({})).ok()?;
    v["values"]["enabled"].as_bool()
}

/// tuxhub tools run on Linux only.
#[cfg(windows)]
pub fn tool_enabled(_id: &str) -> Option<bool> {
    None
}

/// Switches a tuxhub tool on (its setting `enabled`) and back off.
#[cfg(unix)]
fn tool(id: &str, rx: &Receiver<()>) -> Result<(), String> {
    let path = crate::paths::runtime_dir()
        .map_err(|e| e.to_string())?
        .join(format!("tuxhub/{id}.sock"));
    let call = |method: &str, params: serde_json::Value| {
        let s = std::os::unix::net::UnixStream::connect(&path)
            .map_err(|_| "the tool is not running")?;
        crate::client::request_on(&s, method, params).map_err(|e| e.to_string())
    };
    let values = call("get", serde_json::json!({}))?;
    match values["values"]["enabled"].as_bool() {
        None => return Err("the tool cannot be switched".into()),
        Some(true) => {
            wait(rx);
            return Ok(());
        }
        Some(false) => {}
    }
    let set = |on: bool| call("set", serde_json::json!({ "key": "enabled", "value": on }));
    set(true)?;
    wait(rx);
    set(false).map(|_| ())
}

#[cfg(windows)]
fn tool(_id: &str, _rx: &Receiver<()>) -> Result<(), String> {
    Err("tuxhub tools run on Linux only".into())
}

fn measure(host: &str, rx: &Receiver<()>, latency: &Latency) {
    let args: &[&str] = if cfg!(windows) {
        &["-n", "1", "-w", "2000"]
    } else {
        &["-n", "-c1", "-W2"]
    };
    loop {
        let mut cmd = std::process::Command::new("ping");
        cmd.args(args)
            .arg(host)
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        let ms = cmd
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| parse_ping(&String::from_utf8_lossy(&o.stdout)));
        if rx.try_recv() == Err(std::sync::mpsc::TryRecvError::Disconnected) {
            return;
        }
        latency.lock().unwrap().insert(host.to_string(), ms);
        if rx.recv_timeout(PING_INTERVAL) == Err(RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

/// The time of the first answer: `time=12.3 ms`, `Zeit=12ms`, `time<1ms`.
fn parse_ping(text: &str) -> Option<f64> {
    text.match_indices(['=', '<']).find_map(|(i, _)| {
        let rest = &text[i + 1..];
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        rest[end..]
            .trim_start_matches(' ')
            .starts_with("ms")
            .then(|| rest[..end].parse().ok())?
    })
}

#[cfg(unix)]
mod os {
    use super::*;
    use crate::engine::model::Profile;
    use std::collections::HashMap;

    const REASON: &str = "Systems automation";

    /// Takes the hold with one call; it lasts until the connection closes.
    pub fn hold(h: Hold, rx: &Receiver<()>) -> Result<(), String> {
        let app = crate::integration::APP_ID;
        let conn = zbus::block_on(async {
            let system = matches!(h, Hold::Profile(_));
            let conn = if system {
                zbus::Connection::system().await?
            } else {
                zbus::Connection::session().await?
            };
            match h {
                Hold::Awake => {
                    let name = "org.freedesktop.ScreenSaver";
                    conn.call_method(
                        Some(name),
                        "/ScreenSaver",
                        Some(name),
                        "Inhibit",
                        &("Systems", REASON),
                    )
                    .await?
                }
                Hold::DoNotDisturb => {
                    let name = "org.freedesktop.Notifications";
                    let hints: HashMap<&str, zbus::Variant> = HashMap::new();
                    conn.call_method(
                        Some(name),
                        "/org/freedesktop/Notifications",
                        Some(name),
                        "Inhibit",
                        &(app, REASON, hints),
                    )
                    .await?
                }
                Hold::Profile(p) => {
                    let name = "org.freedesktop.UPower.PowerProfiles";
                    let p = if p == Profile::PowerSaver {
                        "power-saver"
                    } else {
                        "performance"
                    };
                    conn.call_method(
                        Some(name),
                        "/org/freedesktop/UPower/PowerProfiles",
                        Some(name),
                        "HoldProfile",
                        &(p, REASON, app),
                    )
                    .await?
                }
            };
            Ok::<_, zbus::Error>(conn)
        })
        .map_err(|e| e.to_string())?;
        wait(rx);
        let _ = zbus::block_on(conn.close());
        Ok(())
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use crate::engine::model::Profile;
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };

    fn powercfg(args: &[&str]) -> Result<String, String> {
        let mut cmd = std::process::Command::new("powercfg");
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        let o = cmd.args(args).output().map_err(|e| e.to_string())?;
        if o.status.success() {
            Ok(String::from_utf8_lossy(&o.stdout).into_owned())
        } else {
            Err("the power profile is not available".into())
        }
    }

    pub fn hold(h: Hold, rx: &Receiver<()>) -> Result<(), String> {
        match h {
            Hold::Awake => {
                // SAFETY: no memory is involved; the state belongs to this thread.
                unsafe {
                    SetThreadExecutionState(
                        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
                    )
                };
                wait(rx);
                // SAFETY: as above.
                unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
                Ok(())
            }
            Hold::DoNotDisturb => Err("not available on Windows yet".into()),
            Hold::Profile(p) => {
                let now = powercfg(&["/getactivescheme"])?;
                let old = now
                    .split_whitespace()
                    .find(|w| w.len() == 36 && w.matches('-').count() == 4)
                    .map(str::to_string);
                powercfg(&[
                    "/setactive",
                    if p == Profile::PowerSaver {
                        "SCHEME_MAX"
                    } else {
                        "SCHEME_MIN"
                    },
                ])?;
                wait(rx);
                if let Some(old) = old {
                    powercfg(&["/setactive", &old])?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_answers_of_both_systems_are_read() {
        assert_eq!(
            parse_ping("64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=12.3 ms\n"),
            Some(12.3)
        );
        assert_eq!(
            parse_ping("Antwort von 1.1.1.1: Bytes=32 Zeit=9ms TTL=57"),
            Some(9.0)
        );
        assert_eq!(parse_ping("Reply from ::1: time<1ms "), Some(1.0));
        assert_eq!(parse_ping("Request timed out."), None);
    }
}
