//! The service on Windows: named pipe, single instance and backups, with
//! their own APPDATA and LOCALAPPDATA folders. Runs under Wine on Linux.
#![cfg(windows)]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tuxhub_systems::platform::{self, Stream};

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

    assert_eq!(call(&a, "quit", json!({})).unwrap(), json!(true));
    let deadline = Instant::now() + Duration::from_secs(5);
    while service.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the service did not end");
        std::thread::sleep(Duration::from_millis(50));
    }
}
