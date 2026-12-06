//! The background service and its live interface (Linux), run as separate
//! processes with their own XDG folders, so nothing touches the real session.
#![cfg(unix)]

mod common;

use common::Env;
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::time::Duration;

#[test]
fn answers_the_live_protocol() {
    let env = Env::new("protocol");
    let _service = env.daemon();
    let mut c = env.connect();
    let hello = c.hello();
    assert_eq!(hello["protocol"], json!(1));
    assert_eq!(hello["name"], json!("Systems"));
    assert_eq!(hello["version"], json!(env!("CARGO_PKG_VERSION")));
    assert!(c.call("hello", json!({ "protocol": 2 })).is_err());

    let de = c.call("schema", json!({ "locale": "de" })).unwrap();
    assert_eq!(de["sections"][0]["label"], json!("Allgemein"));
    let fr = c.call("schema", json!({ "locale": "fr" })).unwrap();
    assert_eq!(fr["sections"][0]["label"], json!("General"));

    let values = c.call("get", json!({})).unwrap();
    assert_eq!(
        values,
        json!({ "values": { "sample_interval_ms": 1000, "history_days": 30, "start_at_login": true } })
    );
    assert_eq!(
        c.call("status", json!({})).unwrap()["state"],
        json!("running")
    );
    assert!(c.call("nope", json!({})).is_err());
}

/// The overview of a new profile is empty and says so.
#[test]
fn a_new_profile_has_an_empty_overview() {
    let env = Env::new("overview");
    let _service = env.daemon();
    let mut c = env.connect();
    let o = c.call("systems.overview", json!({})).unwrap();
    assert_eq!(
        (&o["programs"], &o["automations"], &o["first_run"]),
        (&json!(0), &json!(0), &json!(true))
    );
}

#[test]
fn socket_and_folder_are_private() {
    let env = Env::new("modes");
    let _service = env.daemon();
    let dir = std::fs::metadata(env.socket().parent().unwrap()).unwrap();
    let sock = std::fs::metadata(env.socket()).unwrap();
    assert_eq!(dir.permissions().mode() & 0o777, 0o700);
    assert_eq!(sock.permissions().mode() & 0o777, 0o600);
}

/// Edge case 26: a second service ends at once, and the command line talks
/// to the first one.
#[test]
fn a_second_service_ends_and_keeps_the_socket() {
    let env = Env::new("second");
    let _service = env.daemon();
    let mut second = env.spawn_daemon();
    let status = second.exits_within(Duration::from_secs(5));
    assert!(status.is_some_and(|s| s.success()));
    let mut c = env.connect();
    assert_eq!(c.hello()["protocol"], json!(1));
    let (ok, out, _) = env.run(&["status"]);
    assert!(ok);
    assert!(out.contains("is running"), "{out}");
}

/// A socket file that nobody listens on is replaced.
#[test]
fn a_dead_socket_is_replaced() {
    let env = Env::new("dead");
    std::fs::create_dir_all(env.socket().parent().unwrap()).unwrap();
    drop(UnixListener::bind(env.socket()).unwrap());
    assert!(env.socket().exists());
    let _service = env.daemon();
    assert_eq!(env.connect().hello()["protocol"], json!(1));
}

/// A regular file or a symbolic link in place of the socket is never
/// removed; the service refuses to start.
#[test]
fn foreign_files_at_the_socket_path_are_kept() {
    for kind in ["file", "symlink"] {
        let env = Env::new(kind);
        std::fs::create_dir_all(env.socket().parent().unwrap()).unwrap();
        let target = env.root.join("target");
        std::fs::write(&target, "keep").unwrap();
        if kind == "file" {
            std::fs::write(env.socket(), "keep").unwrap();
        } else {
            std::os::unix::fs::symlink(&target, env.socket()).unwrap();
        }
        let mut service = env.spawn_daemon();
        let status = service
            .exits_within(Duration::from_secs(5))
            .expect("still running");
        assert!(!status.success(), "{kind}");
        let meta = std::fs::symlink_metadata(env.socket()).unwrap();
        assert_eq!(meta.file_type().is_symlink(), kind == "symlink");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }
}

/// Refused values name the field and change nothing.
#[test]
fn set_refuses_invalid_values() {
    let env = Env::new("refuse");
    let _service = env.daemon();
    let mut c = env.connect();
    c.hello();
    let before = c.call("config.get", json!({})).unwrap();
    for (key, value) in [
        ("nope", json!(1)),
        ("start_at_login", json!("yes")),
        ("history_days", json!(400)),
        ("sample_interval_ms", json!(10)),
    ] {
        let e = c
            .call("set", json!({ "key": key, "value": value }))
            .unwrap_err();
        assert_eq!(e["field"], json!(key), "{e}");
        assert!(e["message"].as_str().is_some_and(|m| !m.is_empty()));
    }
    assert_eq!(c.call("config.get", json!({})).unwrap(), before);
    assert!(!env.config_file().exists());
}

/// The connection that sets a value gets no `changed`, the others do; the
/// value is saved.
#[test]
fn set_notifies_the_other_connections() {
    let env = Env::new("set");
    let _service = env.daemon();
    let (mut a, mut b) = (env.connect(), env.connect());
    a.hello();
    b.hello();
    let applied = a
        .call("set", json!({ "key": "history_days", "value": 90 }))
        .unwrap();
    assert_eq!(applied, json!({ "value": 90 }));
    let changed = b.notes("changed", Duration::from_millis(500));
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0]["values"]["history_days"], json!(90));
    assert_eq!(b.notes("config", Duration::from_millis(10)).len(), 1);
    assert!(a.notes("changed", Duration::from_millis(300)).is_empty());
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(env.config_file()).unwrap()).unwrap();
    assert_eq!(saved["history_days"], json!(90));
}

/// A change from the window reaches every live connection.
#[test]
fn config_set_notifies_every_connection() {
    let env = Env::new("window");
    let _service = env.daemon();
    let (mut window, mut hub) = (env.connect(), env.connect());
    hub.hello();
    window
        .call("config.set", json!({ "sample_interval_ms": 2000 }))
        .unwrap();
    let changed = hub.notes("changed", Duration::from_millis(500));
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0]["values"]["sample_interval_ms"], json!(2000));
    assert_eq!(window.notes("changed", Duration::from_millis(300)).len(), 1);
    let e = window
        .call("config.set", json!({ "history_days": 0 }))
        .unwrap_err();
    assert_eq!(e["field"], json!("history_days"));
}

/// `quit` answers, ends the service and removes the socket.
#[test]
fn quit_removes_the_socket() {
    let env = Env::new("quit");
    let mut service = env.daemon();
    let mut c = env.connect();
    c.hello();
    assert_eq!(c.call("quit", json!({})).unwrap(), json!(true));
    assert!(service.exits_within(Duration::from_secs(5)).is_some());
    assert!(!env.socket().exists());
}

/// A line over 1 MiB, or one that is not a JSON object, closes only that
/// connection.
#[test]
fn invalid_lines_close_only_their_connection() {
    let env = Env::new("invalid");
    let _service = env.daemon();
    let mut other = env.connect();
    other.hello();
    for line in [
        format!(
            "{{\"id\":1,\"method\":\"status\",\"params\":\"{}\"}}",
            "x".repeat(1 << 20)
        ),
        "[1, 2]".to_string(),
        "not json".to_string(),
    ] {
        let mut bad = env.connect();
        let _ = bad.stream.write_all(format!("{line}\n").as_bytes());
        assert!(
            bad.read().is_none(),
            "{} kept open",
            &line[..line.len().min(20)]
        );
    }
    assert_eq!(
        other.call("get", json!({})).unwrap()["values"]["history_days"],
        json!(30)
    );
}

/// Edge case 24: a broken settings file does not stop the service.
#[test]
fn a_broken_settings_file_is_repaired() {
    let env = Env::new("broken");
    std::fs::create_dir_all(env.config_dir()).unwrap();
    std::fs::write(env.config_file(), "{ broken").unwrap();
    std::fs::write(env.config_dir().join("programs.json"), "[]").unwrap();
    let _service = env.daemon();
    let mut c = env.connect();
    assert_eq!(
        c.call("get", json!({})).unwrap()["values"]["history_days"],
        json!(30)
    );
    assert_eq!(
        c.call("systems.overview", json!({})).unwrap()["programs"],
        json!(0)
    );
}

/// `install` from a release folder sets up launcher, login start, command
/// link and the registration for tuxhub; the setting "Start at login"
/// changes the unit; `uninstall --purge` removes exactly that and the
/// settings.
#[test]
fn install_and_uninstall_without_tuxhub() {
    let env = Env::new("install");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let pkg = env.root.join("pkg");
    std::fs::create_dir_all(pkg.join("assets")).unwrap();
    std::fs::copy(common::EXE, pkg.join("tuxhub-systems")).unwrap();
    std::fs::copy(repo.join("tuxhub.toml"), pkg.join("tuxhub.toml")).unwrap();
    std::fs::copy(repo.join("assets/icon.svg"), pkg.join("assets/icon.svg")).unwrap();

    let out = env
        .command_at(&pkg.join("tuxhub-systems"))
        .arg("install")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let (home, data, config) = (
        env.root.join("home"),
        env.root.join("data"),
        env.root.join("config"),
    );
    let exe = data.join("tuxhub-systems/app/tuxhub-systems");
    let unit = config.join("systemd/user/tuxhub-systems.service");
    let wants = config.join("systemd/user/default.target.wants/tuxhub-systems.service");
    let launcher = data.join("applications/io.github.sirsnolte.TuxhubSystems.desktop");
    let icon = data.join("icons/hicolor/scalable/apps/io.github.sirsnolte.TuxhubSystems.svg");
    let registration = data.join("tuxhub/apps/systems.toml");
    let link = home.join(".local/bin/tuxhub-systems");
    assert!(exe.is_file());
    assert!(
        std::fs::read_to_string(&unit)
            .unwrap()
            .contains(&format!("ExecStart=\"{}\" daemon", exe.display()))
    );
    assert_eq!(std::fs::read_link(&wants).unwrap(), unit);
    assert!(
        std::fs::read_to_string(&launcher)
            .unwrap()
            .contains("Name=Systems")
    );
    assert!(icon.is_file());
    assert!(
        std::fs::read_to_string(&registration)
            .unwrap()
            .contains("id = \"systems\"")
    );
    assert_eq!(std::fs::read_link(&link).unwrap(), exe);

    // `install` started the service of the new installation.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::os::unix::net::UnixStream::connect(env.socket()).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "the service did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut c = env.connect();
    c.call("set", json!({ "key": "start_at_login", "value": false }))
        .unwrap();
    assert!(!unit.exists() && std::fs::symlink_metadata(&wants).is_err());
    c.call("set", json!({ "key": "start_at_login", "value": true }))
        .unwrap();
    assert!(unit.is_file());
    drop(c);

    let out = env
        .command_at(&exe)
        // Never asks for the password to remove a real helper.
        .env("PATH", "/nonexistent")
        .args(["uninstall", "--purge"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for path in [&unit, &wants, &launcher, &icon, &registration, &link, &exe] {
        assert!(
            std::fs::symlink_metadata(path).is_err(),
            "{}",
            path.display()
        );
    }
    assert!(!config.join("tuxhub-systems").exists());
    assert!(std::os::unix::net::UnixStream::connect(env.socket()).is_err());
}

/// M2: hardware list and details, live values for subscribers, history,
/// events and the `specs` command.
#[test]
fn hardware_live_values_and_history() {
    let env = Env::new("hardware");
    let _service = env.daemon();
    let mut c = env.connect();
    let items = c.call("systems.hardware.list", json!({})).unwrap()["items"].clone();
    let kinds: Vec<&str> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert!(
        kinds.contains(&"cpu") && kinds.contains(&"ram"),
        "{kinds:?}"
    );
    let cpu = c
        .call("systems.hardware.get", json!({ "id": "cpu" }))
        .unwrap();
    assert_eq!(cpu["item"]["subject"], json!("cpu"));
    let e = c
        .call("systems.hardware.get", json!({ "id": "nope" }))
        .unwrap_err();
    assert_eq!(e["field"], json!("id"));

    // Subscribers get the values of their subjects every sample.
    c.call("systems.subscribe", json!({ "subjects": ["cpu"] }))
        .unwrap();
    c.next_note("samples", Duration::from_secs(3))
        .expect("no samples");
    let last = &c
        .next_note("samples", Duration::from_secs(3))
        .expect("no samples");
    assert!(last["values"]["cpu"]["usage"].is_number(), "{last}");
    assert!(last["values"].get("ram").is_none());
    let e = c
        .call("systems.subscribe", json!({ "subjects": "cpu" }))
        .unwrap_err();
    assert_eq!(e["field"], json!("subjects"));
    c.call("systems.unsubscribe", json!({})).unwrap();

    let now = last["ts"].as_i64().unwrap();
    let points = c
        .call(
            "systems.history.query",
            json!({ "subject": "cpu", "metric": "usage", "from": now - 60_000, "to": now }),
        )
        .unwrap();
    assert!(!points["points"].as_array().unwrap().is_empty());
    let e = c
        .call(
            "systems.history.query",
            json!({ "subject": "cpu", "metric": "usage", "from": now, "to": now - 1 }),
        )
        .unwrap_err();
    assert_eq!(e["field"], json!("from"));

    let events = c.call("systems.events.query", json!({})).unwrap();
    assert!(
        events["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "service-started")
    );
    let overview = c.call("systems.overview", json!({})).unwrap();
    assert!(
        overview["values"]["values"]["cpu"].is_object(),
        "{overview}"
    );
    assert!(overview["warnings"].is_array());

    let (ok, out, _) = env.run(&["specs"]);
    assert!(
        ok && out.contains("[cpu]") && out.contains("kernel"),
        "{out}"
    );
    let (ok, out, _) = env.run(&["specs", "--json"]);
    let json: Value = serde_json::from_str(&out).unwrap();
    assert!(ok && json["items"].is_array());
}

/// Polls `systems.programs.list` until `program` has `state`.
fn wait_state(c: &mut common::Conn, program: &str, state: &str) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    loop {
        let list = c.call("systems.programs.list", json!({})).unwrap();
        let p = list["programs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == program)
            .cloned()
            .unwrap();
        if p["state"] == state {
            return p;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{program} is {}, not {state}",
            p["state"]
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// M3: adding programs, detecting their start and end, runs, stopping,
/// sidebar apps and dropped files.
#[test]
fn programs_are_detected_and_their_runs_kept() {
    let env = Env::new("programs");
    let _service = env.daemon();
    let mut c = env.connect();
    // A unique program file, so no other process of the machine matches.
    let exe = env.root.join("tsy-sleeper");
    std::fs::copy("/usr/bin/sleep", &exe).unwrap();
    let exe_text = exe.to_str().unwrap();
    let added = c
        .call(
            "systems.programs.add",
            json!({ "name": "Sleeper", "linux": { "exe": exe_text }, "command": [exe_text, "30"] }),
        )
        .unwrap();
    assert_eq!(added["new"], json!(true));
    let id = added["program"]["id"].as_str().unwrap().to_string();
    let again = c
        .call(
            "systems.programs.add",
            json!({ "name": "Other", "linux": { "exe": exe_text } }),
        )
        .unwrap();
    assert_eq!(
        (again["new"].clone(), again["program"]["id"].clone()),
        (json!(false), json!(id))
    );
    let e = c
        .call(
            "systems.programs.add",
            json!({ "name": "X", "linux": { "exe": "relative" } }),
        )
        .unwrap_err();
    assert_eq!(e["field"], json!("linux"));
    assert!(env.config_dir().join("programs.json").is_file());
    wait_state(&mut c, &id, "stopped");

    // Started through Systems: detected, with a run and an event.
    c.call("systems.programs.start", json!({ "id": id }))
        .unwrap();
    let p = wait_state(&mut c, &id, "running");
    assert_eq!(p["processes"], json!(1));
    let details = c.call("systems.programs.get", json!({ "id": id })).unwrap();
    assert_eq!(details["runs"][0]["end"], Value::Null);
    assert_eq!(details["processes"][0]["own"], json!(true));

    c.call("systems.programs.stop", json!({ "id": id }))
        .unwrap();
    wait_state(&mut c, &id, "stopped");
    let details = c.call("systems.programs.get", json!({ "id": id })).unwrap();
    assert_eq!(details["runs"][0]["how"], json!("exit"));
    let kinds: Vec<Value> = details["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].clone())
        .collect();
    assert!(
        kinds.contains(&json!("program-started")) && kinds.contains(&json!("program-exited")),
        "{kinds:?}"
    );

    // Edge case 4: the program file is gone.
    std::fs::remove_file(&exe).unwrap();
    wait_state(&mut c, &id, "not-found");

    // Sidebar apps, edge case 25.
    let apps = json!({ "apps": [{ "key": "app.flatpak.org.example.App", "name": "Example", "source": "flatpak", "command": [] }] });
    c.call("hub.apps", apps).unwrap();
    let list = c.call("systems.programs.list", json!({})).unwrap();
    let example = list["programs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Example")
        .unwrap()
        .clone();
    assert_eq!(example["origin"], json!("tuxhub"));
    c.call("hub.apps", json!({ "apps": [] })).unwrap();
    let list = c.call("systems.programs.list", json!({})).unwrap();
    assert!(
        list["programs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["origin"] == "removed-from-tuxhub")
    );

    // Dropped files.
    let e = c
        .call(
            "systems.programs.add_file",
            json!({ "path": env.root.to_str().unwrap() }),
        )
        .unwrap_err();
    assert_eq!(
        (e["field"].clone(), e["message"].clone()),
        (json!("path"), json!("files.not-a-file"))
    );
    let candidates = c
        .call("systems.programs.candidates", json!({ "query": "" }))
        .unwrap();
    assert!(!candidates["candidates"].as_array().unwrap().is_empty());

    c.call("systems.programs.remove", json!({ "id": id }))
        .unwrap();
    assert!(c.call("systems.programs.get", json!({ "id": id })).is_err());
    let top = c
        .call("systems.programs.top", json!({ "by": "ram" }))
        .unwrap();
    assert!(!top["top"].as_array().unwrap().is_empty());
}
