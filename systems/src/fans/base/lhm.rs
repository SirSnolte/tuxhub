//! Windows: fans and sensors through the companion `tuxhub-systems-lhm.exe`
//! (LibreHardwareMonitor with PawnIO, spec §9). One JSON request per line on
//! its standard input, one answer per line on its standard output. The
//! companion gives every fan back to the board when it ends.

use super::backend::{FanBackend, Original};
use super::model::{Control, Device, Fan, Inventory, Sensor};
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub struct Lhm {
    command: Command,
    child: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
    /// PawnIO is missing: only graphics cards are visible.
    pub pawnio: bool,
}

impl Lhm {
    /// `command` starts the companion (with `--fake` in tests).
    pub fn new(command: Command) -> Self {
        Self {
            command,
            child: None,
            pawnio: false,
        }
    }

    fn ask(&mut self, request: &Value) -> io::Result<Value> {
        if self.child.is_none() {
            let mut child = self
                .command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("no input"))?;
            let stdout = BufReader::new(
                child
                    .stdout
                    .take()
                    .ok_or_else(|| io::Error::other("no output"))?,
            );
            self.child = Some((child, stdin, stdout));
        }
        let result = (|| {
            let (_, stdin, stdout) = self.child.as_mut().expect("started");
            stdin.write_all(format!("{request}\n").as_bytes())?;
            stdin.flush()?;
            let mut line = String::new();
            if stdout.read_line(&mut line)? == 0 {
                return Err(io::Error::other("the companion ended"));
            }
            serde_json::from_str::<Value>(&line).map_err(io::Error::other)
        })();
        match result {
            Ok(v) if v.get("error").is_some() => Err(io::Error::other(
                v["error"].as_str().unwrap_or("error").to_string(),
            )),
            Ok(v) => Ok(v),
            Err(e) => {
                // Started again with the next request.
                if let Some((mut child, _, _)) = self.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                Err(e)
            }
        }
    }

    /// Every fan back to the board, and the companion ends.
    pub fn quit(&mut self) {
        let _ = self.ask(&json!({ "cmd": "quit" }));
        if let Some((mut child, _, _)) = self.child.take() {
            let _ = child.wait();
        }
    }

    fn set(&mut self, fan: &Fan, percent: u8) -> io::Result<()> {
        self.ask(&json!({ "cmd": "set", "id": fan.id, "percent": percent.min(100) }))
            .map(drop)
    }
}

impl Drop for Lhm {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.quit();
        }
    }
}

fn device(name: &str) -> Device {
    match name {
        "cpu" => Device::Cpu,
        "gpu" => Device::Gpu,
        "cooler" => Device::Cooler,
        _ => Device::Board,
    }
}

/// IDs of LibreHardwareMonitor (`/lpc/nct6687d/control/0`) with only plain
/// characters, so they pass the checks of the configuration.
fn plain(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:/#".contains(&b))
}

impl FanBackend for Lhm {
    fn scan(&mut self) -> Inventory {
        let Ok(v) = self.ask(&json!({ "cmd": "scan" })) else {
            return Inventory::default();
        };
        self.pawnio = v["pawnio"].as_bool().unwrap_or(false);
        let mut inv = Inventory::default();
        for f in v["fans"].as_array().into_iter().flatten() {
            let Some(id) = f["id"].as_str().filter(|i| plain(i)) else {
                continue;
            };
            let percent = f["percent"]
                .as_f64()
                .map(|p| p.round().clamp(0.0, 100.0) as u8);
            let controllable = f["controllable"].as_bool().unwrap_or(false);
            inv.fans.push(Fan {
                id: id.to_string(),
                chip: "lhm".into(),
                device: device(f["device"].as_str().unwrap_or_default()),
                header: f["name"]
                    .as_str()
                    .unwrap_or("Fan")
                    .chars()
                    .take(64)
                    .collect(),
                rpm: f["rpm"].as_f64().map(|r| r.max(0.0) as u32),
                pwm: percent.map(|p| ((u32::from(p) * 255 + 50) / 100) as u8),
                percent,
                enable: None,
                control: if controllable {
                    Control::Lhm
                } else {
                    Control::None
                },
                read_only: !controllable,
                pump: f["name"]
                    .as_str()
                    .is_some_and(|n| n.to_lowercase().contains("pump")),
                dir: Default::default(),
                channel: 0,
            });
        }
        for s in v["sensors"].as_array().into_iter().flatten() {
            let Some(id) = s["id"].as_str().filter(|i| plain(i)) else {
                continue;
            };
            inv.sensors.push(Sensor {
                id: id.to_string(),
                chip: "lhm".into(),
                device: device(s["device"].as_str().unwrap_or_default()),
                label: s["label"]
                    .as_str()
                    .unwrap_or("Temperature")
                    .chars()
                    .take(64)
                    .collect(),
                celsius: s["celsius"].as_f64(),
            });
        }
        inv
    }

    fn controls(&self, fan: &Fan) -> bool {
        fan.control == Control::Lhm
    }

    fn snapshot(&self, _fan: &Fan) -> Original {
        // LibreHardwareMonitor knows the board's own mode: "default".
        Original {
            enable: None,
            pwm: None,
        }
    }

    fn take(&mut self, _fan: &Fan) -> io::Result<()> {
        Ok(())
    }

    fn write(&mut self, fan: &Fan, pwm: u8) -> io::Result<()> {
        self.set(fan, ((u32::from(pwm) * 100 + 127) / 255) as u8)
    }

    fn restore(&mut self, fan: &Fan, _original: &Original) -> io::Result<()> {
        self.ask(&json!({ "cmd": "default", "id": fan.id }))
            .map(drop)
    }

    fn full(&mut self, fan: &Fan) -> io::Result<()> {
        self.set(fan, 100)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The companion built for .NET 8, in fake mode (no hardware).
    #[cfg(unix)]
    pub fn fake() -> Lhm {
        let project = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("windows/lhm");
        let dll = project.join("bin/Release/net8.0/tuxhub-systems-lhm.dll");
        if !dll.exists() {
            let ok = Command::new("dotnet")
                .args(["build", "-c", "Release", "-f", "net8.0"])
                .current_dir(&project)
                .stdout(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            assert!(ok, "the companion needs the .NET SDK to build");
        }
        let mut c = Command::new("dotnet");
        c.arg(dll).arg("--fake");
        Lhm::new(c)
    }

    // The fake companion runs on .NET 8 here; Wine has no `dotnet`.
    #[cfg(unix)]
    #[test]
    fn the_companion_lists_sets_and_gives_back() {
        let mut lhm = fake();
        let inv = lhm.scan();
        assert_eq!(inv.fans.len(), 2);
        let fan = inv.fans[0].clone();
        assert_eq!(
            (fan.id.as_str(), fan.control, fan.percent),
            ("lhm:fake/fan/0", Control::Lhm, Some(40))
        );
        assert_eq!(inv.sensors[0].celsius, Some(45.0));
        assert!(!lhm.pawnio);
        lhm.write(&fan, 179).unwrap();
        assert_eq!(lhm.scan().fans[0].percent, Some(70));
        lhm.restore(&fan, &lhm.snapshot(&fan)).unwrap();
        assert_eq!(lhm.scan().fans[0].percent, Some(40));
        let mut gone = fan.clone();
        gone.id = "lhm:x".into();
        assert!(lhm.write(&gone, 10).is_err());
    }

    #[test]
    fn a_companion_that_is_missing_gives_no_fans() {
        let mut lhm = Lhm::new(Command::new("/nonexistent/tuxhub-systems-lhm"));
        assert!(lhm.scan().fans.is_empty());
    }

    #[test]
    fn ids_must_be_plain() {
        assert!(plain("lhm:/lpc/nct6687d/control/0"));
        assert!(!plain("lhm:a b") && !plain(""));
    }

    // The root service runs on Windows over the companion like on Linux.
    #[cfg(unix)]
    #[test]
    fn the_root_service_controls_and_gives_back_through_it() {
        use super::super::root::{Request, Root};
        let dir =
            std::env::temp_dir().join(format!("tuxhub-systems-lhm-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut root = Root::new(fake(), &dir);
        root.tick(0.0);
        root.request(Request::Apply {
            config: json!({
                "profiles": [{ "id": "p", "name": "P", "controls": { "lhm:fake/fan/1": { "mode": "fixed", "percent": 80 } } }],
                "profile": "p",
                "fans": { "lhm:fake/fan/1": { "tuning": { "min": 0, "up": 100, "down": 100, "start": 0 } } }
            }),
        })
        .unwrap();
        for i in 1..6 {
            root.tick(f64::from(i) * 0.25);
        }
        let fan = |root: &Root<Lhm>, i: usize| root.status()["fans"][i]["percent"].clone();
        assert_eq!(fan(&root, 1), json!(80));
        assert_eq!(
            fan(&root, 0),
            json!(40),
            "the other fan stays with the board"
        );
        root.request(Request::Release {}).unwrap();
        root.tick(2.0);
        assert_eq!(fan(&root, 1), json!(40));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
