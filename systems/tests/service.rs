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

/// Randfall 5: a copy installed with the former `install` is removed by
/// `migrate-standalone` of the copy tuxhub ships; its running service stops,
/// the settings stay and the new service then owns launcher and login start.
#[test]
fn migrate_standalone_removes_the_former_installation() {
    let env = Env::new("migrate");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let (data, config) = (env.root.join("data"), env.root.join("config"));
    let place = |dir: &std::path::Path| {
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::copy(common::EXE, dir.join("tuxhub-systems")).unwrap();
        std::fs::copy(repo.join("tuxhub.toml"), dir.join("tuxhub.toml")).unwrap();
        std::fs::copy(repo.join("assets/icon.svg"), dir.join("assets/icon.svg")).unwrap();
        dir.join("tuxhub-systems")
    };
    let old = place(&data.join("tuxhub-systems/app"));
    let new = place(&env.root.join("hub-data/tools/systems/files"));
    let registration = data.join("tuxhub/apps/systems.toml");
    std::fs::create_dir_all(registration.parent().unwrap()).unwrap();
    std::fs::write(
        &registration,
        format!(
            "id = \"systems\"\npath = {}\n",
            serde_json::to_string(&old.parent().unwrap().to_string_lossy()).unwrap()
        ),
    )
    .unwrap();
    let link = env.root.join("home/.local/bin/tuxhub-systems");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&old, &link).unwrap();

    // The old service runs and writes launcher and login start for itself.
    let mut service = common::Guard(env.command_at(&old).arg("daemon").spawn().unwrap());
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let launcher = data.join("applications/io.github.sirsnolte.TuxhubSystems.desktop");
    while std::os::unix::net::UnixStream::connect(env.socket()).is_err() || !launcher.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the old service did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // Settings the user made with the old copy stay.
    env.connect()
        .call("set", json!({ "key": "history_days", "value": 7 }))
        .unwrap();
    let settings = std::fs::read(env.config_file()).unwrap();

    let out = env
        .command_at(&new)
        .arg("migrate-standalone")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        service.exits_within(Duration::from_secs(5)).is_some(),
        "the old service still runs"
    );
    let unit = config.join("systemd/user/tuxhub-systems.service");
    for path in [
        old.parent().unwrap(),
        &registration,
        &link,
        &launcher,
        &unit,
    ] {
        assert!(
            std::fs::symlink_metadata(path).is_err(),
            "{} stays",
            path.display()
        );
    }
    assert_eq!(std::fs::read(env.config_file()).unwrap(), settings);

    // The new service points launcher and login start to itself.
    let _new_service = common::Guard(env.command_at(&new).arg("daemon").spawn().unwrap());
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !unit.exists() || !launcher.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the new service wrote no launcher"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    for file in [&launcher, &unit] {
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.contains(&*new.to_string_lossy()), "{text}");
    }

    // A second run finds nothing to do.
    let out = env
        .command_at(&new)
        .arg("migrate-standalone")
        .output()
        .unwrap();
    assert!(out.status.success() && out.stdout.is_empty());
}

/// Randfall 6: a broken registration stays and is reported.
#[test]
fn migrate_standalone_keeps_a_broken_registration() {
    let env = Env::new("migrate-broken");
    let registration = env.root.join("data/tuxhub/apps/systems.toml");
    std::fs::create_dir_all(registration.parent().unwrap()).unwrap();
    std::fs::write(&registration, "id = \"systems\"\npath = [\n").unwrap();
    let (ok, _, err) = env.run(&["migrate-standalone"]);
    assert!(ok, "{err}");
    assert!(err.contains("Kept the registration"), "{err}");
    assert_eq!(
        std::fs::read_to_string(&registration).unwrap(),
        "id = \"systems\"\npath = [\n"
    );
}

/// Randfall 10: without tuxhub, starting Systems without a command fails
/// with a message instead of opening a window.
#[test]
fn without_a_command_and_without_tuxhub_it_fails() {
    let env = Env::new("no-hub");
    let out = env
        .command()
        .env("PATH", env.root.join("empty"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("tuxhub was not found"));
}

/// Without a command, Systems starts tuxhub on its System page.
#[test]
fn without_a_command_it_opens_the_system_page_of_tuxhub() {
    let env = Env::new("open-hub");
    let bin = env.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let called = env.root.join("called");
    let hub = bin.join("tuxhub");
    std::fs::write(
        &hub,
        format!("#!/bin/sh\necho \"$@\" > '{}'\n", called.display()),
    )
    .unwrap();
    std::fs::set_permissions(&hub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = env.command().env("PATH", &bin).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !called.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "tuxhub was not started"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(std::fs::read_to_string(&called).unwrap(), "--page system\n");
}

/// Once tuxhub is removed, the copy it put in place no longer starts at
/// login: `daemon` takes back its login start and launcher and ends, while
/// settings and history stay. A reinstalled tuxhub writes both again.
#[test]
fn without_tuxhub_the_service_takes_back_its_login_start() {
    let env = Env::new("no-tuxhub");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let (data, config) = (env.root.join("data"), env.root.join("config"));
    let copy = env.root.join("hub-data/tools/systems/files");
    std::fs::create_dir_all(copy.join("assets")).unwrap();
    std::fs::copy(common::EXE, copy.join("tuxhub-systems")).unwrap();
    std::fs::copy(repo.join("tuxhub.toml"), copy.join("tuxhub.toml")).unwrap();
    std::fs::copy(repo.join("assets/icon.svg"), copy.join("assets/icon.svg")).unwrap();
    let hub = env.root.join("opt/tuxhub");
    std::fs::create_dir_all(hub.parent().unwrap()).unwrap();
    std::fs::write(&hub, "").unwrap();
    std::fs::write(copy.join("hub-exe"), hub.to_string_lossy().as_bytes()).unwrap();
    let empty_path = env.root.join("empty-path");
    std::fs::create_dir_all(&empty_path).unwrap();
    let exe = copy.join("tuxhub-systems");

    // With tuxhub the service runs and writes launcher and login start.
    let launcher = data.join("applications/io.github.sirsnolte.TuxhubSystems.desktop");
    let unit = config.join("systemd/user/tuxhub-systems.service");
    let wants = config.join("systemd/user/default.target.wants/tuxhub-systems.service");
    {
        let _service = common::Guard(
            env.command_at(&exe)
                .env("PATH", &empty_path)
                .arg("daemon")
                .spawn()
                .unwrap(),
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::os::unix::net::UnixStream::connect(env.socket()).is_err() || !unit.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the service did not start"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        env.connect()
            .call("set", json!({ "key": "history_days", "value": 7 }))
            .unwrap();
        env.connect().call("quit", json!({})).ok();
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(launcher.exists() && unit.exists() && wants.exists());
    let settings = std::fs::read_to_string(config.join("tuxhub-systems/config.json")).unwrap();

    // tuxhub is removed: the next start at login ends at once.
    std::fs::remove_file(&hub).unwrap();
    let out = env
        .command_at(&exe)
        .env("PATH", &empty_path)
        .arg("daemon")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for path in [&launcher, &unit, &wants] {
        assert!(
            std::fs::symlink_metadata(path).is_err(),
            "{} stays",
            path.display()
        );
    }
    assert!(
        std::os::unix::net::UnixStream::connect(env.socket()).is_err(),
        "the service still runs"
    );
    assert_eq!(
        std::fs::read_to_string(config.join("tuxhub-systems/config.json")).unwrap(),
        settings
    );
}

/// `package-remove` refuses to run without root and changes nothing. The
/// test never runs it as root: that would remove the real helper.
#[test]
fn package_remove_refuses_without_root() {
    // SAFETY: geteuid cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        panic!("run the tests as a normal user: package-remove would remove the real helper");
    }
    let env = Env::new("package-remove");
    let (ok, _, err) = env.run(&["package-remove"]);
    assert!(!ok);
    assert!(err.contains("must run as root"), "{err}");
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
}

/// The running program `name`, as soon as it is listed.
fn wait_active(c: &mut common::Conn, name: &str) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    loop {
        let r = c.call("systems.programs.active", json!({})).unwrap();
        let list = r["programs"].as_array().unwrap();
        if let Some(p) = list.iter().find(|p| p["name"] == name) {
            return p.clone();
        }
        assert!(std::time::Instant::now() < deadline, "{name} is not listed");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// 0.3.0: running programs are listed without adding them and can be
/// watched from there.
#[test]
fn running_programs_are_listed_and_can_be_watched() {
    let env = Env::new("active");
    // A program with a menu entry, and one without.
    let menu = env.root.join("data/applications");
    std::fs::create_dir_all(&menu).unwrap();
    let file = |name: &str| {
        let exe = env.root.join(name);
        // `cp` writes the file, not this process: a program another test
        // starts meanwhile would inherit the open file ("Text file busy").
        let cp = std::process::Command::new("cp")
            .arg("/usr/bin/sleep")
            .arg(&exe)
            .status();
        assert!(cp.unwrap().success());
        exe
    };
    let (app, service) = (file("tsy-app"), file("tsy-service"));
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Tsy App\nExec={}\n",
        app.display()
    );
    std::fs::write(menu.join("tsy-app.desktop"), entry).unwrap();
    let start = |exe: &std::path::Path| std::process::Command::new(exe).arg("60").spawn().unwrap();
    let (mut a, mut s) = (start(&app), start(&service));
    let _service = env.daemon();
    let mut c = env.connect();

    let p = wait_active(&mut c, "Tsy App");
    assert_eq!(
        (&p["id"], &p["app"], &p["live"], &p["watched"]),
        (
            &json!("live:app:tsy-app"),
            &json!(true),
            &json!(true),
            &json!(false)
        )
    );
    let id = json!({ "id": p["id"] });
    let page = c.call("systems.programs.get", id.clone()).unwrap();
    assert_eq!(page["location"], json!(app));
    assert_eq!(page["processes"][0]["pid"], json!(a.id()));
    c.call("systems.programs.show", id.clone()).unwrap();
    let none = c.call("systems.programs.list", json!({})).unwrap();
    assert_eq!(none["programs"], json!([]), "looking adds nothing");

    // Services in the background are shown, but never closed.
    let background = wait_active(&mut c, "tsy-service");
    assert_eq!(background["app"], json!(false));
    c.call("systems.programs.stop", json!({ "id": background["id"] }))
        .unwrap_err();
    assert!(s.try_wait().unwrap().is_none());

    // Watched: the same program, now with an entry of its own.
    let watched = c.call("systems.programs.watch", id.clone()).unwrap();
    let program = watched["program"]["id"].as_str().unwrap().to_string();
    wait_state(&mut c, &program, "running");
    let p = wait_active(&mut c, "Tsy App");
    assert_eq!((&p["id"], &p["watched"]), (&json!(program), &json!(true)));

    // An automation keeps it watched.
    let off = json!({ "id": program, "on": false });
    let rule = json!({ "automation": { "id": "pin-it", "name": "Pin", "enabled": true, "mode": "single",
        "while": { "conditions": [], "keep": [{ "type": "pin", "program": program }] } } });
    let saved = c.call("systems.automations.save", rule).unwrap();
    let e = c.call("systems.programs.watch", off.clone()).unwrap_err();
    assert_eq!(e["field"], json!("on"));
    let rule = saved["automation"]["id"].clone();
    c.call("systems.automations.delete", json!({ "id": rule }))
        .unwrap();
    c.call("systems.programs.watch", off).unwrap();
    assert_eq!(wait_active(&mut c, "Tsy App")["live"], json!(true));

    c.call("systems.programs.stop", id).unwrap();
    a.wait().unwrap();
    s.kill().unwrap();
    s.wait().unwrap();
}

/// Apps of the tuxhub sidebar are only listed while they run, unless they
/// are watched.
#[test]
fn sidebar_apps_are_watched_on_request() {
    let env = Env::new("sidebar");
    let _service = env.daemon();
    let mut c = env.connect();
    let app = json!({ "key": "app.flatpak.org.example.App", "name": "Example", "command": [] });
    let apps = json!({ "apps": [app] });
    c.call("hub.apps", apps.clone()).unwrap();
    let mut watched = || {
        let r = c.call("systems.programs.list", json!({})).unwrap();
        r["programs"][0]["watched"].clone()
    };
    assert_eq!(watched(), json!(false));
    // Adding it by hand does not list it twice.
    let new = json!({ "name": "Example", "linux": { "flatpak": "org.example.App" } });
    let mut c2 = env.connect();
    let r = c2.call("systems.programs.add", new).unwrap();
    assert_eq!(r["new"], json!(false));
    assert_eq!(watched(), json!(true));
    c2.call("hub.apps", apps).unwrap();
    assert_eq!(watched(), json!(true), "the sidebar keeps the choice");
    let off = json!({ "id": r["program"]["id"], "on": false });
    c2.call("systems.programs.watch", off).unwrap();
    assert_eq!(watched(), json!(false));
}

/// 0.3.0: "Optimize" only runs points it listed, and switches autostart
/// entries without deleting them.
#[test]
fn optimize_checks_first_and_runs_known_points() {
    let env = Env::new("optimize");
    let thumbs = env.root.join("home/.cache/thumbnails");
    let autostart = env.root.join("config/autostart");
    std::fs::create_dir_all(&thumbs).unwrap();
    std::fs::create_dir_all(&autostart).unwrap();
    std::fs::write(thumbs.join("a.png"), vec![1; 2 << 20]).unwrap();
    let entry = autostart.join("a.desktop");
    std::fs::write(&entry, "[Desktop Entry]\nName=A\nExec=a\n").unwrap();
    let _service = env.daemon();
    let mut c = env.connect();
    let run = json!({ "ids": ["caches"] });
    c.call("systems.optimize.run", run.clone()).unwrap_err();

    let wait = |c: &mut common::Conn| loop {
        let r = c.call("systems.optimize.result", json!({})).unwrap();
        if r["job"].is_null() {
            return r;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    c.call("systems.optimize.check", json!({})).unwrap();
    let r = wait(&mut c);
    let caches = &r["points"][0];
    assert_eq!(
        (&caches["id"], &caches["state"]),
        (&json!("caches"), &json!("todo"))
    );
    c.call("systems.optimize.run", run).unwrap();
    let r = wait(&mut c);
    assert_eq!(
        (&r["results"]["caches"], &r["points"][0]["state"]),
        (&json!("done"), &json!("ok"))
    );
    assert!(!thumbs.join("a.png").exists());

    let off = json!({ "file": "a.desktop", "on": false });
    let r = c.call("systems.optimize.autostart", off).unwrap();
    assert_eq!(r["entries"][0]["on"], json!(false));
    assert!(std::fs::read_to_string(&entry).unwrap().contains("Exec=a"));
    for file in ["../a.desktop", "a", "missing.desktop"] {
        let bad = json!({ "file": file, "on": true });
        c.call("systems.optimize.autostart", bad).unwrap_err();
    }
}

/// Randfall 13: the helper of Systems 0.6.0 serves the service of tuxhub
/// 0.18.0, because the helper speaks the same protocol: Systems compares the
/// protocol, not the version, and calls only an older protocol outdated.
#[test]
fn a_helper_of_an_older_version_with_the_same_protocol_is_ready() {
    use std::io::{BufRead, BufReader};
    let env = Env::new("old-helper");
    for (protocol, state) in [(1, "ready"), (0, "outdated")] {
        let socket = env.root.join("no-helper");
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        let fake = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let answer = json!({ "result": { "protocol": protocol, "version": "0.6.0" } });
            writeln!(&stream, "{answer}").unwrap();
            line
        });
        let (ok, out, err) = env.run(&["helper", "status"]);
        assert!(ok, "{err}");
        assert_eq!(out.trim(), state);
        assert!(fake.join().unwrap().contains("status"));
    }
}

/// Without an open page and without an automation that waits for something,
/// the service measures rarely; an open page gets values at once and at the
/// chosen interval.
#[test]
fn measures_rarely_while_nobody_looks() {
    let env = Env::new("pace");
    let _daemon = env.daemon();
    let mut c = env.connect();
    std::thread::sleep(Duration::from_millis(500));
    let mut times = std::collections::BTreeSet::new();
    for _ in 0..16 {
        let o = c.call("systems.overview", json!({})).unwrap();
        times.insert(o["values"]["ts"].as_i64().unwrap());
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(times.len() <= 2, "{} measurements in 4 s", times.len());
    assert!(times.iter().all(|t| *t > 0), "no measurement at the start");

    c.call("systems.subscribe", json!({ "subjects": ["cpu"] }))
        .unwrap();
    for _ in 0..3 {
        c.next_note("samples", Duration::from_millis(1500))
            .expect("no measurement within 1.5 s");
    }
}
