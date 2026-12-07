//! The service on Windows: named pipe, single instance and backups, with
//! their own APPDATA and LOCALAPPDATA folders. Runs under Wine on Linux.
#![cfg(windows)]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tuxhub_systems::platform::{self, Stream};
use tuxhub_systems::shortcuts::Shortcut;

const EXE: &str = env!("CARGO_BIN_EXE_tuxhub-systems");

struct Env {
    root: PathBuf,
}

impl Env {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("tuxhub-systems-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(EXE);
        cmd.env("APPDATA", self.root.join("roaming"))
            .env("LOCALAPPDATA", self.root.join("local"))
            .env("USERPROFILE", &self.root)
            .env("ProgramData", self.root.join("shared"))
            .env("TUXHUB_SYSTEMS_TEST_HELPER", self.root.join("no-helper"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn daemon(&self) -> Guard {
        let guard = Guard(self.command().arg("daemon").spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(10);
        while platform::connect().is_err() {
            assert!(Instant::now() < deadline, "the service did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        guard
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Ends the helper also when a test fails.
struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(s) = platform::connect() {
            let _ = call(&s, "quit", Value::Null);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && self.0.try_wait().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn call(stream: &Stream, method: &str, params: Value) -> Result<Value, Value> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut w = stream;
    let line = json!({ "id": 7, "method": method, "params": params }).to_string() + "\n";
    w.write_all(line.as_bytes()).unwrap();
    for line in BufReader::new(stream).lines() {
        let line = line.unwrap();
        let msg: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
        if msg["id"] == json!(7) {
            return match msg.get("error") {
                Some(e) => Err(e.clone()),
                None => Ok(msg["result"].clone()),
            };
        }
    }
    panic!("connection closed");
}

/// One test, so the services of several tests never share the pipe name.
#[test]
fn pipe_protocol_single_instance_and_backup() {
    let env = Env::new("pipe");
    let mut service = env.daemon();

    // Several connections at once; a notification reaches the other one.
    let (a, b) = (platform::connect().unwrap(), platform::connect().unwrap());
    assert_eq!(
        call(&a, "hello", json!({ "protocol": 1 })).unwrap()["name"],
        json!("Systems")
    );
    assert_eq!(
        call(&b, "status", json!({})).unwrap()["os"],
        json!("windows")
    );
    call(&a, "set", json!({ "key": "history_days", "value": 9 })).unwrap();
    b.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut line = String::new();
    BufReader::new(&b).read_line(&mut line).unwrap();
    assert!(line.contains("\"changed\""), "{line}");

    // A second service ends at once.
    let second = env.command().arg("daemon").output().unwrap();
    assert!(second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));

    // Backup through the command line and the running service.
    let dir = env.root.join("backup");
    let out = env
        .command()
        .args(["backup", "export", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let format = std::fs::read_to_string(dir.join("settings/format.json")).unwrap();
    assert!(format.contains("\"windows\""), "{format}");
    call(&a, "set", json!({ "key": "history_days", "value": 3 })).unwrap();
    call(
        &a,
        "backup.import",
        json!({ "dir": dir, "groups": ["settings"] }),
    )
    .unwrap();
    assert_eq!(
        call(&a, "get", json!({})).unwrap()["values"]["history_days"],
        json!(9)
    );

    starts_through_shortcuts(&env, &a);

    assert_eq!(call(&a, "quit", json!({})).unwrap(), json!(true));
    let deadline = Instant::now() + Duration::from_secs(5);
    while service.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the service did not end");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Shortcuts of the user start through Systems and get their original back;
/// shared ones stay as they are. Files run before, output is kept.
fn starts_through_shortcuts(env: &Env, c: &Stream) {
    const MENU: &str = r"Microsoft\Windows\Start Menu\Programs";
    const CMD: &str = r"C:\windows\system32\cmd.exe";
    let link = |p: &std::path::Path| {
        let s = Shortcut::open(p).unwrap();
        (s.target().to_lowercase(), s.arguments())
    };
    let own = env
        .root
        .join("roaming")
        .join(MENU)
        .join("Games")
        .join("Own.lnk");
    let shared = env.root.join("shared").join(MENU).join("Shared.lnk");
    let copy = env.root.join("roaming").join(MENU).join("Shared.lnk");
    for p in [&own, &shared] {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        Shortcut::open(p)
            .unwrap()
            .save(p, CMD, "/c \"a b\"")
            .unwrap();
    }
    let original = link(&own);
    call(
        c,
        "systems.programs.add",
        json!({ "name": "Cmd", "windows": { "exe": CMD } }),
    )
    .unwrap();
    let log = env.root.join("order.txt");
    let script = env.root.join("before.bat");
    std::fs::write(
        &script,
        format!(
            "@echo script %TUXHUB_SYSTEMS_EVENT%>> \"{}\"\r\n",
            log.display()
        ),
    )
    .unwrap();
    call(
        c,
        "systems.files.add",
        json!({ "automation_id": "b", "paths": [script] }),
    )
    .unwrap();
    let save = |id: &str, rule: Value| {
        let mut a = json!({ "id": id, "name": id, "enabled": true });
        a.as_object_mut()
            .unwrap()
            .extend(rule.as_object().unwrap().clone());
        call(c, "systems.automations.save", json!({ "automation": a })).unwrap();
    };
    save(
        "b",
        json!({ "when": { "triggers": [{ "type": "program", "program": "cmd", "event": "before_start" }], "actions": [{ "type": "run_file", "file": "before.bat" }] } }),
    );
    save(
        "o",
        json!({ "while": { "keep": [{ "type": "capture_output", "program": "cmd" }] } }),
    );
    for p in [&own, &copy] {
        let (target, arguments) = link(p);
        assert!(target.ends_with("tuxhub-systems.exe"), "{target}");
        assert_eq!(
            arguments.to_lowercase(),
            format!("launch cmd -- \"{}\" /c \"a b\"", CMD.to_lowercase())
        );
    }
    assert_eq!(link(&shared), original, "shared shortcuts stay");
    std::thread::sleep(Duration::from_millis(1500));
    let out = env
        .command()
        .args(["launch", "cmd", "--", CMD, "/c", "echo", "hello"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().trim(),
        "script before_start"
    );
    let kept = call(c, "systems.programs.output", json!({ "id": "cmd" })).unwrap();
    assert_eq!(kept["output"].as_str().unwrap().trim(), "hello");
    for id in ["b", "o"] {
        call(c, "systems.automations.delete", json!({ "id": id })).unwrap();
    }
    assert_eq!(link(&own), original);
    assert!(!copy.exists() && shared.exists());
}

/// The helper answers only listed users and only valid rules. The firewall
/// itself needs a real Windows.
#[test]
fn the_helper_checks_users_and_rules() {
    let env = Env::new("helper");
    let dir = env.root.join("programs").join("tuxhub-systems-helper");
    std::fs::create_dir_all(&dir).unwrap();
    let users = dir.join("users.txt");
    std::fs::write(&users, platform::own_sid_string().unwrap()).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tuxhub-systems-helper"));
    cmd.arg("console").arg(&dir);
    let _helper = Kill(cmd.spawn().unwrap());
    let ask = |line: &str| -> String {
        use std::os::windows::fs::OpenOptionsExt;
        let end = Instant::now() + Duration::from_secs(10);
        let pipe = loop {
            match std::fs::OpenOptions::new()
                .access_mode(0x0012_019B)
                .open(r"\\.\pipe\tuxhub-systems-helper")
            {
                Ok(p) => break p,
                Err(e) => assert!(Instant::now() < end, "{e}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        (&pipe).write_all(format!("{line}\n").as_bytes()).unwrap();
        let mut answer = String::new();
        BufReader::new(&pipe).read_line(&mut answer).unwrap();
        answer
    };
    let rule = |program: &str, mode: &str| {
        json!({ "command": "net.apply", "rules": [{ "key": "a", "mode": mode, "programs": [program] }] }).to_string()
    };
    let status = ask(r#"{"command":"status"}"#);
    assert!(status.contains("\"protocol\":1"), "{status}");
    assert!(ask(r#"{"command":"run"}"#).contains("invalid request"));
    for bad in ["relative.exe", r"C:\*.exe", r"\\host\x.exe", r"C:\a.txt"] {
        assert!(ask(&rule(bad, "block")).contains("invalid rules"), "{bad}");
    }
    assert!(ask(&rule(r"C:\a b\x.exe", "count")).contains("invalid rules"));
    let valid = ask(&rule(r"C:\a b\x.exe", "block"));
    assert!(
        !valid.contains("invalid") && !valid.contains("not allowed"),
        "{valid}"
    );
    std::fs::write(&users, "S-1-5-21-1").unwrap();
    assert!(ask(r#"{"command":"status"}"#).contains("not allowed"));
}
