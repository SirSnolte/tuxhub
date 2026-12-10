//! Process tests of the fan service (`tuxhub-systems-helper fans`): it runs
//! against a fake `/sys` in a test folder (debug builds only), so nothing
//! touches real hardware.
#![cfg(unix)]

mod common;

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const HELPER: &str = env!("CARGO_BIN_EXE_tuxhub-systems-helper");
const FAN: &str = "nct6687:platform/nct6687.2592:pwm1";

struct Rig {
    root: PathBuf,
    board: PathBuf,
    socket: PathBuf,
    child: Option<Child>,
}

fn write(path: &Path, value: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("{value}\n")).unwrap();
}

impl Rig {
    /// A board chip with two fans (BIOS mode 5) and a CPU sensor.
    fn new(name: &str, allow_me: bool) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let tag = format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(format!("tuxhub-systems-fans-{name}-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        let sys = root.join("sys");
        let mut n = 0;
        let mut chip = |name: &str, dev: &str| {
            let device = sys.join("devices").join(dev);
            let dir = device.join(format!("hwmon/hwmon{n}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::create_dir_all(sys.join("bus/platform")).unwrap();
            symlink(sys.join("bus/platform"), device.join("subsystem")).unwrap();
            symlink(&device, dir.join("device")).unwrap();
            std::fs::create_dir_all(sys.join("class/hwmon")).unwrap();
            symlink(&dir, sys.join(format!("class/hwmon/hwmon{n}"))).unwrap();
            write(&dir.join("name"), name);
            n += 1;
            dir
        };
        let board = chip("nct6687", "platform/nct6687.2592");
        for (i, pwm) in [(1, "120"), (2, "90")] {
            write(&board.join(format!("pwm{i}")), pwm);
            write(&board.join(format!("pwm{i}_enable")), "5");
            write(&board.join(format!("fan{i}_input")), "900");
        }
        let cpu = chip("coretemp", "platform/coretemp.0");
        write(&cpu.join("temp1_input"), "50000");
        write(&cpu.join("temp1_label"), "Package id 0");
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        write(
            &root.join("users.conf"),
            &if allow_me {
                uid.to_string()
            } else {
                (uid + 1).to_string()
            },
        );
        // Socket paths are limited to 108 bytes.
        let socket = std::env::temp_dir().join(format!("thf-{tag}.sock"));
        Self {
            root,
            board,
            socket,
            child: None,
        }
    }

    fn command(&self, arg: &str) -> Command {
        let mut c = Command::new(HELPER);
        c.arg(arg)
            .env("TUXHUB_SYSTEMS_SYS_ROOT", self.root.join("sys"))
            .env("TUXHUB_SYSTEMS_FANS_STATE", self.root.join("state"))
            .env("TUXHUB_SYSTEMS_FANS_SOCKET", &self.socket)
            .env("TUXHUB_SYSTEMS_FANS_USERS", self.root.join("users.conf"))
            .env_remove("NOTIFY_SOCKET")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c
    }

    fn start(&mut self) {
        self.child = Some(self.command("fans").spawn().unwrap());
        let until = Instant::now() + Duration::from_secs(10);
        while UnixStream::connect(&self.socket).is_err() {
            assert!(Instant::now() < until, "the fan service did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn send_raw(&self, bytes: &[u8]) -> Value {
        let mut s = UnixStream::connect(&self.socket).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = s.write_all(bytes);
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn send(&self, request: Value) -> Value {
        self.send_raw(format!("{request}\n").as_bytes())
    }

    fn get(&self, file: &str) -> String {
        std::fs::read_to_string(self.board.join(file))
            .unwrap()
            .trim()
            .to_string()
    }

    /// Waits until `file` has `value`.
    fn wait_for(&self, file: &str, value: &str) {
        self.wait_for_within(file, value, 5);
    }

    fn wait_for_within(&self, file: &str, value: &str, seconds: u64) {
        let until = Instant::now() + Duration::from_secs(seconds);
        while self.get(file) != value {
            assert!(
                Instant::now() < until,
                "{file} stayed {:?}, expected {value:?}",
                self.get(file)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn take_fan(&self) {
        let config = json!({
            "profiles": [{ "id": "p", "name": "P", "controls": { FAN: { "mode": "fixed", "percent": 40 } } }],
            "profile": "p",
            "fans": { FAN: { "tuning": { "min": 0, "up": 100, "down": 100, "start": 0 } } }
        });
        assert_eq!(
            self.send(json!({ "command": "fans.apply", "config": config })),
            json!({ "result": true })
        );
        self.wait_for("pwm1_enable", "1");
        self.wait_for("pwm1", "102");
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// Edge case 17: SIGKILL, then `fans-restore` (ExecStopPost) brings back
// the state from before.
#[test]
fn after_sigkill_fans_restore_gives_back() {
    let mut rig = Rig::new("kill", true);
    rig.start();
    rig.take_fan();
    let mut child = rig.child.take().unwrap();
    child.kill().unwrap(); // SIGKILL
    child.wait().unwrap();
    assert_eq!(rig.get("pwm1_enable"), "1", "nobody gave it back yet");
    let status = rig.command("fans-restore").status().unwrap();
    assert!(status.success());
    assert_eq!(
        (rig.get("pwm1_enable"), rig.get("pwm1")),
        ("5".into(), "120".into())
    );
    assert_eq!(rig.get("pwm2_enable"), "5");
}

#[test]
fn sigterm_gives_back_by_itself() {
    let mut rig = Rig::new("term", true);
    rig.start();
    rig.take_fan();
    let mut child = rig.child.take().unwrap();
    // SAFETY: plain kill(2) on our own child.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert!(child.wait().unwrap().success());
    assert_eq!(
        (rig.get("pwm1_enable"), rig.get("pwm1")),
        ("5".into(), "120".into())
    );
}

// Edge case 20.
#[test]
fn users_not_on_the_list_are_refused() {
    let mut rig = Rig::new("refused", false);
    rig.start();
    assert_eq!(
        rig.send(json!({ "command": "fans.status" })),
        json!({ "error": "not allowed" })
    );
    assert_eq!(rig.get("pwm1_enable"), "5");
}

#[test]
fn requests_are_checked() {
    let mut rig = Rig::new("protocol", true);
    rig.start();
    let status = rig.send(json!({ "command": "fans.status" }));
    assert_eq!(status["result"]["protocol"], json!(1));
    assert_eq!(status["result"]["state"], json!("control"));
    assert_eq!(status["result"]["fans"].as_array().unwrap().len(), 2);
    assert!(
        rig.send(json!({ "command": "fans.reboot" }))["error"]
            .as_str()
            .unwrap()
            .starts_with("invalid request")
    );
    assert!(rig.send(json!({ "command": "fans.status", "extra": 1 }))["error"].is_string());
    let err = rig.send(json!({ "command": "fans.profile", "name": "nope" }));
    assert_eq!(err, json!({ "error": "unknown profile" }));
    let err = rig.send(json!({ "command": "fans.apply", "config": { "groups": "x" } }));
    assert!(err["error"].as_str().unwrap().starts_with("invalid config"));
    // Larger than 256 KiB.
    let big = format!(
        "{{\"command\":\"fans.status\",\"x\":\"{}\"}}\n",
        "a".repeat(300 * 1024)
    );
    assert_eq!(
        rig.send_raw(big.as_bytes()),
        json!({ "error": "request too large" })
    );
    // A request has one second, then the service moves on.
    let mut slow = UnixStream::connect(&rig.socket).unwrap();
    slow.write_all(b"{\"command\":").unwrap();
    let started = Instant::now();
    slow.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut line = String::new();
    BufReader::new(slow).read_line(&mut line).unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(line.contains("error"), "{line}");
    // Still answers afterwards.
    assert!(rig.send(json!({ "command": "fans.status" }))["result"].is_object());
}

#[test]
fn release_and_take() {
    let mut rig = Rig::new("release", true);
    rig.start();
    rig.take_fan();
    assert_eq!(
        rig.send(json!({ "command": "fans.release" })),
        json!({ "result": true })
    );
    rig.wait_for("pwm1_enable", "5");
    assert_eq!(
        rig.send(json!({ "command": "fans.status" }))["result"]["state"],
        json!("released")
    );
    rig.send(json!({ "command": "fans.take" }));
    rig.wait_for("pwm1_enable", "1");
}

// The service reports ready and keeps the systemd watchdog fed (4 times a
// second, `WatchdogSec=5`).
#[test]
fn the_watchdog_is_fed() {
    let mut rig = Rig::new("watchdog", true);
    let path = std::env::temp_dir().join(format!("thw-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let notify = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
    notify
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    rig.child = Some(
        rig.command("fans")
            .env("NOTIFY_SOCKET", &path)
            .spawn()
            .unwrap(),
    );
    let mut seen = Vec::new();
    let started = Instant::now();
    let mut buf = [0u8; 64];
    while seen.iter().filter(|m| *m == "WATCHDOG=1").count() < 4 {
        let n = notify.recv(&mut buf).unwrap();
        seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
    }
    assert_eq!(seen[0], "READY=1");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    let _ = std::fs::remove_file(&path);
}

/// The service of the user with the fake `/sys` and the socket of the rig.
fn user_service(rig: &Rig, env: &common::Env) -> common::Guard {
    let mut cmd = env.command();
    cmd.arg("daemon")
        .env("TUXHUB_SYSTEMS_SYS_ROOT", rig.root.join("sys"))
        .env("TUXHUB_SYSTEMS_FANS_SOCKET", &rig.socket);
    let guard = common::Guard(cmd.spawn().unwrap());
    let until = Instant::now() + Duration::from_secs(5);
    while UnixStream::connect(env.socket()).is_err() {
        assert!(Instant::now() < until, "the service did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    guard
}

fn fixed_config(percent: u8) -> Value {
    json!({
        // In a group the tuning of the group counts.
        "groups": [{ "id": "front", "name": "Front", "tuning": { "min": 0, "up": 100, "down": 100, "start": 0 } }],
        "fans": { FAN: { "group": "front" } },
        "profiles": [{ "id": "balanced", "name": "Balanced", "controls": { "group:front": { "mode": "fixed", "percent": percent } } }],
        "profile": "balanced"
    })
}

#[test]
fn the_user_service_shows_saves_and_passes_on() {
    let mut rig = Rig::new("user", true);
    let env = common::Env::new("fansvc-user");
    let _service = user_service(&rig, &env);
    let mut c = env.connect();

    // Without the root service: values from hwmon, nothing to control.
    let got = c.call("systems.fans.get", json!({})).unwrap();
    assert_eq!(got["service"], json!("missing"));
    assert_eq!(got["fans"].as_array().unwrap().len(), 2);
    assert_eq!(got["fans"][0]["controllable"], json!(true));
    let err = c.call("systems.fans.release", json!({})).unwrap_err();
    assert_eq!(err["message"], json!("fan control is not set up"));
    // Saving works anyway: the copy waits for the root service …
    c.call("systems.fans.save", json!({ "config": fixed_config(40) }))
        .unwrap();

    // … and goes there once it runs (first start, restored backup).
    rig.start();
    let got = c.call("systems.fans.get", json!({})).unwrap();
    assert_eq!(got["service"], json!("running"));
    rig.wait_for("pwm1", "102");

    // A change through the interface reaches the fan.
    c.call("systems.fans.save", json!({ "config": fixed_config(60) }))
        .unwrap();
    rig.wait_for("pwm1", "153");
    // The root service refuses what does not fit; the old one stays.
    let mut bad = fixed_config(60);
    bad["curves"] = json!([{ "id": "c", "name": "C", "type": "graph", "source": "x:y:temp1", "points": [[30, 20], [60, 80]] }]);
    let err = c
        .call("systems.fans.save", json!({ "config": bad }))
        .unwrap_err();
    assert!(
        err["message"].as_str().unwrap().contains("unknown sensor"),
        "{err}"
    );
    assert_eq!(
        c.call("systems.fans.get", json!({})).unwrap()["config"]["curves"],
        json!([])
    );

    // Edge case 19: another user changes it; the last one wins and this
    // user sees the new state.
    rig.send(json!({ "command": "fans.apply", "config": fixed_config(20) }));
    rig.wait_for("pwm1", "51");
    let got = c.call("systems.fans.get", json!({})).unwrap();
    assert_eq!(
        got["config"]["profiles"][0]["controls"]["group:front"]["percent"],
        json!(20)
    );
    let copy: Value =
        serde_json::from_str(&std::fs::read_to_string(env.config_dir().join("fans.json")).unwrap())
            .unwrap();
    assert_eq!(
        copy["profiles"][0]["controls"]["group:front"]["percent"],
        json!(20)
    );

    // Release and take through the interface.
    c.call("systems.fans.release", json!({})).unwrap();
    rig.wait_for("pwm1_enable", "5");
    assert_eq!(
        c.call("systems.fans.get", json!({})).unwrap()["state"],
        json!("released")
    );
    c.call("systems.fans.take", json!({})).unwrap();
    rig.wait_for("pwm1_enable", "1");
}

#[test]
fn the_command_line_lists_and_switches_profiles() {
    let mut rig = Rig::new("cli", true);
    rig.start();
    let env = common::Env::new("fansvc-cli");
    let _service = user_service(&rig, &env);
    let mut c = env.connect();
    // The defaults: quiet, balanced, game, full speed.
    c.call("systems.fans.save", json!({ "config": {} }))
        .unwrap();

    let (ok, out, err) = env.run(&["fans", "profile"]);
    assert!(ok, "{err}");
    assert!(out.contains("* balanced"), "{out}");
    let (ok, out, err) = env.run(&["fans", "profile", "full speed"]);
    assert!(ok, "{err}");
    assert_eq!(out.trim(), "Fan profile: full");
    // "Full speed" sets every fan Systems can set to 100 % (with the default
    // ramp of 10 %/s).
    rig.wait_for_within("pwm1", "255", 10);
    rig.wait_for_within("pwm2", "255", 10);
    let (ok, out, _) = env.run(&["fans"]);
    assert!(ok && out.contains("profile: full"), "{out}");
    assert!(out.contains("nct6687:platform/nct6687.2592:pwm1"), "{out}");
    let (ok, _, err) = env.run(&["fans", "profile", "nope"]);
    assert!(!ok && err.contains("unknown fan profile"), "{err}");
}
