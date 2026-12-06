//! Automations in the running service: events, scripts, loop protection
//! and the methods of the interface.
#![cfg(unix)]

mod common;

use common::{Conn, Env};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !ok() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A program file of its own, so no other process of the machine matches.
fn sleeper(env: &Env, c: &mut Conn) -> (PathBuf, String) {
    let exe = env.root.join("tsy-auto");
    std::fs::copy("/usr/bin/sleep", &exe).unwrap();
    let p = c
        .call(
            "systems.programs.add",
            json!({ "name": "Sleeper", "linux": { "exe": exe }, "command": [exe, "30"] }),
        )
        .unwrap();
    (exe, p["program"]["id"].as_str().unwrap().into())
}

fn script(env: &Env, name: &str, text: &str) -> PathBuf {
    let path = env.root.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn save(c: &mut Conn, id: &str, triggers: Value, actions: Value) -> Value {
    c.call("systems.automations.save", json!({ "automation": {
        "id": id, "name": id, "enabled": true, "when": { "triggers": triggers, "actions": actions } } }))
        .unwrap()
}

fn events(c: &mut Conn, id: &str) -> Vec<Value> {
    let e = c
        .call(
            "systems.events.query",
            json!({ "subject": format!("auto:{id}"), "limit": 100 }),
        )
        .unwrap();
    e["events"].as_array().unwrap().clone()
}

fn add_file(c: &mut Conn, id: &str, path: &Path) -> Result<Value, Value> {
    c.call(
        "systems.files.add",
        json!({ "automation_id": id, "paths": [path] }),
    )
}

/// End-to-end check 2 of the specification.
#[test]
fn a_script_runs_after_a_program_started() {
    let env = Env::new("auto-start");
    let _service = env.daemon();
    let mut c = env.connect();
    let (exe, program) = sleeper(&env, &mut c);
    let marker = env.root.join("marker");
    let s = script(
        &env,
        "mark.sh",
        &format!(
            "echo \"$TUXHUB_SYSTEMS_EVENT $TUXHUB_SYSTEMS_PROGRAM $TUXHUB_SYSTEMS_PID\" > '{}'; echo done",
            marker.display()
        ),
    );
    assert_eq!(
        add_file(&mut c, "mark", &s).unwrap()["files"][0]["name"],
        json!("mark.sh")
    );
    std::fs::remove_file(&s).unwrap();
    save(
        &mut c,
        "mark",
        json!([{ "type": "program", "program": program, "event": "started" }]),
        json!([{ "type": "run_file", "file": "mark.sh" }]),
    );

    // Wait until the stopped program was seen once, then start it.
    c.call("systems.subscribe", json!({ "subjects": ["cpu"] }))
        .unwrap();
    for _ in 0..2 {
        c.next_note("samples", Duration::from_secs(3)).unwrap();
    }
    c.call("systems.unsubscribe", json!({})).unwrap();
    let started = Instant::now();
    let mut child = std::process::Command::new(&exe).arg("20").spawn().unwrap();
    wait_for("marker", || {
        std::fs::read_to_string(&marker).is_ok_and(|t| t.ends_with('\n'))
    });
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap().trim(),
        format!("started {program} {}", child.id())
    );
    child.kill().unwrap();
    child.wait().unwrap();
    wait_for("event", || {
        events(&mut c, "mark")
            .iter()
            .any(|e| e["kind"] == "automation-finished")
    });
    let script = events(&mut c, "mark")
        .into_iter()
        .find(|e| e["kind"] == "script")
        .unwrap();
    assert_eq!(
        (
            script["data"]["code"].clone(),
            script["data"]["output"].clone()
        ),
        (json!(0), json!("done\n"))
    );
}

/// A program that already runs when the service starts did not just start.
#[test]
fn running_programs_do_not_fire_when_the_service_starts() {
    let env = Env::new("auto-running");
    let service = env.daemon();
    let mut c = env.connect();
    let (exe, program) = sleeper(&env, &mut c);
    save(
        &mut c,
        "a",
        json!([{ "type": "program", "program": program, "event": "started" }]),
        json!([{ "type": "log", "text": "x" }]),
    );
    save(
        &mut c,
        "login",
        json!([{ "type": "login" }]),
        json!([{ "type": "log", "text": "hello" }]),
    );
    c.call("quit", json!({})).unwrap();
    drop(service);
    let mut child = std::process::Command::new(&exe).arg("20").spawn().unwrap();
    let _service = env.daemon();
    let mut c = env.connect();
    wait_for("login", || {
        events(&mut c, "login")
            .iter()
            .any(|e| e["kind"] == "automation-log")
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert!(events(&mut c, "a").is_empty());
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn modes_failures_and_loops() {
    let env = Env::new("auto-modes");
    let _service = env.daemon();
    let mut c = env.connect();
    let run = |c: &mut Conn, id: &str| c.call("systems.automations.run", json!({ "id": id }));
    // Single: a second run is skipped while the first one waits.
    save(
        &mut c,
        "slow",
        json!([{ "type": "manual" }]),
        json!([{ "type": "wait", "seconds": 30 }]),
    );
    assert_eq!(run(&mut c, "slow").unwrap(), json!({ "started": true }));
    assert_eq!(run(&mut c, "slow").unwrap(), json!({ "started": false }));
    let list = c.call("systems.automations.list", json!({})).unwrap();
    assert_eq!(list["automations"][0]["running"], json!(true));
    // A failing script is an event and ends the run before the next action.
    let s = script(&env, "bad.sh", "exit 7");
    add_file(&mut c, "bad", &s).unwrap();
    save(
        &mut c,
        "bad",
        json!([{ "type": "manual" }]),
        json!([{ "type": "run_file", "file": "bad.sh" }, { "type": "log", "text": "never" }]),
    );
    run(&mut c, "bad").unwrap();
    wait_for("failure", || {
        events(&mut c, "bad")
            .iter()
            .any(|e| e["kind"] == "automation-failed")
    });
    assert!(
        !events(&mut c, "bad")
            .iter()
            .any(|e| e["kind"] == "automation-log")
    );
    // Edge case 16: the eleventh run within a minute stops it.
    save(
        &mut c,
        "loop",
        json!([{ "type": "manual" }]),
        json!([{ "type": "log", "text": "x" }]),
    );
    for _ in 0..10 {
        wait_for("idle", || {
            run(&mut c, "loop").unwrap() == json!({ "started": true })
        });
    }
    wait_for("stop", || {
        events(&mut c, "loop")
            .iter()
            .any(|e| e["kind"] == "loop-stopped")
            || run(&mut c, "loop").is_err()
    });
    let state = |c: &mut Conn| {
        let l = c.call("systems.automations.list", json!({})).unwrap();
        l["automations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == "loop")
            .unwrap()["state"]
            .clone()
    };
    assert_eq!(state(&mut c), json!("loop-stopped"));
    save(
        &mut c,
        "loop",
        json!([{ "type": "manual" }]),
        json!([{ "type": "log", "text": "y" }]),
    );
    assert_eq!(state(&mut c), json!("ok"));
}

#[test]
fn saving_ordering_and_deleting() {
    let env = Env::new("auto-edit");
    std::fs::create_dir_all(env.config_dir()).unwrap();
    // Edge case 24: an invalid entry is off with its reason and is kept.
    std::fs::write(
        env.config_dir().join("automations.json"),
        r#"{"format":1,"items":[{"id":"broken","name":"B","enabled":true,"when":{"triggers":[{"type":"nope"}],"actions":[]}}]}"#,
    )
    .unwrap();
    let _service = env.daemon();
    let (mut c, mut other) = (env.connect(), env.connect());
    other.hello();
    let manual = json!([{ "type": "manual" }]);
    save(
        &mut c,
        "a",
        manual.clone(),
        json!([{ "type": "log", "text": "x" }]),
    );
    assert!(
        other
            .next_note("automations-changed", Duration::from_secs(2))
            .is_some()
    );
    let s = script(&env, "x.sh", "true");
    add_file(&mut c, "b", &s).unwrap();
    save(
        &mut c,
        "b",
        manual.clone(),
        json!([{ "type": "run_file", "file": "x.sh" }]),
    );
    save(
        &mut c,
        "gone",
        manual,
        json!([{ "type": "run_file", "file": "missing.sh" }]),
    );
    let e = c
        .call("systems.automations.save", json!({ "automation": { "id": "c", "name": "C", "enabled": true, "when": { "triggers": [{ "type": "manual" }], "actions": [{ "type": "shell" }] } } }))
        .unwrap_err();
    assert_eq!(e["field"], json!("actions"));
    let test = c
        .call(
            "systems.files.test",
            json!({ "automation_id": "b", "file": "x.sh" }),
        )
        .unwrap();
    assert_eq!(test, json!({ "started": true }));
    assert_eq!(
        add_file(&mut c, "b", &env.root).unwrap_err()["message"],
        json!("files.is-dir")
    );
    assert_eq!(
        add_file(&mut c, "../b", &s).unwrap_err()["field"],
        json!("automation_id")
    );

    c.call("systems.automations.reorder", json!({ "ids": ["b", "a"] }))
        .unwrap();
    let states = |c: &mut Conn| -> Vec<(String, String)> {
        let l = c.call("systems.automations.list", json!({})).unwrap();
        let text = |v: &Value| v.as_str().unwrap().to_string();
        l["automations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| (text(&a["id"]), text(&a["state"])))
            .collect()
    };
    let pairs = [
        ("b", "ok"),
        ("a", "ok"),
        ("gone", "missing-file"),
        ("broken", "invalid"),
    ];
    assert_eq!(
        states(&mut c),
        pairs.map(|(a, b)| (a.to_string(), b.to_string()))
    );
    let saved = std::fs::read_to_string(env.config_dir().join("automations.json")).unwrap();
    assert!(saved.contains("\"nope\""), "the invalid entry was lost");

    c.call("systems.automations.delete", json!({ "id": "b" }))
        .unwrap();
    c.call("systems.automations.delete", json!({ "id": "broken" }))
        .unwrap();
    assert!(!env.config_dir().join("scripts/b").exists());
    assert_eq!(states(&mut c).len(), 2);
    assert!(
        c.call("systems.automations.delete", json!({ "id": "b" }))
            .is_err()
    );
}

fn keep(c: &mut Conn, id: &str, keep: Value) {
    c.call("systems.automations.save", json!({ "automation": { "id": id, "name": id, "enabled": true, "while": { "keep": keep } } }))
        .unwrap();
}

fn launch(env: &Env, program: &str, command: &[&str]) -> (bool, String, String) {
    let mut args = vec!["launch", program, "--"];
    args.extend(command);
    env.run(&args)
}

/// End-to-end check 3: the script ends before the program starts.
#[test]
fn files_run_before_a_start_through_systems() {
    let env = Env::new("auto-before");
    let _service = env.daemon();
    let mut c = env.connect();
    let (_, program) = sleeper(&env, &mut c);
    let before = json!([{ "type": "program", "program": program, "event": "before_start" }]);
    let log = env.root.join("order");
    add_file(
        &mut c,
        "b",
        &script(
            &env,
            "b.sh",
            &format!("sleep 0.4; echo script >> '{}'", log.display()),
        ),
    )
    .unwrap();
    save(
        &mut c,
        "b",
        before.clone(),
        json!([{ "type": "run_file", "file": "b.sh" }]),
    );
    let text = format!("echo program >> '{}'", log.display());
    let (ok, _, err) = launch(&env, &program, &["sh", "-c", &text]);
    assert!(ok, "{err}");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "script\nprogram\n");

    // Edge case 9: a failing file does not stop the program unless it must.
    add_file(&mut c, "f", &script(&env, "f.sh", "exit 1")).unwrap();
    save(
        &mut c,
        "f",
        before.clone(),
        json!([{ "type": "run_file", "file": "f.sh" }]),
    );
    assert!(launch(&env, &program, &["true"]).0);
    save(
        &mut c,
        "f",
        before,
        json!([{ "type": "run_file", "file": "f.sh", "required": true }]),
    );
    let (ok, _, err) = launch(&env, &program, &["true"]);
    assert!(!ok && err.contains("script-failed"), "{err}");

    // A second start does not get around a check that still runs.
    add_file(&mut c, "f", &script(&env, "slow.sh", "sleep 1; exit 1")).unwrap();
    let required = json!([{ "type": "run_file", "file": "slow.sh", "required": true }]);
    save(
        &mut c,
        "f",
        json!([{ "type": "program", "program": program, "event": "before_start" }]),
        required,
    );
    std::thread::scope(|s| {
        let first = s.spawn(|| launch(&env, &program, &["true"]).0);
        std::thread::sleep(Duration::from_millis(600));
        assert!(!launch(&env, &program, &["true"]).0);
        assert!(!first.join().unwrap());
    });
    // A missing program is an error, not a silent start.
    c.call(
        "systems.programs.update",
        json!({ "id": program, "command": ["/nowhere/x"] }),
    )
    .unwrap();
    assert!(
        c.call("systems.programs.start", json!({ "id": program }))
            .is_err()
    );

    // Output is kept for programs that ask for it.
    c.call("systems.automations.delete", json!({ "id": "f" }))
        .unwrap();
    keep(
        &mut c,
        "out",
        json!([{ "type": "capture_output", "program": program }]),
    );
    wait_for("captured", || {
        launch(&env, &program, &["sh", "-c", "echo hello; echo bad >&2"]);
        c.call("systems.programs.output", json!({ "id": program }))
            .unwrap()["output"]
            == json!("hello\nbad\n")
    });
}

/// Edge case 10: without the service, a program starts within about 2 s.
#[test]
fn programs_start_without_the_service() {
    let env = Env::new("auto-alone");
    let start = Instant::now();
    assert!(launch(&env, "any", &["true"]).0);
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "{:?}",
        start.elapsed()
    );
    // A socket that accepts but never answers.
    std::fs::create_dir_all(env.socket().parent().unwrap()).unwrap();
    let _silent = std::os::unix::net::UnixListener::bind(env.socket()).unwrap();
    let start = Instant::now();
    assert!(launch(&env, "any", &["true"]).0);
    assert!(
        start.elapsed() < Duration::from_millis(2800),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn blocked_programs_do_not_start_and_second_instances_close() {
    let env = Env::new("auto-block");
    let _service = env.daemon();
    let mut c = env.connect();
    let (exe, program) = sleeper(&env, &mut c);
    let spawn = || std::process::Command::new(&exe).arg("30").spawn().unwrap();
    keep(
        &mut c,
        "one",
        json!([{ "type": "single_instance", "program": program }]),
    );
    let mut first = spawn();
    std::thread::sleep(Duration::from_millis(1500));
    let mut second = spawn();
    wait_for("second instance", || second.try_wait().unwrap().is_some());
    assert!(first.try_wait().unwrap().is_none());
    keep(
        &mut c,
        "block",
        json!([{ "type": "block_start", "program": program }]),
    );
    wait_for("blocked", || first.try_wait().unwrap().is_some());
    let (ok, _, err) = launch(&env, &program, &["true"]);
    assert!(!ok && err.contains("blocked"), "{err}");
    // A start without Systems is closed too.
    let mut third = spawn();
    wait_for("closed", || third.try_wait().unwrap().is_some());
    c.call("systems.automations.delete", json!({ "id": "block" }))
        .unwrap();
    wait_for("allowed", || launch(&env, &program, &["true"]).0);
    // Without the helper, a network rule says what it needs.
    keep(
        &mut c,
        "net",
        json!([{ "type": "network", "program": program, "mode": "block" }]),
    );
    if c.call("systems.helper.status", json!({})).unwrap()["state"] == "missing" {
        wait_for("needs-helper", || {
            let l = c.call("systems.automations.list", json!({})).unwrap();
            l["automations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == "net" && a["error"] == "needs-helper")
        });
    }
}

/// Edge case 11: menu entries are redirected, renewed and given back.
#[test]
fn menu_entries_start_through_systems_while_needed() {
    let env = Env::new("auto-menu");
    let system = env.root.join("system/applications");
    std::fs::create_dir_all(&system).unwrap();
    let entry = |exec: &str| format!("[Desktop Entry]\nType=Application\nName=Demo\nExec={exec}\n");
    std::fs::write(system.join("demo.desktop"), entry("true")).unwrap();
    std::fs::write(system.join("own.desktop"), entry("true")).unwrap();
    let user = env.root.join("data/applications");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("own.desktop"), entry("false")).unwrap();
    let mut cmd = env.command();
    cmd.env("XDG_DATA_DIRS", env.root.join("system"))
        .arg("daemon");
    let _service = common::Guard(cmd.spawn().unwrap());
    wait_for("service", || {
        std::os::unix::net::UnixStream::connect(env.socket()).is_ok()
    });
    let mut c = env.connect();
    for id in ["demo", "own"] {
        c.call(
            "systems.programs.add",
            json!({ "name": id, "linux": { "desktop": id } }),
        )
        .unwrap();
        save(
            &mut c,
            id,
            json!([{ "type": "program", "program": id, "event": "before_start" }]),
            json!([{ "type": "log", "text": "x" }]),
        );
    }
    let copy = std::fs::read_to_string(user.join("demo.desktop")).unwrap();
    assert!(
        copy.contains(" launch demo -- true\n") && copy.contains("X-Tuxhub-Systems-Original="),
        "{copy}"
    );
    assert_eq!(
        std::fs::read_to_string(user.join("own.desktop")).unwrap(),
        entry("false")
    );
    let l = c.call("systems.automations.list", json!({})).unwrap();
    let no_entry: Vec<Value> = l["automations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["no_entry"].clone())
        .collect();
    assert_eq!(no_entry, [json!(false), json!(true)]);
    // The redirected entry is not taken for the program itself.
    let p = c
        .call("systems.programs.get", json!({ "id": "demo" }))
        .unwrap();
    assert!(
        !p["resolved"].to_string().contains("tuxhub"),
        "{}",
        p["resolved"]
    );
    std::fs::write(system.join("demo.desktop"), entry("sh")).unwrap();
    save(
        &mut c,
        "x",
        json!([{ "type": "manual" }]),
        json!([{ "type": "log", "text": "x" }]),
    );
    assert!(
        std::fs::read_to_string(user.join("demo.desktop"))
            .unwrap()
            .contains("-- sh\n")
    );
    c.call("systems.automations.delete", json!({ "id": "demo" }))
        .unwrap();
    assert!(!user.join("demo.desktop").exists() && user.join("own.desktop").exists());
}

/// End-to-end check 4 with the real systemd of the user; run it by hand:
/// `cargo test --test automations -- --ignored`.
#[test]
#[ignore = "needs a systemd user session"]
fn limits_apply_through_systemd() {
    let env = Env::new("auto-limit");
    let mut cmd = env.command();
    cmd.env(
        "DBUS_SESSION_BUS_ADDRESS",
        std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(),
    )
    .arg("daemon");
    let _service = common::Guard(cmd.spawn().unwrap());
    wait_for("service", || {
        std::os::unix::net::UnixStream::connect(env.socket()).is_ok()
    });
    let mut c = env.connect();
    let (exe, program) = sleeper(&env, &mut c);
    keep(
        &mut c,
        "ram",
        json!([{ "type": "ram_limit", "program": program, "bytes": 200u64 << 20 }, { "type": "cpu_limit", "program": program, "percent": 5 }, { "type": "priority", "program": program, "level": "high" }]),
    );
    std::thread::sleep(Duration::from_millis(1500));
    let unit = format!("tuxhub-prog-{program}.scope");
    let show = |p: &str| {
        let o = std::process::Command::new("systemctl")
            .args(["--user", "show", &unit, "--value", "-p", p])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    // Already running, started outside: moved into the scope.
    let mut child = std::process::Command::new(&exe).arg("20").spawn().unwrap();
    wait_for("scope", || show("MemoryMax") == (200u64 << 20).to_string());
    assert_eq!(show("CPUWeight"), "1000");
    // Started through Systems: limited from its first instruction.
    let (ok, ..) = launch(
        &env,
        &program,
        &["python3", "-c", "x = b'x' * (600 << 20); print(len(x))"],
    );
    assert!(!ok, "600 MB fit into a limit of 200 MB");
    let mut child2 = std::process::Command::new(&exe).arg("20").spawn().unwrap();
    wait_for("second", || {
        std::fs::read_to_string(format!("/proc/{}/cgroup", child2.id()))
            .unwrap()
            .contains(&unit)
    });
    c.call("systems.automations.delete", json!({ "id": "ram" }))
        .unwrap();
    wait_for("released", || {
        show("MemoryMax") == "infinity" && show("CPUWeight") == "100"
    });
    for x in [&mut child, &mut child2] {
        let _ = x.kill();
        let _ = x.wait();
    }
}
