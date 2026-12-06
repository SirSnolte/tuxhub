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
