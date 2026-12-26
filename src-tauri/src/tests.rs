use super::*;

/// Every file the hub writes into its folders belongs to a backup group,
/// or is listed as local with a reason: nothing is forgotten. The files
/// are made by the hub's own writers.
#[test]
fn every_hub_file_belongs_to_a_backup_group() {
    use backup::collect::{
        HUB_SETTINGS_FILES, HubFile, SIDEBAR_FILE, classify_config, classify_data,
    };
    let base = std::env::temp_dir().join(format!("tuxhub-hubfiles-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (config, data) = (base.join("config"), base.join("data"));
    let tools_dir = data.join("tools");
    std::fs::create_dir_all(config.join("settings")).unwrap();
    std::fs::create_dir_all(&tools_dir).unwrap();
    let hub = Hub::for_test(tools_dir.clone(), config.join("settings"));

    system::HubSettings::default()
        .save(&config.join("hub.json"))
        .unwrap();
    sidebar::save(
        &sidebar::path(&config),
        &sidebar::Sidebar {
            order: vec!["fliq".into()],
            ..Default::default()
        },
    )
    .unwrap();
    system::record_version(&config.join("version"), "0.15.0");
    // The backup state of the running hub keeps its files in the config folder.
    let state =
        backup::commands::BackupState::new(config.clone(), base.join("cache"), data.clone(), false);
    backup::schedule::BackupSettings::default()
        .save(&state.settings_path())
        .unwrap();
    backup::schedule::Status::default()
        .save(&state.status_path())
        .unwrap();
    // Settings tuxhub keeps for a level 2 tool, and runtime hotkeys.
    std::fs::write(hub.settings_path("gif-color-changer"), "{}").unwrap();
    assert!(save_dyn_shortcuts(
        &hub,
        "autoclicker",
        &json!([{"id":"m1","label":"Macro","shortcut":"F8"}])
    ));
    let entry: Entry = serde_json::from_value(
        json!({"id":"fliq","name":"Fliq","source":{"type":"github-release","asset":"x"}}),
    )
    .unwrap();
    std::fs::create_dir_all(tools_dir.join("fliq")).unwrap();
    tools::save(&tools_dir, &tools::Installed::new(entry)).unwrap();
    // Program files of an installation, an embedded session, a local backup.
    std::fs::create_dir_all(tools_dir.join("fliq/files/bin")).unwrap();
    std::fs::write(tools_dir.join("fliq/files/bin/fliq"), "").unwrap();
    std::fs::create_dir_all(data.join("embed/fliq")).unwrap();
    std::fs::write(data.join("embed/fliq/session"), "").unwrap();
    std::fs::create_dir_all(data.join("backups")).unwrap();
    std::fs::write(data.join("backups/x.tuxhub-backup"), "").unwrap();

    let walk = |root: &Path| -> Vec<String> {
        backup::paths::walk(root, "", &[])
            .unwrap()
            .into_iter()
            .map(|f| f.rel)
            .collect()
    };
    let mut seen = 0;
    for rel in walk(&config) {
        let class =
            classify_config(&rel).unwrap_or_else(|| panic!("{rel} belongs to no backup group"));
        if let HubFile::Group(item, group) = &class {
            match (item.as_str(), *group) {
                ("hub", "settings") => {
                    assert!(HUB_SETTINGS_FILES.contains(&rel.as_str()), "{rel}")
                }
                ("hub", "sidebar") => assert_eq!(rel, SIDEBAR_FILE),
                (_, "hub-settings") => assert!(rel.starts_with("settings/")),
                other => panic!("unexpected group {other:?}"),
            }
        }
        seen += 1;
    }
    for rel in walk(&data) {
        classify_data(&rel).unwrap_or_else(|| panic!("{rel} belongs to no backup group"));
        seen += 1;
    }
    assert!(seen >= 11, "{seen}");
    std::fs::remove_dir_all(&base).unwrap();
}

/// Systems hook: a tool page gets only regular files that exist.
#[test]
fn dropped_files_are_checked() {
    let base = std::env::temp_dir().join(format!("tuxhub-dropped-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("dir")).unwrap();
    let file = base.join("script.sh");
    std::fs::write(&file, "echo").unwrap();
    let s = |p: &Path| p.display().to_string();
    let mut input = vec![
        s(&file),
        s(&base.join("dir")),
        s(&base.join("missing")),
        "relative.sh".into(),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&file, base.join("link")).unwrap();
        input.push(s(&base.join("link")));
    }
    assert_eq!(files_check(input), [s(&file)]);
    assert_eq!(files_check(vec![s(&file); 150]).len(), MAX_DROPPED);
    std::fs::remove_dir_all(&base).unwrap();
}

/// App icons are served as inert images: no other origin may read them,
/// and an SVG can run nothing.
#[test]
fn app_icons_are_served_as_inert_images() {
    let base = std::env::temp_dir().join(format!("tuxhub-appicon-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let svg = base.join("share/icons/hicolor/scalable/apps/a.svg");
    std::fs::create_dir_all(svg.parent().unwrap()).unwrap();
    std::fs::write(&svg, "<svg/>").unwrap();
    let dirs = [base.join("share")];
    let uri = |p: &Path| local_apps::icon_url(p).parse::<tauri::http::Uri>().unwrap();
    for (path, status) in [
        (svg.clone(), StatusCode::OK),
        (base.join("share/icons/missing.png"), StatusCode::NOT_FOUND),
    ] {
        let res = serve_app_icon_in(&uri(&path), &dirs);
        assert_eq!(res.status(), status);
        let h = res.headers();
        assert!(h.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(
            h[header::CONTENT_SECURITY_POLICY],
            "default-src 'none'; style-src 'unsafe-inline'; sandbox"
        );
    }
    let res = serve_app_icon_in(&uri(&svg), &dirs);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(res.body(), b"<svg/>");
    std::fs::remove_dir_all(&base).unwrap();
}

/// Tool processes that ignore `shutdown` and the closed standard input are
/// killed on exit, all within the same two seconds.
#[tokio::test]
async fn a_tool_that_stopped_reading_does_not_hold_up_the_others() {
    let runtime = std::sync::Arc::new(native::Runtime::default());
    runtime.spawn_for_test("stuck", "sleep", &["30"]).await;
    runtime.spawn_for_test("other", "sleep", &["30"]).await;
    // More than fits into the pipe.
    let big = serde_json::json!("x".repeat(1 << 20));
    let r = runtime.clone();
    let call = tokio::spawn(async move { r.call("stuck", "m", big).await });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let started = std::time::Instant::now();
    runtime.stop("other").await;
    // `sleep` does not leave when asked: two seconds, not the call's five.
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    let err = call.await.unwrap().unwrap_err();
    assert!(err.contains("did not respond"), "{err}");
    runtime.stop("stuck").await;
}

#[tokio::test]
async fn exit_stops_tool_processes() {
    let app = tauri::test::mock_app();
    let base = std::env::temp_dir().join(format!("tuxhub-exit-{}", std::process::id()));
    app.manage(Hub::for_test(base.join("tools"), base.join("settings")));
    let runtime = &app.state::<Hub>().runtime;
    // `sleep` never reads its standard input.
    let pids = [
        runtime.spawn_for_test("a", "sleep", &["30"]).await,
        runtime.spawn_for_test("b", "sleep", &["30"]).await,
    ];

    let started = std::time::Instant::now();
    stop_children(app.handle()).await;
    let alive: Vec<u32> = pids
        .into_iter()
        .filter(|pid| Path::new(&format!("/proc/{pid}")).exists())
        .collect();
    assert!(alive.is_empty(), "still running: {alive:?}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
}

/// A tool folder with a copy of `sleep` as its program, announced with
/// `manifest`, and a hub whose live interface looks in `<base>/run`.
fn hub_with_tool(name: &str, manifest: Value) -> (Hub, PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("tuxhub-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let tool = base.join("tool");
    std::fs::create_dir_all(&tool).unwrap();
    std::fs::create_dir_all(base.join("tools/livedemo")).unwrap();
    std::fs::create_dir_all(base.join("run/tuxhub")).unwrap();
    std::fs::copy("/usr/bin/sleep", tool.join("app")).unwrap();
    let entry = json!({ "entry": {
        "id": "livedemo",
        "name": "Live Demo",
        "source": { "type": "local", "path": tool },
        "manifest": manifest
    }});
    std::fs::write(base.join("tools/livedemo/tool.json"), entry.to_string()).unwrap();
    let mut hub = Hub::for_test(base.join("tools"), base.join("settings"));
    hub.live = live::Live::new(Some(base.join("run")), std::sync::Arc::new(|_| {}));
    (hub, base, tool)
}

async fn exits_soon(child: &mut std::process::Child) -> bool {
    for _ in 0..200 {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let _ = child.kill();
    false
}

/// 7.15: a live application that answers `quit` but keeps running is
/// ended as before, with SIGTERM.
#[tokio::test]
async fn quit_falls_back_to_ending_the_process() {
    use std::io::{BufRead, Write};
    let (hub, base, tool) = hub_with_tool(
        "quit",
        json!({ "embed": false, "live": true, "run": { "command": "app" } }),
    );
    let listener =
        std::os::unix::net::UnixListener::bind(base.join("run/tuxhub/livedemo.sock")).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut out = stream.try_clone().unwrap();
                for line in std::io::BufReader::new(stream)
                    .lines()
                    .map_while(Result::ok)
                {
                    let msg: Value = serde_json::from_str(&line).unwrap();
                    let result = match msg["method"].as_str() {
                        Some("hello") => json!({ "protocol": 1 }),
                        _ => json!(true),
                    };
                    let _ = writeln!(out, "{}", json!({ "id": msg["id"], "result": result }));
                }
            });
        }
    });
    let mut child = tools::spawn_copied(&tool.join("app"), &["30"]).await;
    let inst = tools::load(&hub.tools_dir, "livedemo").unwrap();
    assert!(app_is_running(&hub, &inst).await);

    let started = std::time::Instant::now();
    quit_app(&hub, &inst, std::time::Duration::from_millis(300))
        .await
        .unwrap();
    assert!(exits_soon(&mut child).await, "the program still runs");
    assert!(started.elapsed() >= std::time::Duration::from_millis(300));
    let _ = std::fs::remove_dir_all(&base);
}

/// 7.15: an application that follows `quit` but needs a moment to exit
/// (saving its settings) is not ended with SIGTERM.
#[tokio::test]
async fn quit_leaves_an_exiting_application_alone() {
    use std::io::{BufRead, Write};
    use std::os::unix::process::ExitStatusExt;
    let (hub, base, tool) = hub_with_tool(
        "quit-graceful",
        json!({ "embed": false, "live": true, "run": { "command": "app" } }),
    );
    let path = base.join("run/tuxhub/livedemo.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let path = path.clone();
            std::thread::spawn(move || {
                let mut out = stream.try_clone().unwrap();
                for line in std::io::BufReader::new(stream)
                    .lines()
                    .map_while(Result::ok)
                {
                    let msg: Value = serde_json::from_str(&line).unwrap();
                    let result = match msg["method"].as_str() {
                        Some("hello") => json!({ "protocol": 1 }),
                        _ => json!(true),
                    };
                    let _ = writeln!(out, "{}", json!({ "id": msg["id"], "result": result }));
                    if msg["method"] == "quit" {
                        // Stops listening and closes the connection; the
                        // process itself exits a second later.
                        let _ = std::fs::remove_file(&path);
                        return;
                    }
                }
            });
        }
    });
    // `sleep 1` stands for the application that is still shutting down.
    let mut child = tools::spawn_copied(&tool.join("app"), &["1"]).await;
    let inst = tools::load(&hub.tools_dir, "livedemo").unwrap();
    assert!(app_is_running(&hub, &inst).await);

    quit_app(&hub, &inst, std::time::Duration::from_secs(3))
        .await
        .unwrap();
    assert!(exits_soon(&mut child).await, "the program still runs");
    let status = child.wait().unwrap();
    assert_eq!(status.signal(), None, "ended by a signal: {status:?}");
    assert!(status.success());
    let _ = std::fs::remove_dir_all(&base);
}

/// 7.1 and 7.15: without a socket, the program is ended directly.
#[tokio::test]
async fn quit_without_socket_ends_the_process() {
    let (hub, base, tool) = hub_with_tool(
        "quit-nosock",
        json!({ "embed": false, "live": true, "run": { "command": "app" } }),
    );
    let mut child = tools::spawn_copied(&tool.join("app"), &["30"]).await;
    let inst = tools::load(&hub.tools_dir, "livedemo").unwrap();
    assert!(app_is_running(&hub, &inst).await);
    quit_app(&hub, &inst, std::time::Duration::from_secs(3))
        .await
        .unwrap();
    assert!(exits_soon(&mut child).await, "the program still runs");
    assert!(!app_is_running(&hub, &inst).await);
    let _ = std::fs::remove_dir_all(&base);
}

/// A running `[live]` service is not the tool's window: "Open own window"
/// still starts `[run]`. With `live = true` the live socket is the app.
#[tokio::test]
async fn running_service_does_not_block_the_window() {
    use std::io::{BufRead, Write};
    for (name, live, blocked) in [
        (
            "win-service",
            json!({ "command": "app", "args": ["daemon"] }),
            false,
        ),
        ("win-app", json!(true), true),
    ] {
        let (hub, base, _) =
            hub_with_tool(name, json!({ "live": live, "run": { "command": "app" } }));
        let listener =
            std::os::unix::net::UnixListener::bind(base.join("run/tuxhub/livedemo.sock")).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in std::io::BufReader::new(stream)
                        .lines()
                        .map_while(Result::ok)
                    {
                        let msg: Value = serde_json::from_str(&line).unwrap();
                        let result = json!({ "protocol": 1 });
                        let _ = writeln!(out, "{}", json!({ "id": msg["id"], "result": result }));
                    }
                });
            }
        });
        let inst = tools::load(&hub.tools_dir, "livedemo").unwrap();
        assert!(app_is_running(&hub, &inst).await, "{name}");
        assert_eq!(window_is_open(&hub, &inst).await, blocked, "{name}");
        // Only the app itself is quit and started again for an update,
        // not a service that runs without a window.
        let expected = if blocked {
            RunState::Own
        } else {
            RunState::Stopped
        };
        assert_eq!(run_state(&hub, false, &inst).await, expected, "{name}");
        let _ = std::fs::remove_dir_all(&base);
    }
}

/// The live commands only talk to tools that declare `live = true`.
#[tokio::test]
async fn live_commands_need_a_live_tool() {
    let (hub, base, _) = hub_with_tool("notlive", json!({ "embed": false }));
    assert_eq!(live_tool(&hub, "livedemo").unwrap_err().code, "not-live");
    assert_eq!(live_tool(&hub, "missing").unwrap_err().code, "not-live");
    let _ = std::fs::remove_dir_all(&base);
    let (hub, base, _) = hub_with_tool("islive", json!({ "live": true }));
    assert!(live_tool(&hub, "livedemo").is_ok());
    let _ = std::fs::remove_dir_all(&base);
}

/// Live service for the tests: answers every request with `true` (and
/// `hello`), reports a runtime hotkey after `hello`, and logs `start <pid>`
/// and each method to `argv[2]`.
const TEST_SERVICE: &str = r#"#!/usr/bin/env python3
import json, os, socket, sys, threading
sock, log = sys.argv[1], sys.argv[2]
def note(line):
    with open(log, "a") as f:
        f.write(line + "\n")
note("start %d" % os.getpid())
s = socket.socket(socket.AF_UNIX)
s.bind(sock)
s.listen()
def serve(c):
    f = c.makefile("rw")
    for line in f:
        m = json.loads(line)
        note(m["method"] + " " + json.dumps(m["params"], sort_keys=True))
        res = {"protocol": 1, "name": "Demo"} if m["method"] == "hello" else True
        f.write(json.dumps({"id": m["id"], "result": res}) + "\n")
        if m["method"] == "hello":
            f.write(json.dumps({"method": "shortcuts", "params": [{"id": "macro:a", "label": "A", "shortcut": "F7"}]}) + "\n")
        f.flush()
while True:
    c, _ = s.accept()
    threading.Thread(target=serve, args=(c,), daemon=True).start()
"#;

/// A live tool whose `[live]` section starts `script` with the socket
/// path and a log file.
fn hub_with_service(name: &str, script: &str) -> (Hub, PathBuf) {
    let base = std::env::temp_dir().join(format!("tuxhub-{name}-{}", std::process::id()));
    let sock = base.join("run/tuxhub/livedemo.sock");
    let log = base.join("service.log");
    let (hub, base, tool) = hub_with_tool(
        name,
        json!({
            "embed": false,
            "actions": [{ "id": "toggle", "label": "Toggle" }],
            "live": { "command": "service", "args": [sock, log] }
        }),
    );
    let exe = tool.join("service");
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    (hub, base)
}

fn service_log(base: &Path) -> Vec<String> {
    std::fs::read_to_string(base.join("service.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Ends the services the test started.
fn stop_services(base: &Path) {
    for line in service_log(base) {
        if let Some(pid) = line.strip_prefix("start ") {
            let _ = std::process::Command::new("kill").arg(pid).status();
        }
    }
    let _ = std::fs::remove_dir_all(base);
}

/// Edge case 12: parallel requests start the service exactly once.
#[tokio::test]
async fn ensure_live_starts_the_service_once() {
    let (hub, base) = hub_with_service("ensure-once", TEST_SERVICE);
    let (a, b) = tokio::join!(ensure_live(&hub, "livedemo"), ensure_live(&hub, "livedemo"));
    let starts = service_log(&base)
        .iter()
        .filter(|l| l.starts_with("start "))
        .count();
    stop_services(&base);
    a.unwrap();
    b.unwrap();
    assert_eq!(starts, 1);
}

#[tokio::test]
async fn ensure_live_leaves_a_running_service_alone() {
    let (hub, base) = hub_with_service("ensure-running", TEST_SERVICE);
    ensure_live(&hub, "livedemo").await.unwrap();
    ensure_live(&hub, "livedemo").await.unwrap();
    let starts = service_log(&base)
        .iter()
        .filter(|l| l.starts_with("start "))
        .count();
    stop_services(&base);
    assert_eq!(starts, 1);
}

/// A program that is still open for writing for a moment (a parallel
/// fork inherited the handle, or an update is just finishing) starts
/// once it is free instead of failing with "Text file busy".
#[tokio::test]
async fn ensure_live_waits_for_a_busy_program() {
    let (hub, base) = hub_with_service("ensure-busy", TEST_SERVICE);
    let writer = std::fs::OpenOptions::new()
        .append(true)
        .open(base.join("tool/service"))
        .unwrap();
    let release = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        drop(writer);
    });
    let result = ensure_live(&hub, "livedemo").await;
    release.await.unwrap();
    stop_services(&base);
    result.unwrap();
}

/// Edge case 13: a service that ends at once, or never listens, gives an
/// error instead of hanging.
#[tokio::test]
async fn ensure_live_reports_a_service_that_does_not_start() {
    let wait = std::time::Duration::from_millis(500);
    for (name, script) in [
        ("ensure-exit", "#!/bin/sh\nexit 1\n"),
        ("ensure-silent", "#!/bin/sh\nexec sleep 3\n"),
    ] {
        let (hub, base) = hub_with_service(name, script);
        let started = std::time::Instant::now();
        let e = ensure_live_within(&hub, "livedemo", wait)
            .await
            .unwrap_err();
        let took = started.elapsed();
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(e, "Live Demo does not start", "{name}");
        assert!(
            took < std::time::Duration::from_secs(2),
            "{name} took {took:?}"
        );
    }
    // A missing program is reported as well.
    let (hub, base) = hub_with_service("ensure-missing", TEST_SERVICE);
    std::fs::remove_file(base.join("tool/service")).unwrap();
    let e = ensure_live(&hub, "livedemo").await.unwrap_err();
    let _ = std::fs::remove_dir_all(&base);
    assert!(e.contains("is missing"), "{e}");
}

/// Without `[live]` tuxhub cannot start the application.
#[tokio::test]
async fn ensure_live_without_start_command_is_not_running() {
    let (hub, base, _) = hub_with_tool("ensure-nostart", json!({ "embed": false, "live": true }));
    let e = ensure_live(&hub, "livedemo").await.unwrap_err();
    let _ = std::fs::remove_dir_all(&base);
    assert_eq!(e, "Live Demo is not running");
}

/// Edge case 15: a hotkey of a live tool starts the service, and the
/// action arrives, also a runtime hotkey that is not in the schema.
#[tokio::test]
async fn hotkey_action_starts_the_live_service() {
    let (hub, base) = hub_with_service("hotkey", TEST_SERVICE);
    std::fs::create_dir_all(&hub.settings_dir).unwrap();
    std::fs::write(
        hub.dyn_shortcuts_path("livedemo"),
        json!([{ "id": "macro:a", "label": "A", "shortcut": "F7" }]).to_string(),
    )
    .unwrap();
    let toggle = action_on(&hub, "livedemo", "toggle").await;
    let dynamic = action_on(&hub, "livedemo", "macro:a").await;
    let unknown = action_on(&hub, "livedemo", "nope").await;
    let log = service_log(&base);
    stop_services(&base);
    assert_eq!(toggle.unwrap(), json!(true));
    assert_eq!(dynamic.unwrap(), json!(true));
    assert!(unknown.is_err());
    assert!(
        log.contains(&r#"action {"id": "toggle"}"#.to_string()),
        "{log:?}"
    );
    assert!(
        log.contains(&r#"action {"id": "macro:a"}"#.to_string()),
        "{log:?}"
    );
    assert!(!log.iter().any(|l| l.contains("nope")));
}

/// Edge case 11 (backend): a tool page's `call` goes over the socket,
/// reserved methods do not.
#[tokio::test]
async fn bridge_call_goes_over_the_live_socket() {
    let (hub, base) = hub_with_service("bridge", TEST_SERVICE);
    let ok = call_on(&hub, "livedemo", "macros.list", json!({ "n": 1 })).await;
    let refused = call_on(&hub, "livedemo", "quit", json!({})).await;
    let log = service_log(&base);
    stop_services(&base);
    assert_eq!(ok.unwrap(), json!(true));
    assert!(refused.unwrap_err().contains("not allowed"));
    assert!(
        log.contains(&r#"macros.list {"n": 1}"#.to_string()),
        "{log:?}"
    );
    assert!(!log.iter().any(|l| l.starts_with("quit")));
}

/// Edge case 16: `shortcuts` from a live application sets the runtime
/// hotkeys.
#[tokio::test]
async fn shortcuts_over_live_set_the_runtime_hotkeys() {
    let (mut hub, base) = hub_with_service("shortcuts", TEST_SERVICE);
    std::fs::create_dir_all(&hub.settings_dir).unwrap();
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<live::LiveEvent>::new()));
    let sink = events.clone();
    hub.live = live::Live::new(
        Some(base.join("run")),
        std::sync::Arc::new(move |e| sink.lock().unwrap().push(e)),
    );
    ensure_live(&hub, "livedemo").await.unwrap();
    hub.live
        .call("livedemo", "status", json!({}))
        .await
        .unwrap();
    let mut changed = false;
    for _ in 0..100 {
        let evs = events.lock().unwrap().clone();
        if let Some(e) = evs.iter().find(|e| e.method == "shortcuts") {
            changed = save_dyn_shortcuts(&hub, &e.tool, &e.params);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let saved = hub.dyn_shortcuts("livedemo");
    stop_services(&base);
    assert!(changed);
    assert_eq!(saved.len(), 1);
    assert_eq!(
        (saved[0].id.as_str(), saved[0].shortcut.as_str()),
        ("macro:a", "F7")
    );
    // The same list again changes nothing.
    assert!(!save_dyn_shortcuts(
        &hub,
        "livedemo",
        &json!([{ "id": "macro:a", "label": "A", "shortcut": "F7" }])
    ));
}

/// A start that ends at once because another instance is starting is not
/// an error when that instance opens the socket shortly after.
#[tokio::test]
async fn ensure_live_waits_for_an_instance_started_elsewhere() {
    let script = format!(
        "#!/bin/sh\n(sleep 0.4; exec python3 -c '{}' \"$@\") >/dev/null 2>&1 &\nexit 0\n",
        "import sys,os;exec(open(os.path.join(os.path.dirname(sys.argv[0]),\"svc.py\")).read())"
    );
    let (hub, base) = hub_with_service("elsewhere", &script);
    std::fs::write(base.join("tool/svc.py"), TEST_SERVICE).unwrap();
    let r = ensure_live(&hub, "livedemo").await;
    stop_services(&base);
    r.unwrap();
}

/// `call("action")` from a tool page only runs declared actions.
#[tokio::test]
async fn bridge_action_call_is_checked() {
    let (hub, base) = hub_with_service("bridge-action", TEST_SERVICE);
    let ok = call_on(&hub, "livedemo", "action", json!({ "id": "toggle" })).await;
    let refused = call_on(&hub, "livedemo", "action", json!({ "id": "setup" })).await;
    let log = service_log(&base);
    stop_services(&base);
    assert_eq!(ok.unwrap(), json!(true));
    assert!(refused.is_err());
    assert!(!log.iter().any(|l| l.contains("setup")), "{log:?}");
}

/// A hub that asks fake flatpak, rpm and dpkg-query where apps are.
fn hub_with_fakes(name: &str) -> (Hub, tools::Fakes) {
    let f = tools::Fakes::new(name);
    let mut hub = Hub::for_test(f.dir.join("tools"), f.dir.join("settings"));
    hub.programs = f.programs.clone();
    (hub, f)
}

fn workshop_entry(id: &str, source: Value) -> Entry {
    serde_json::from_value(json!({
        "id": id,
        "name": format!("App {id}"),
        "repo": "owner/app",
        "source": source,
    }))
    .unwrap()
}

fn flatpak_app(id: &str) -> Entry {
    workshop_entry(
        id,
        json!({ "type": "flatpak", "flatpak_id": format!("net.example.{id}") }),
    )
}

fn package_app(id: &str) -> Entry {
    workshop_entry(
        id,
        json!({ "type": "system-package", "package": id, "rpm": "*.rpm", "command": "/usr/bin/true" }),
    )
}

/// Writes the tool.json of a tool in tuxhub.
fn record(hub: &Hub, inst: &Installed) {
    let dir = hub.tools_dir.join(inst.id());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tool.json"), serde_json::to_string(inst).unwrap()).unwrap();
}

fn workshop_state(items: &[WorkshopItem]) -> Vec<(&str, bool, bool)> {
    items
        .iter()
        .map(|i| (i.entry.id.as_str(), i.installed, i.present))
        .collect()
}

#[tokio::test]
async fn workshop_marks_apps_on_this_computer() {
    let (hub, f) = hub_with_fakes("workshop-present");
    f.flatpak_with(&[tools::Installation::System]);
    f.set("rpm", "exit 0");
    let own = flatpak_app("own");
    record(&hub, &Installed::new(own.clone()));
    let release = workshop_entry("release", json!({ "type": "github-release", "asset": "*" }));
    let items = workshop_items(
        &hub,
        vec![flatpak_app("sys"), own, package_app("clock"), release],
    )
    .await;
    assert_eq!(
        workshop_state(&items),
        [
            ("sys", false, true),
            ("own", true, false),
            ("clock", false, true),
            ("release", false, false)
        ]
    );
}

#[tokio::test]
async fn workshop_without_flatpak_marks_nothing() {
    let (hub, _f) = hub_with_fakes("workshop-no-flatpak");
    let items = workshop_items(&hub, vec![flatpak_app("a"), package_app("b")]).await;
    assert_eq!(
        workshop_state(&items),
        [("a", false, false), ("b", false, false)]
    );
}

/// Hanging queries run side by side and end at the timeout.
#[tokio::test]
async fn workshop_loads_while_flatpak_hangs() {
    let (mut hub, f) = hub_with_fakes("workshop-hang");
    hub.programs.timeout = std::time::Duration::from_millis(500);
    f.set("flatpak", "exec sleep 30");
    let entries: Vec<Entry> = (0..6).map(|i| flatpak_app(&format!("app{i}"))).collect();
    let start = std::time::Instant::now();
    let items = workshop_items(&hub, entries).await;
    assert_eq!(items.len(), 6);
    assert!(items.iter().all(|i| !i.present));
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

/// An entry for the other system: Windows on Linux, Linux on Windows.
fn foreign_app(id: &str) -> Entry {
    let (platform, asset) = match tools::Platform::current() {
        tools::Platform::Linux => ("windows", "*_x64-setup.exe"),
        tools::Platform::Windows => ("linux", "*.AppImage"),
    };
    let mut e = workshop_entry(id, json!({ "type": "github-release", "asset": asset }));
    e.platforms = serde_json::from_value(json!([platform])).unwrap();
    e
}

#[tokio::test]
async fn workshop_marks_apps_of_other_systems() {
    let (hub, f) = hub_with_fakes("workshop-foreign");
    f.flatpak_with(&[]);
    let native = workshop_entry(
        "native",
        json!({ "type": "github-release", "asset": "*.zip" }),
    );
    let mut native = native;
    native.platforms = vec![tools::Platform::current()];
    let items = workshop_items(&hub, vec![native, foreign_app("other")]).await;
    let supported: Vec<_> = items
        .iter()
        .map(|i| (i.entry.id.as_str(), i.supported))
        .collect();
    assert_eq!(supported, [("native", true), ("other", false)]);
    assert_eq!(items[1].platforms.len(), 1);
    assert!(!items[1].present);
}

#[tokio::test]
async fn install_refuses_an_app_of_another_system() {
    let (hub, f) = hub_with_fakes("install-foreign");
    let app = tauri::test::mock_app();
    let err = install_entry(app.handle(), &hub, &foreign_app("other"))
        .await
        .unwrap_err();
    assert!(err.contains("not available on"), "{err}");
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    assert!(!hub.tools_dir.join("other").exists());
}

#[tokio::test]
async fn install_refuses_an_app_already_on_this_computer() {
    let (hub, f) = hub_with_fakes("install-present");
    f.flatpak_with(&[tools::Installation::System]);
    let app = tauri::test::mock_app();
    let err = install_entry(app.handle(), &hub, &flatpak_app("demo"))
        .await
        .unwrap_err();
    assert!(err.contains("already on this computer"), "{err}");
    assert!(
        f.calls().iter().all(|c| c.starts_with("flatpak info ")),
        "{:?}",
        f.calls()
    );
    assert!(!hub.tools_dir.join("demo").exists());
}

#[tokio::test]
async fn install_puts_a_new_flatpak_into_the_user_installation() {
    let (hub, f) = hub_with_fakes("install-new");
    f.flatpak_with(&[]);
    let app = tauri::test::mock_app();
    let inst = install_entry(app.handle(), &hub, &flatpak_app("demo"))
        .await
        .unwrap();
    assert!(!inst.adopted);
    assert_eq!(inst.installation, tools::Installation::User);
    assert!(f.calls().contains(
        &"flatpak install --user -y --noninteractive flathub net.example.demo".to_string()
    ));
    assert!(hub.tools_dir.join("demo/tool.json").is_file());
}

fn recorded(hub: &Hub, id: &str) -> Option<Installed> {
    let s = std::fs::read_to_string(hub.tools_dir.join(id).join("tool.json")).ok()?;
    Some(serde_json::from_str(&s).unwrap())
}

#[tokio::test]
async fn adopts_a_user_flatpak() {
    let (hub, f) = hub_with_fakes("adopt-user");
    f.flatpak_with(&[tools::Installation::User]);
    let inst = adopt_entry(&hub, vec![flatpak_app("demo")], "demo")
        .await
        .unwrap();
    assert!(inst.adopted);
    assert_eq!(inst.installation, tools::Installation::User);
    let saved = recorded(&hub, "demo").unwrap();
    assert!(saved.adopted);
    assert_eq!(saved.installation, tools::Installation::User);
    // Adding never installs or removes anything.
    assert!(
        f.calls().iter().all(|c| c.starts_with("flatpak info ")),
        "{:?}",
        f.calls()
    );
}

#[tokio::test]
async fn adopting_both_flatpaks_takes_the_system_one() {
    let (hub, f) = hub_with_fakes("adopt-both");
    f.flatpak_with(&[tools::Installation::User, tools::Installation::System]);
    let inst = adopt_entry(&hub, vec![flatpak_app("demo")], "demo")
        .await
        .unwrap();
    assert_eq!(inst.installation, tools::Installation::System);
    assert!(recorded(&hub, "demo").unwrap().adopted);
}

#[tokio::test]
async fn adopts_a_system_package_with_its_version() {
    let (hub, f) = hub_with_fakes("adopt-package");
    f.set("rpm", "[ \"$2\" = --quiet ] && exit 0\nprintf 1.4.2");
    let inst = adopt_entry(&hub, vec![package_app("clock")], "clock")
        .await
        .unwrap();
    assert!(inst.adopted);
    assert_eq!(inst.version.as_deref(), Some("1.4.2"));
    assert!(
        f.calls()
            .contains(&"rpm -q --qf %{VERSION} clock".to_string()),
        "{:?}",
        f.calls()
    );
}

#[tokio::test]
async fn adopt_needs_an_installation() {
    let (hub, f) = hub_with_fakes("adopt-missing");
    f.flatpak_with(&[]);
    let err = adopt_entry(&hub, vec![flatpak_app("demo")], "demo")
        .await
        .unwrap_err();
    assert!(err.contains("not installed on this computer"), "{err}");
    assert!(!hub.tools_dir.join("demo").exists());
}

#[tokio::test]
async fn adopt_needs_a_workshop_entry() {
    let (hub, f) = hub_with_fakes("adopt-unknown");
    f.flatpak_with(&[tools::Installation::System]);
    let err = adopt_entry(&hub, vec![flatpak_app("demo")], "other")
        .await
        .unwrap_err();
    assert!(err.contains("not in the store"), "{err}");
    assert!(f.calls().is_empty());
    assert!(!hub.tools_dir.join("other").exists());
}

#[tokio::test]
async fn adopt_leaves_a_tool_in_tuxhub_alone() {
    let (hub, f) = hub_with_fakes("adopt-twice");
    f.flatpak_with(&[tools::Installation::System]);
    let own = Installed::new(flatpak_app("demo"));
    record(&hub, &own);
    let err = adopt_entry(&hub, vec![flatpak_app("demo")], "demo")
        .await
        .unwrap_err();
    assert!(err.contains("already in tuxhub"), "{err}");
    assert!(!recorded(&hub, "demo").unwrap().adopted);
}

fn installed_app(
    desktop_id: &str,
    source: local_apps::LocalSource,
    command: &[&str],
) -> local_apps::LocalApp {
    local_apps::LocalApp {
        desktop_id: desktop_id.into(),
        name: format!("App {desktop_id}"),
        summary: None,
        description: None,
        icon: None,
        homepage: None,
        repo: None,
        categories: vec![],
        source,
        command: command.iter().map(|s| s.to_string()).collect(),
        autostart: false,
        system: false,
        desktop_file: PathBuf::new(),
    }
}

fn installed_flatpak(desktop_id: &str, flatpak_id: &str) -> local_apps::LocalApp {
    installed_app(
        desktop_id,
        local_apps::LocalSource::Flatpak {
            flatpak_id: flatpak_id.into(),
            installations: vec![tools::Installation::User],
            origin: Some("flathub".into()),
        },
        &["/usr/bin/flatpak", "run", flatpak_id],
    )
}

fn installed_program(desktop_id: &str, program: &str) -> local_apps::LocalApp {
    installed_app(
        desktop_id,
        local_apps::LocalSource::Unknown {
            program: program.into(),
        },
        &[program],
    )
}

/// Tools tuxhub installed put their own start menu entries next to the
/// apps; they are tuxhub's tools already, never a second, adopted copy.
#[tokio::test]
async fn own_tools_are_not_installed_apps() {
    let (hub, f) = hub_with_fakes("local-own-tools");
    f.set("run-a", "exit 0");
    let run_a = f.dir.join("run-a");
    let own = hub.tools_dir.join("autoclicker/files/tuxhub-autoclicker");
    // Only lexically: a path that leaves the folder again is no tool's.
    let out = hub.tools_dir.join("../elsewhere/app");
    let apps = vec![
        installed_program("a.desktop", run_a.to_str().unwrap()),
        installed_program("own.desktop", own.to_str().unwrap()),
        installed_program("out.desktop", out.to_str().unwrap()),
    ];
    let views = local_app_views(&hub, apps.clone(), &[], &Default::default()).await;
    let ids: Vec<_> = views.iter().map(|v| v.app.desktop_id.as_str()).collect();
    assert_eq!(ids, ["a.desktop", "out.desktop"]);
    assert!(
        add_local_app(&hub, &apps, vec![], "own.desktop")
            .await
            .is_err()
    );
}

/// Only an app of the current list can be added; the string from the
/// user interface never names a file or a command.
#[tokio::test]
async fn local_app_add_needs_an_app_of_the_list() {
    let (hub, f) = hub_with_fakes("local-add-unknown");
    f.flatpak_with(&[tools::Installation::User]);
    let apps = [installed_program("a.desktop", "/bin/sh")];
    for bad in [
        "b.desktop",
        "/bin/sh",
        "../a.desktop",
        "",
        &"x".repeat(5000),
    ] {
        let err = add_local_app(&hub, &apps, vec![], bad).await.unwrap_err();
        assert!(err.contains("not an app on this computer"), "{err}");
    }
    assert!(!hub.tools_dir.exists());
    assert!(f.calls().is_empty());
}

/// An app the catalog knows is added like from the workshop, under the
/// catalog id.
#[tokio::test]
async fn local_app_add_takes_the_catalog_way() {
    let (hub, f) = hub_with_fakes("local-add-catalog");
    f.flatpak_with(&[tools::Installation::System]);
    let apps = [installed_flatpak("x.desktop", "net.example.demo")];
    let inst = add_local_app(&hub, &apps, vec![flatpak_app("demo")], "x.desktop")
        .await
        .unwrap();
    assert_eq!(inst.id(), "demo");
    let saved = recorded(&hub, "demo").unwrap();
    assert!(saved.adopted);
    assert_eq!(saved.installation, tools::Installation::System);
    assert_eq!(saved.window, tools::WindowMode::Hub);
    assert!(f.calls().iter().all(|c| c.starts_with("flatpak info ")));
    // Twice is refused.
    let err = add_local_app(&hub, &apps, vec![flatpak_app("demo")], "x.desktop")
        .await
        .unwrap_err();
    assert!(err.contains("already in tuxhub"), "{err}");
}

/// A Flatpak whose remote flatpak did not name when the list was read is
/// asked again; one that is there but names no remote is not added for
/// good as a program tuxhub only starts: the user can try again.
#[tokio::test]
async fn a_flatpak_without_remote_is_not_added_as_a_launcher() {
    let (hub, f) = hub_with_fakes("local-no-origin");
    let mut app = installed_flatpak("x.desktop", "net.example.demo");
    if let local_apps::LocalSource::Flatpak { origin, .. } = &mut app.source {
        *origin = None;
    }
    let apps = [app];
    f.flatpak_from(&[tools::Installation::User], "");
    let err = add_local_app(&hub, &apps, vec![], "x.desktop")
        .await
        .unwrap_err();
    assert!(err.contains("try again"), "{err}");
    assert!(tools::load_all(&hub.tools_dir).is_empty());

    f.flatpak_from(&[tools::Installation::User], "flathub");
    let inst = add_local_app(&hub, &apps, vec![], "x.desktop")
        .await
        .unwrap();
    assert!(matches!(&inst.entry.source, Source::Flatpak { remote, .. } if remote == "flathub"));
}

/// tuxhub can't tell whether a script or a shared launcher runs, so such
/// an app can't start in the hub: it opens in its own window from the
/// start. Its own program keeps the default.
#[tokio::test]
async fn apps_of_unknown_run_state_start_in_their_own_window() {
    let (hub, _f) = hub_with_fakes("local-add-unknown");
    let dir = hub.tools_dir.parent().unwrap().join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("office");
    std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let own = dir.join("calc");
    std::fs::copy("/usr/bin/true", &own).unwrap();
    let apps = [
        installed_program("office.desktop", script.to_str().unwrap()),
        installed_program("shell.desktop", "/bin/sh"),
        installed_program("calc.desktop", own.to_str().unwrap()),
    ];
    for (desktop_id, window) in [
        ("office.desktop", tools::WindowMode::Own),
        ("shell.desktop", tools::WindowMode::Own),
        ("calc.desktop", tools::WindowMode::default()),
    ] {
        let inst = add_local_app(&hub, &apps, vec![], desktop_id)
            .await
            .unwrap();
        let saved = recorded(&hub, inst.id()).unwrap();
        assert_eq!(saved.window, window, "{desktop_id}");
    }
}

/// An app that starts at login already runs: it opens in its own window.
#[tokio::test]
async fn local_app_add_stores_the_command() {
    let (hub, _f) = hub_with_fakes("local-add-launcher");
    let mut app = installed_program("Some App.desktop", "/bin/sh");
    app.autostart = true;
    let inst = add_local_app(&hub, &[app.clone()], vec![], "Some App.desktop")
        .await
        .unwrap();
    assert_eq!(inst.id(), "local.some-app-db64a060");
    let saved = recorded(&hub, "local.some-app-db64a060").unwrap();
    assert!(saved.adopted);
    assert_eq!(saved.window, tools::WindowMode::Own);
    assert!(matches!(
        &saved.entry.source,
        Source::Launcher { desktop_id, command }
            if desktop_id == "Some App.desktop" && command == &["/bin/sh"]
    ));
    assert!(can_launch(&saved, &saved.manifest(&hub.tools_dir)));
    let err = add_local_app(&hub, &[app], vec![], "Some App.desktop")
        .await
        .unwrap_err();
    assert!(err.contains("already in tuxhub"), "{err}");

    // Leaving the sidebar keeps the app on the computer.
    forget(&hub, "local.some-app-db64a060").unwrap();
    assert!(recorded(&hub, "local.some-app-db64a060").is_none());
    assert!(Path::new("/bin/sh").is_file());
}

#[tokio::test]
async fn local_app_views_tell_the_sidebar_state() {
    let (hub, f) = hub_with_fakes("local-views");
    f.flatpak_with(&[tools::Installation::User]);
    f.set(
        "flatpak",
        "[ \"$1\" = ps ] && echo net.example.demo\nexit 0",
    );
    // Programs of their own: a shared one like /bin/sh always runs
    // somewhere, and the run state of a script is unknown.
    let (run_a, run_b) = (f.dir.join("run-a"), f.dir.join("run-b"));
    for program in [&run_a, &run_b] {
        std::fs::copy("/usr/bin/true", program).unwrap();
    }
    let apps = vec![
        installed_flatpak("x.desktop", "net.example.demo"),
        installed_program("a.desktop", run_a.to_str().unwrap()),
        installed_program("b.desktop", run_b.to_str().unwrap()),
    ];
    let catalog = vec![flatpak_app("demo")];
    record(
        &hub,
        &Installed {
            adopted: true,
            ..Installed::new(flatpak_app("demo"))
        },
    );
    add_local_app(&hub, &apps, catalog.clone(), "a.desktop")
        .await
        .unwrap();
    hub.updates
        .lock()
        .unwrap()
        .insert("demo".into(), "2.0".into());
    let views = local_app_views(&hub, apps, &catalog, &Default::default()).await;
    let state: Vec<_> = views
        .iter()
        .map(|v| {
            (
                v.app.desktop_id.as_str(),
                v.tool_id.as_str(),
                v.in_sidebar,
                v.update.as_deref(),
                v.run_state,
            )
        })
        .collect();
    assert_eq!(
        state,
        [
            ("x.desktop", "demo", true, Some("2.0"), RunState::Own),
            ("a.desktop", "local.a", true, None, RunState::Stopped),
            ("b.desktop", "local.b", false, None, RunState::Stopped),
        ]
    );
    let in_hub = ["demo".to_string()].into_iter().collect();
    let views = local_app_views(
        &hub,
        vec![installed_flatpak("x.desktop", "net.example.demo")],
        &catalog,
        &in_hub,
    )
    .await;
    assert_eq!(views[0].run_state, RunState::Hub);
}

/// The level tag of the installed apps: what the catalog says, the
/// installed manifest once it is in tuxhub, and "embedded" for an app
/// tuxhub only starts, as it has no manifest.
#[tokio::test]
async fn local_app_views_tell_the_integration() {
    let (hub, f) = hub_with_fakes("local-integration");
    f.set("run-a", "exit 0");
    let run_a = f.dir.join("run-a");
    let mut listed = flatpak_app("demo");
    listed.integration = Some(tools::Integration::Standalone);
    let unlisted = flatpak_app("other");
    let apps = vec![
        installed_flatpak("x.desktop", "net.example.demo"),
        installed_flatpak("y.desktop", "net.example.other"),
        installed_program("a.desktop", run_a.to_str().unwrap()),
    ];
    let catalog = vec![listed, unlisted];
    let views = local_app_views(&hub, apps.clone(), &catalog, &Default::default()).await;
    let levels: Vec<_> = views.iter().map(|v| v.integration).collect();
    assert_eq!(
        levels,
        [
            Some(tools::Integration::Standalone),
            None,
            Some(tools::Integration::Embedded),
        ]
    );
    add_local_app(&hub, &apps, catalog.clone(), "a.desktop")
        .await
        .unwrap();
    let views = local_app_views(&hub, apps, &catalog, &Default::default()).await;
    assert_eq!(views[2].integration, Some(tools::Integration::Embedded));
}

/// An app started through a shell runs as bash, like the user's terminals:
/// tuxhub cannot tell whether it runs and never quits it.
#[tokio::test]
async fn shared_launchers_are_never_quit() {
    let (hub, _f) = hub_with_fakes("local-shared-quit");
    let mut app = installed_program("s.desktop", "/bin/sh");
    app.command = vec!["/bin/sh".into(), "-c".into(), "x".into()];
    let inst = add_local_app(&hub, &[app], vec![], "s.desktop")
        .await
        .unwrap();
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Unknown);
    assert_eq!(run_state(&hub, true, &inst).await, RunState::Hub);
    assert!(!app_is_running(&hub, &inst).await);
    let err = can_quit(&hub, &inst).unwrap_err();
    assert!(err.contains("not started and stopped by tuxhub"), "{err}");
    // `quit_app` is not called here: a regression would end the user's shells.
    assert!(tools::app_program(&hub.tools_dir, &inst).is_none());
}

/// An app lands in the sidebar once: a second start menu entry of the
/// same Flatpak, or its catalog entry, finds the record already there.
#[tokio::test]
async fn an_app_lands_in_the_sidebar_once() {
    let (hub, f) = hub_with_fakes("local-once");
    f.flatpak_with(&[tools::Installation::User]);
    let apps = vec![
        installed_flatpak("x.desktop", "net.example.demo"),
        installed_flatpak("y.desktop", "net.example.demo"),
    ];
    add_local_app(&hub, &apps, vec![], "x.desktop")
        .await
        .unwrap();
    let catalog = vec![flatpak_app("demo")];
    for catalog in [vec![], catalog.clone()] {
        let views = local_app_views(&hub, apps.clone(), &catalog, &Default::default()).await;
        let state: Vec<_> = views
            .iter()
            .map(|v| (v.tool_id.as_str(), v.in_sidebar))
            .collect();
        assert_eq!(state, [("local.x", true), ("local.x", true)]);
        let err = add_local_app(&hub, &apps, catalog.clone(), "y.desktop")
            .await
            .unwrap_err();
        assert!(err.contains("already in tuxhub"), "{err}");
    }
    let err = adopt_entry(&hub, catalog, "demo").await.unwrap_err();
    assert!(err.contains("already in tuxhub"), "{err}");
    assert_eq!(tools::load_all(&hub.tools_dir).len(), 1);

    // Two apps of one package with their own programs are two apps; the
    // same program again is not.
    let (one, two) = (f.dir.join("one"), f.dir.join("two"));
    let rpm = |desktop_id: &str, program: &Path| {
        installed_app(
            desktop_id,
            local_apps::LocalSource::Rpm {
                package: "suite".into(),
            },
            &[program.to_str().unwrap()],
        )
    };
    let apps = vec![
        rpm("one.desktop", &one),
        rpm("two.desktop", &two),
        rpm("one-again.desktop", &one),
    ];
    f.set("rpm", "echo suite");
    for (desktop_id, ok) in [
        ("one.desktop", true),
        ("two.desktop", true),
        ("one-again.desktop", false),
    ] {
        let out = add_local_app(&hub, &apps, vec![], desktop_id).await;
        assert_eq!(out.is_ok(), ok, "{desktop_id}: {:?}", out.err());
    }
}

/// "Own window" of an app added from this computer starts it even when
/// it runs: the app raises its own window. A tuxhub tool that runs is
/// not started a second time, and the caller learns nothing started.
#[tokio::test]
async fn own_window_starts_a_running_adopted_app() {
    let (hub, f) = hub_with_fakes("local-own-window");
    let program = f.dir.join("app");
    std::fs::copy("/usr/bin/sleep", &program).unwrap();
    let mut running = tools::spawn_copied(&program, &["30"]).await;
    let mut app = installed_program("s.desktop", program.to_str().unwrap());
    app.command = vec![program.to_str().unwrap().into(), "0".into()];
    let inst = add_local_app(&hub, &[app], vec![], "s.desktop")
        .await
        .unwrap();
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Own);
    assert_eq!(launch_tool(&hub, &inst).await, Ok(true));
    running.kill().unwrap();
    running.wait().unwrap();

    let (hub, base, tool) =
        hub_with_tool("own-window-tool", json!({ "run": { "command": "app" } }));
    let inst = tools::load(&hub.tools_dir, "livedemo").unwrap();
    let mut child = tools::spawn_copied(&tool.join("app"), &["30"]).await;
    assert_eq!(launch_tool(&hub, &inst).await, Ok(false));
    child.kill().unwrap();
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&base);
}

/// An app whose program is a `#!` script runs as its interpreter: tuxhub
/// cannot tell whether it runs, rather than calling it stopped.
#[tokio::test]
async fn script_programs_have_an_unknown_run_state() {
    let (hub, f) = hub_with_fakes("local-script-state");
    f.set("script-app", "exit 0");
    let script = f.dir.join("script-app");
    let app = installed_program("s.desktop", script.to_str().unwrap());
    let inst = add_local_app(&hub, &[app], vec![], "s.desktop")
        .await
        .unwrap();
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Unknown);
    assert_eq!(run_state(&hub, true, &inst).await, RunState::Hub);
}

/// tuxhub never removes an app it only added from this computer.
#[tokio::test]
async fn added_apps_are_not_uninstalled() {
    let (hub, _f) = hub_with_fakes("local-uninstall");
    let apps = [installed_program("a.desktop", "/bin/sh")];
    let inst = add_local_app(&hub, &apps, vec![], "a.desktop")
        .await
        .unwrap();
    assert!(tools::check_removable(&inst).is_err());
    assert!(tools::check_removable(&Installed::new(flatpak_app("demo"))).is_ok());
}

/// (missing, duplicate) of a tool in the sidebar.
async fn sidebar_state(hub: &Hub, id: &str) -> (bool, bool) {
    let views = tool_views(hub).await;
    let v = views.iter().find(|v| v.entry.id == id).unwrap();
    (v.missing, v.duplicate)
}

#[tokio::test]
async fn adopting_both_flatpaks_shows_the_duplicate_hint() {
    let (hub, f) = hub_with_fakes("hint-adopted");
    f.flatpak_with(&[tools::Installation::User, tools::Installation::System]);
    adopt_entry(&hub, vec![flatpak_app("demo")], "demo")
        .await
        .unwrap();
    assert_eq!(sidebar_state(&hub, "demo").await, (false, true));
}

/// tuxhub installed a user copy of an app the
/// system already had. Removing the copy keeps the settings.
#[tokio::test]
async fn removes_the_own_user_copy_of_a_system_flatpak() {
    let (hub, f) = hub_with_fakes("remove-copy");
    f.flatpak_with(&[tools::Installation::User, tools::Installation::System]);
    record(&hub, &Installed::new(flatpak_app("demo")));
    std::fs::create_dir_all(&hub.settings_dir).unwrap();
    std::fs::write(hub.settings_path("demo"), "{}").unwrap();
    assert_eq!(sidebar_state(&hub, "demo").await, (false, true));

    remove_copy(&hub, "demo").await.unwrap();
    let uninstalls: Vec<String> = f
        .calls()
        .into_iter()
        .filter(|c| c.contains("uninstall"))
        .collect();
    assert_eq!(
        uninstalls,
        ["flatpak uninstall --user -y --noninteractive net.example.demo"]
    );
    let saved = recorded(&hub, "demo").unwrap();
    assert_eq!(saved.installation, tools::Installation::System);
    assert!(saved.adopted);
    assert!(hub.settings_path("demo").is_file());

    f.flatpak_with(&[tools::Installation::System]);
    assert_eq!(sidebar_state(&hub, "demo").await, (false, false));
}

#[tokio::test]
async fn remove_copy_needs_two_installations() {
    let (hub, f) = hub_with_fakes("remove-copy-once");
    f.flatpak_with(&[tools::Installation::User]);
    record(&hub, &Installed::new(flatpak_app("demo")));
    assert!(remove_copy(&hub, "demo").await.is_err());
    assert!(!f.calls().iter().any(|c| c.contains("uninstall")));
    assert_eq!(
        recorded(&hub, "demo").unwrap().installation,
        tools::Installation::User
    );
}

#[tokio::test]
async fn keeping_both_installations_hides_the_hint_for_good() {
    let (hub, f) = hub_with_fakes("keep-both");
    f.flatpak_with(&[tools::Installation::User, tools::Installation::System]);
    record(&hub, &Installed::new(flatpak_app("demo")));
    dismiss_duplicate(&hub, "demo").unwrap();
    assert!(recorded(&hub, "demo").unwrap().duplicate_dismissed);
    // A new hub reads the same tool.json, as after a restart.
    let mut again = Hub::for_test(hub.tools_dir.clone(), hub.settings_dir.clone());
    again.programs = f.programs.clone();
    assert_eq!(sidebar_state(&again, "demo").await, (false, false));
    assert!(!f.calls().iter().any(|c| c.contains("uninstall")));
}

#[tokio::test]
async fn a_moved_flatpak_follows_the_remaining_installation() {
    let (hub, f) = hub_with_fakes("moved");
    f.flatpak_with(&[tools::Installation::System]);
    record(&hub, &Installed::new(flatpak_app("demo")));
    assert_eq!(sidebar_state(&hub, "demo").await, (false, false));
    let saved = recorded(&hub, "demo").unwrap();
    assert_eq!(saved.installation, tools::Installation::System);
    assert!(saved.adopted);
}

#[tokio::test]
async fn an_app_removed_elsewhere_is_missing() {
    let (hub, f) = hub_with_fakes("missing");
    f.flatpak_with(&[]);
    f.set("rpm", "exit 1");
    record(&hub, &Installed::new(flatpak_app("demo")));
    record(&hub, &Installed::new(package_app("clock")));
    assert_eq!(sidebar_state(&hub, "demo").await, (true, false));
    assert_eq!(sidebar_state(&hub, "clock").await, (true, false));
    // The entry stays until the user decides.
    assert!(recorded(&hub, "demo").is_some());
}

fn adopted_system_flatpak(hub: &Hub) -> Installed {
    let inst = Installed {
        adopted: true,
        installation: tools::Installation::System,
        ..Installed::new(flatpak_app("demo"))
    };
    record(hub, &inst);
    std::fs::create_dir_all(&hub.settings_dir).unwrap();
    std::fs::write(hub.settings_path("demo"), "{}").unwrap();
    std::fs::write(hub.dyn_shortcuts_path("demo"), "[]").unwrap();
    inst
}

#[tokio::test]
async fn forgetting_an_adopted_app_runs_nothing() {
    let (hub, f) = hub_with_fakes("forget");
    f.flatpak_with(&[tools::Installation::System]);
    adopted_system_flatpak(&hub);
    forget(&hub, "demo").unwrap();
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    assert!(recorded(&hub, "demo").is_none());
    assert!(!hub.tools_dir.join("demo").exists());
    assert!(!hub.settings_path("demo").exists());
    assert!(!hub.dyn_shortcuts_path("demo").exists());
}

/// Only tools without files of their own can leave tuxhub without being
/// uninstalled.
#[test]
fn forget_leaves_tools_with_files_alone() {
    let (hub, _f) = hub_with_fakes("forget-release");
    let release = workshop_entry("release", json!({ "type": "github-release", "asset": "*" }));
    record(&hub, &Installed::new(release));
    assert!(forget(&hub, "release").is_err());
    assert!(recorded(&hub, "release").is_some());
}

#[tokio::test]
async fn uninstalls_an_adopted_flatpak_from_its_installation() {
    let (hub, f) = hub_with_fakes("uninstall-system");
    f.flatpak_with(&[tools::Installation::System]);
    let inst = adopted_system_flatpak(&hub);
    tools::uninstall(&hub.tools_dir, &hub.programs, &inst)
        .await
        .unwrap();
    assert_eq!(
        f.calls(),
        ["flatpak uninstall --system -y --noninteractive net.example.demo"]
    );
    assert!(recorded(&hub, "demo").is_none());
}

/// An app adopted from this computer that is a Flatpak (`local.*`).
fn adopted_local_flatpak(hub: &Hub) -> Installed {
    let entry = workshop_entry(
        "local.demo",
        json!({ "type": "flatpak", "flatpak_id": "net.example.demo" }),
    );
    let inst = Installed {
        adopted: true,
        installation: tools::Installation::System,
        ..Installed::new(entry)
    };
    record(hub, &inst);
    inst
}

/// An adopted Flatpak is updated by flatpak in its own installation; the
/// workshop is never asked for it.
#[tokio::test]
async fn updates_an_adopted_flatpak_through_flatpak() {
    let (hub, f) = hub_with_fakes("update-adopted-flatpak");
    f.flatpak_with(&[tools::Installation::System]);
    let inst = adopted_local_flatpak(&hub);
    assert_eq!(
        updated_in_place(Some(&inst)).map(Installed::id),
        Some(inst.id())
    );
    let app = tauri::test::mock_app();
    update_in_place(app.handle(), &hub, &inst).await.unwrap();
    assert_eq!(
        f.calls(),
        ["flatpak update --system -y --noninteractive net.example.demo"]
    );
    let saved = recorded(&hub, "local.demo").unwrap();
    assert_eq!(json!(saved.entry), json!(inst.entry));
    assert!(saved.adopted);
    assert_eq!(saved.installation, tools::Installation::System);

    // A user installation is updated as one.
    let user = Installed {
        installation: tools::Installation::User,
        ..inst
    };
    record(&hub, &user);
    update_in_place(app.handle(), &hub, &user).await.unwrap();
    assert_eq!(
        f.calls().last().map(String::as_str),
        Some("flatpak update --user -y --noninteractive net.example.demo")
    );
}

/// A Flatpak of the workshop takes the workshop way, even when it was on
/// the computer before tuxhub.
#[test]
fn workshop_apps_are_not_updated_in_place() {
    let (hub, _f) = hub_with_fakes("update-workshop-flatpak");
    let inst = adopted_system_flatpak(&hub);
    assert!(updated_in_place(Some(&inst)).is_none());
    assert!(updated_in_place(None).is_none());
}

/// A launcher has no updates: none is offered, and an update fails
/// without running anything or asking the workshop.
#[tokio::test]
async fn an_adopted_launcher_has_no_update() {
    let (hub, f) = hub_with_fakes("update-launcher");
    let entry = workshop_entry(
        "local.clock",
        json!({ "type": "launcher", "desktop_id": "clock.desktop", "command": ["/usr/bin/true"] }),
    );
    let inst = Installed {
        adopted: true,
        ..Installed::new(entry)
    };
    record(&hub, &inst);
    assert_eq!(tools::check_update(&inst, &hub.programs).await, Ok(None));
    assert!(updated_in_place(Some(&inst)).is_some());
    let app = tauri::test::mock_app();
    let err = update_in_place(app.handle(), &hub, &inst)
        .await
        .unwrap_err();
    assert!(err.contains("no updates"), "{err}");
    assert!(!err.contains("workshop"), "{err}");
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    assert_eq!(json!(recorded(&hub, "local.clock").unwrap()), json!(inst));
}

#[tokio::test]
async fn uninstalling_an_app_that_is_gone_succeeds() {
    let (hub, f) = hub_with_fakes("uninstall-gone");
    f.set(
        "flatpak",
        "echo \"error: No installed refs found for \u{2018}net.example.demo\u{2019}\" >&2\nexit 1",
    );
    let inst = adopted_system_flatpak(&hub);
    tools::uninstall(&hub.tools_dir, &hub.programs, &inst)
        .await
        .unwrap();
    assert!(recorded(&hub, "demo").is_none());
}

#[tokio::test]
async fn installing_a_missing_app_makes_an_own_user_installation() {
    let (hub, f) = hub_with_fakes("reinstall");
    f.flatpak_with(&[]);
    adopted_system_flatpak(&hub);
    let app = tauri::test::mock_app();
    install_entry(app.handle(), &hub, &flatpak_app("demo"))
        .await
        .unwrap();
    assert!(f.calls().contains(
        &"flatpak install --user -y --noninteractive flathub net.example.demo".to_string()
    ));
    let saved = recorded(&hub, "demo").unwrap();
    assert!(!saved.adopted);
    assert_eq!(saved.installation, tools::Installation::User);
}

/// A flatpak that has the app in the given installations and lists
/// `updates` for `remote-ls --updates`.
fn flatpak_with_updates(f: &tools::Fakes, installed: &[tools::Installation], updates: &str) {
    flatpak_with_versions(f, installed, "", updates);
}

/// Like [`flatpak_with_updates`], and `list` prints `versions`.
fn flatpak_with_versions(
    f: &tools::Fakes,
    installed: &[tools::Installation],
    versions: &str,
    updates: &str,
) {
    flatpak_with_remotes(f, installed, versions, updates, "");
}

/// Like [`flatpak_with_versions`], and `remotes` prints `remotes`.
fn flatpak_with_remotes(
    f: &tools::Fakes,
    installed: &[tools::Installation],
    versions: &str,
    updates: &str,
    remotes: &str,
) {
    let flags: Vec<&str> = installed.iter().map(|i| i.flag()).collect();
    f.set(
            "flatpak",
            &format!(
                "case \"$1\" in\n info) case \" {} \" in *\" $2 \"*) exit 0;; esac; exit 1;;\n list) printf '{versions}';;\n remotes) printf '{remotes}';;\n remote-ls) printf '{updates}';;\nesac\nexit 0",
                flags.join(" ")
            ),
        );
}

/// Flatpaks of an OCI registry, such as those of Fedora, list a made-up
/// commit as an update forever; only a new version counts there.
#[tokio::test]
async fn oci_registries_only_count_new_versions() {
    let (hub, f) = hub_with_fakes("flatpak-update-oci");
    let inst = adopted_system_flatpak(&hub);
    let remotes = "fedora\\toci\\nflathub\\t\\n";
    let installed = "net.example.demo\\t2.3.0\\n";
    let check = || tools::check_update(&inst, &hub.programs);
    for (update, expected) in [
        ("net.example.demo\\t2.3.0\\tabcdef012345\\tfedora\\n", None),
        ("net.example.demo\\t\\tabcdef012345\\tfedora\\n", None),
        (
            "net.example.demo\\t2.4.0\\tabcdef012345\\tfedora\\n",
            Some("2.4.0"),
        ),
        (
            "net.example.demo\\t2.3.0\\tabcdef012345\\tflathub\\n",
            Some("2.3.0 (abcdef012345)"),
        ),
    ] {
        flatpak_with_remotes(
            &f,
            &[tools::Installation::System],
            installed,
            update,
            remotes,
        );
        assert_eq!(check().await.unwrap().as_deref(), expected, "{update}");
    }
}

#[tokio::test]
async fn finds_flatpak_updates_in_the_used_installation() {
    let (hub, f) = hub_with_fakes("flatpak-update-check");
    let inst = adopted_system_flatpak(&hub);
    flatpak_with_updates(
        &f,
        &[tools::Installation::System],
        "net.example.other\\t1.0\\tabc\\nnet.example.demo\\t2.3.0\\t0123456789ab\\n",
    );
    assert_eq!(
        tools::check_update(&inst, &hub.programs)
            .await
            .unwrap()
            .as_deref(),
        Some("2.3.0")
    );
    assert!(
            f.calls().contains(
                &"flatpak remote-ls --updates --app --system --columns=application,version,commit,origin"
                    .to_string()
            ),
            "{:?}",
            f.calls()
        );

    // Without a version the commit tells the update apart.
    flatpak_with_updates(
        &f,
        &[tools::Installation::System],
        "net.example.demo\\t\\t0123456789ab\\n",
    );
    assert_eq!(
        tools::check_update(&inst, &hub.programs)
            .await
            .unwrap()
            .as_deref(),
        Some("0123456789ab")
    );

    flatpak_with_updates(
        &f,
        &[tools::Installation::System],
        "net.example.other\\t1.0\\tabc\\n",
    );
    assert_eq!(
        tools::check_update(&inst, &hub.programs).await.unwrap(),
        None
    );

    // A new commit of the installed version is named by its commit, so
    // the button never offers the version that is already there.
    let update = "net.example.demo\\t2.3.0\\t0123456789abcdef\\n";
    flatpak_with_versions(
        &f,
        &[tools::Installation::System],
        "net.example.other\\t2.2.0\\nnet.example.demo\\t2.3.0\\n",
        update,
    );
    assert_eq!(
        tools::check_update(&inst, &hub.programs)
            .await
            .unwrap()
            .as_deref(),
        Some("2.3.0 (0123456789ab)")
    );
    assert!(
        f.calls()
            .contains(&"flatpak list --app --system --columns=application,version".to_string()),
        "{:?}",
        f.calls()
    );
    flatpak_with_versions(
        &f,
        &[tools::Installation::System],
        "net.example.demo\\t2.2.0\\n",
        update,
    );
    assert_eq!(
        tools::check_update(&inst, &hub.programs)
            .await
            .unwrap()
            .as_deref(),
        Some("2.3.0")
    );
}

#[tokio::test]
async fn updates_a_flatpak_in_its_installation() {
    let (hub, f) = hub_with_fakes("flatpak-update");
    flatpak_with_updates(&f, &[tools::Installation::System], "");
    adopted_system_flatpak(&hub);
    let app = tauri::test::mock_app();
    let inst = install_entry(app.handle(), &hub, &flatpak_app("demo"))
        .await
        .unwrap();
    let changes: Vec<String> = f
        .calls()
        .into_iter()
        .filter(|c| !c.starts_with("flatpak info "))
        .collect();
    assert_eq!(
        changes,
        ["flatpak update --system -y --noninteractive net.example.demo"]
    );
    assert!(inst.adopted);
    let saved = recorded(&hub, "demo").unwrap();
    assert!(saved.adopted);
    assert_eq!(saved.installation, tools::Installation::System);
}

/// The recorded installation is gone, the other one has the app: an
/// update goes there instead of installing a second copy.
#[tokio::test]
async fn updating_a_moved_flatpak_never_installs_a_second_copy() {
    let (hub, f) = hub_with_fakes("update-moved");
    flatpak_with_updates(&f, &[tools::Installation::System], "");
    record(&hub, &Installed::new(flatpak_app("demo")));
    let app = tauri::test::mock_app();
    install_entry(app.handle(), &hub, &flatpak_app("demo"))
        .await
        .unwrap();
    let changes: Vec<String> = f
        .calls()
        .into_iter()
        .filter(|c| !c.starts_with("flatpak info "))
        .collect();
    assert_eq!(
        changes,
        ["flatpak update --system -y --noninteractive net.example.demo"]
    );
    let saved = recorded(&hub, "demo").unwrap();
    assert_eq!(saved.installation, tools::Installation::System);
    assert!(saved.adopted);
}

/// A query that hangs says nothing about the installation: the record
/// keeps pointing where it did.
#[tokio::test]
async fn a_hanging_query_does_not_move_a_flatpak() {
    let (mut hub, f) = hub_with_fakes("hang-no-move");
    hub.programs.timeout = std::time::Duration::from_millis(300);
    f.set(
        "flatpak",
        "case \"$2\" in --user) exec sleep 30;; --system) exit 0;; esac\nexit 1",
    );
    record(&hub, &Installed::new(flatpak_app("demo")));
    assert_eq!(sidebar_state(&hub, "demo").await, (false, false));
    let saved = recorded(&hub, "demo").unwrap();
    assert_eq!(saved.installation, tools::Installation::User);
    assert!(!saved.adopted);
}

/// The update of an adopted system package keeps it adopted; installing
/// a missing one makes it tuxhub's own.
#[test]
fn updates_keep_an_adopted_package_adopted() {
    let previous = Installed {
        adopted: true,
        ..Installed::new(package_app("clock"))
    };
    let new = Installed {
        version: Some("v2".into()),
        ..Installed::new(package_app("clock"))
    };
    assert!(carry_over(Some(&previous), true, new.clone()).adopted);
    assert!(!carry_over(Some(&previous), false, new.clone()).adopted);
    assert!(!carry_over(None, true, new).adopted);
}

/// A workshop entry that no longer is the same Flatpak does not replace
/// the record of the installed one.
#[tokio::test]
async fn a_flatpak_update_keeps_the_entry_of_the_installed_app() {
    let (hub, f) = hub_with_fakes("update-other-entry");
    flatpak_with_updates(&f, &[tools::Installation::User], "");
    record(&hub, &Installed::new(flatpak_app("demo")));
    let release = workshop_entry("demo", json!({ "type": "github-release", "asset": "*" }));
    let app = tauri::test::mock_app();
    install_entry(app.handle(), &hub, &release).await.unwrap();
    let saved = recorded(&hub, "demo").unwrap();
    assert!(
        matches!(saved.entry.source, Source::Flatpak { .. }),
        "{:?}",
        saved.entry.source
    );
}

#[test]
fn an_unknown_integration_keeps_the_workshop() {
    let entries = parse_workshop(
        r#"[
                {"id": "a", "name": "A", "integration": "foo",
                 "source": {"type": "flatpak", "flatpak_id": "net.example.A"}},
                {"id": "b", "name": "B", "integration": "embedded",
                 "source": {"type": "flatpak", "flatpak_id": "net.example.B"}}
            ]"#,
    )
    .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].integration, None);
    assert_eq!(entries[1].integration, Some(tools::Integration::Embedded));
}

#[tokio::test]
async fn workshop_integration_prefers_the_installed_manifest() {
    let (hub, _f) = hub_with_fakes("workshop-integration");
    let mut live = flatpak_app("live");
    live.manifest = Some(toml::from_str("live = true").unwrap());
    record(&hub, &Installed::new(live.clone()));
    let mut listed = flatpak_app("live");
    listed.integration = Some(tools::Integration::Embedded);
    let mut other = flatpak_app("other");
    other.integration = Some(tools::Integration::Standalone);
    let items = workshop_items(&hub, vec![listed, other, flatpak_app("plain")]).await;
    let levels: Vec<_> = items.iter().map(|i| i.integration).collect();
    assert_eq!(
        levels,
        [
            Some(tools::Integration::Socket),
            Some(tools::Integration::Standalone),
            None
        ]
    );
}

#[test]
fn a_record_without_window_runs_in_the_hub() {
    let inst: Installed = serde_json::from_value(json!({ "entry": flatpak_app("old") })).unwrap();
    assert_eq!(inst.window, tools::WindowMode::Hub);
}

#[test]
fn an_update_keeps_the_window() {
    let mut previous = Installed::new(flatpak_app("demo"));
    previous.window = tools::WindowMode::Own;
    let new = Installed::new(flatpak_app("demo"));
    assert_eq!(
        carry_over(Some(&previous), false, new.clone()).window,
        tools::WindowMode::Own
    );
    assert_eq!(carry_over(None, false, new).window, tools::WindowMode::Hub);
}

#[tokio::test]
async fn a_flatpak_update_keeps_the_window() {
    let (hub, f) = hub_with_fakes("flatpak-update-window");
    flatpak_with_updates(&f, &[tools::Installation::User], "");
    let mut inst = Installed::new(flatpak_app("demo"));
    inst.window = tools::WindowMode::Own;
    record(&hub, &inst);
    let app = tauri::test::mock_app();
    install_entry(app.handle(), &hub, &flatpak_app("demo"))
        .await
        .unwrap();
    assert_eq!(
        recorded(&hub, "demo").unwrap().window,
        tools::WindowMode::Own
    );
}

#[test]
fn sets_the_window_of_an_app_in_the_hub() {
    let (hub, _f) = hub_with_fakes("set-window");
    record(&hub, &Installed::new(flatpak_app("demo")));
    set_window(&hub, "demo", "own").unwrap();
    assert_eq!(
        recorded(&hub, "demo").unwrap().window,
        tools::WindowMode::Own
    );
    set_window(&hub, "demo", "hub").unwrap();
    assert_eq!(
        recorded(&hub, "demo").unwrap().window,
        tools::WindowMode::Hub
    );
}

#[test]
fn only_apps_in_the_hub_get_a_window_setting() {
    let (hub, _f) = hub_with_fakes("set-window-refused");
    let with = |id: &str, manifest: &str| {
        let mut e = flatpak_app(id);
        e.manifest = Some(toml::from_str(manifest).unwrap());
        let inst = Installed::new(e);
        record(&hub, &inst);
    };
    with("socket", "live = true");
    with("standalone", "embed = false");
    with("page", "ui = \"index.html\"");
    with("web", "web_url = \"http://localhost:1/\"");
    record(&hub, &Installed::new(flatpak_app("plain")));
    let before = |id: &str| std::fs::read(hub.tools_dir.join(id).join("tool.json")).unwrap();
    for (id, mode) in [
        ("socket", "own"),
        ("standalone", "own"),
        ("page", "own"),
        ("web", "own"),
        ("plain", "x"),
        ("plain", "Own"),
    ] {
        let saved = before(id);
        assert!(set_window(&hub, id, mode).is_err(), "{id} {mode}");
        assert_eq!(before(id), saved, "{id} {mode}");
    }
    assert!(set_window(&hub, "missing", "own").is_err());
    assert!(set_window(&hub, "../plain", "own").is_err());
    assert!(!hub.tools_dir.join("missing").exists());
}

#[tokio::test]
async fn tool_view_tells_integration_and_window() {
    let (hub, f) = hub_with_fakes("tool-view-window");
    f.flatpak_with(&[tools::Installation::User]);
    let mut inst = Installed::new(flatpak_app("demo"));
    inst.window = tools::WindowMode::Own;
    record(&hub, &inst);
    let views = tool_views(&hub).await;
    let view = views.iter().find(|v| v.entry.id == "demo").unwrap();
    assert_eq!(view.integration, tools::Integration::Embedded);
    assert_eq!(view.window, tools::WindowMode::Own);
}

/// An adopted app that starts at login is marked, found by its Flatpak
/// ID or its program; an app tuxhub installed is not.
#[tokio::test]
async fn tool_view_tells_autostart() {
    let (hub, f) = hub_with_fakes("tool-view-autostart");
    f.flatpak_with(&[tools::Installation::User]);
    std::fs::create_dir_all(&hub.autostart_dir).unwrap();
    std::fs::write(
            hub.autostart_dir.join("a.desktop"),
            "[Desktop Entry]\nType=Application\nName=A\nExec=flatpak run net.example.demo\nX-Flatpak=net.example.demo\n",
        )
        .unwrap();
    std::fs::write(
        hub.autostart_dir.join("b.desktop"),
        "[Desktop Entry]\nType=Application\nName=B\nExec=/usr/bin/launched --background\n",
    )
    .unwrap();
    let mut demo = Installed::new(flatpak_app("demo"));
    demo.adopted = true;
    record(&hub, &demo);
    let mut own = Installed::new(flatpak_app("own"));
    own.adopted = true;
    record(&hub, &own);
    let installed = Installed::new(workshop_entry(
        "installed",
        json!({ "type": "flatpak", "flatpak_id": "net.example.demo" }),
    ));
    record(&hub, &installed);
    for (id, program) in [
        ("launched", "/usr/bin/launched"),
        ("other", "/usr/bin/other"),
    ] {
        let mut inst = Installed::new(workshop_entry(
            id,
            json!({ "type": "launcher", "desktop_id": format!("{id}.desktop"), "command": [program] }),
        ));
        inst.adopted = true;
        record(&hub, &inst);
    }
    let views = tool_views(&hub).await;
    let autostart = |id: &str| views.iter().find(|v| v.entry.id == id).unwrap().autostart;
    assert!(autostart("demo"));
    assert!(!autostart("own"));
    assert!(!autostart("installed"));
    assert!(autostart("launched"));
    assert!(!autostart("other"));
}

/// Edge case 9: an app in the hub that the user runs in its own window
/// is noticed, not only apps with `embed = false`.
#[tokio::test]
async fn notices_an_app_in_its_own_window() {
    let (hub, base, tool) = hub_with_tool("own-window", json!({ "run": { "command": "app" } }));
    let inst = tools::load(&hub.tools_dir, "livedemo").unwrap();
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Stopped);
    let mut child = tools::spawn_copied(&tool.join("app"), &["30"]).await;
    assert!(app_is_running(&hub, &inst).await);
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Own);
    assert_eq!(run_state(&hub, true, &inst).await, RunState::Hub);
    quit_app(&hub, &inst, std::time::Duration::from_secs(3))
        .await
        .unwrap();
    assert!(exits_soon(&mut child).await, "the program still runs");
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Stopped);
    let _ = std::fs::remove_dir_all(&base);
}

/// Edge case 10: a Flatpak in its own window is found with `flatpak ps`;
/// without an answer the state is unknown.
#[tokio::test]
async fn run_state_of_a_flatpak() {
    let (hub, f) = hub_with_fakes("run-state-flatpak");
    let inst = Installed::new(flatpak_app("demo"));
    record(&hub, &inst);
    f.set("flatpak", "echo net.example.demo");
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Own);
    f.set("flatpak", "echo net.example.other");
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Stopped);
    f.set("flatpak", "exit 1");
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Unknown);
    assert_eq!(run_state(&hub, true, &inst).await, RunState::Hub);
}

#[tokio::test]
async fn quitting_a_flatpak_uses_flatpak_kill() {
    let (hub, f) = hub_with_fakes("quit-flatpak");
    let state = f.dir.join("running");
    std::fs::write(&state, "net.example.demo\n").unwrap();
    f.set(
        "flatpak",
        &format!(
            "case \"$1\" in ps) cat '{0}';; kill) : > '{0}';; esac",
            state.display()
        ),
    );
    let inst = Installed::new(flatpak_app("demo"));
    record(&hub, &inst);
    // Removing a copy or uninstalling leaves a running Flatpak alone, as
    // before; only quitting it and updates end it.
    quit_app(&hub, &inst, std::time::Duration::from_millis(300))
        .await
        .unwrap();
    assert!(!f.calls().iter().any(|c| c.starts_with("flatpak kill")));
    quit_running(&hub, &inst, std::time::Duration::from_millis(300))
        .await
        .unwrap();
    assert!(
        f.calls()
            .contains(&"flatpak kill net.example.demo".to_string())
    );
    assert_eq!(run_state(&hub, false, &inst).await, RunState::Stopped);
}

/// Edge case 11: the update of a running app with fake steps.
#[tokio::test]
async fn updates_a_running_app_in_order() {
    use std::sync::{Arc, Mutex};
    let steps = Arc::new(Mutex::new(Vec::<&str>::new()));
    let step = |name: &'static str, ok: bool| {
        let steps = steps.clone();
        move || async move {
            steps.lock().unwrap().push(name);
            if ok {
                Ok(())
            } else {
                Err(format!("{name} failed"))
            }
        }
    };

    let out = update_running(
        RunState::Own,
        true,
        step("quit", true),
        step("update", true),
    )
    .await
    .unwrap();
    assert_eq!(out.state, RunState::Own);
    assert_eq!(out.error, None);
    assert_eq!(*steps.lock().unwrap(), ["quit", "update"]);

    // Quitting fails: nothing is updated, nothing to restart.
    steps.lock().unwrap().clear();
    let err = update_running(
        RunState::Own,
        true,
        step("quit", false),
        step("update", true),
    )
    .await
    .unwrap_err();
    assert_eq!(err, "quit failed");
    assert_eq!(*steps.lock().unwrap(), ["quit"]);

    // The update fails: the app is started again where it ran.
    steps.lock().unwrap().clear();
    let out = update_running(
        RunState::Own,
        true,
        step("quit", true),
        step("update", false),
    )
    .await
    .unwrap();
    assert_eq!(out.state, RunState::Own);
    assert_eq!(out.error.as_deref(), Some("update failed"));
    assert_eq!(*steps.lock().unwrap(), ["quit", "update"]);

    // A stopped app is not quit.
    steps.lock().unwrap().clear();
    let out = update_running(
        RunState::Stopped,
        false,
        step("quit", true),
        step("update", true),
    )
    .await
    .unwrap();
    assert_eq!(out.state, RunState::Stopped);
    assert_eq!(*steps.lock().unwrap(), ["update"]);

    // A running app is never quit without the user's yes.
    for before in [RunState::Hub, RunState::Own, RunState::Unknown] {
        steps.lock().unwrap().clear();
        assert!(
            update_running(before, false, step("quit", true), step("update", true))
                .await
                .is_err()
        );
        assert!(steps.lock().unwrap().is_empty(), "{before:?}");
    }
}

/// An update of a downloaded app keeps "Own window" in its record.
#[test]
fn an_update_stores_the_kept_window() {
    let (hub, _f) = hub_with_fakes("update-stores-window");
    let release = workshop_entry("demo", json!({ "type": "github-release", "asset": "*" }));
    let mut previous = Installed::new(release.clone());
    previous.window = tools::WindowMode::Own;
    previous.version = Some("v1".into());
    // What tools::install leaves behind: a fresh record of the new version.
    let mut fresh = Installed::new(release);
    fresh.version = Some("v2".into());
    record(&hub, &fresh);
    let inst = record_after_install(&hub, Some(&previous), false, fresh).unwrap();
    assert_eq!(inst.window, tools::WindowMode::Own);
    let saved = recorded(&hub, "demo").unwrap();
    assert_eq!(saved.window, tools::WindowMode::Own);
    assert_eq!(saved.version.as_deref(), Some("v2"));
}

// ------------------------------------------------------------ Sidebar

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn sidebar_saved(hub: &Hub) -> Option<sidebar::Sidebar> {
    sidebar::load(&sidebar_file(hub))
}

/// Tools in tuxhub, installed by it (not adopted).
fn own_tools(hub: &Hub, list: &[&str]) {
    for id in list {
        record(hub, &Installed::new(flatpak_app(id)));
    }
}

#[tokio::test]
async fn sidebar_without_file_is_sorted_by_name() {
    let (hub, _f) = hub_with_fakes("sidebar-default");
    own_tools(&hub, &["zeta", "alpha", "mid"]);
    assert_eq!(current_order(&hub), ids(&["alpha", "mid", "zeta"]));
}

#[tokio::test]
async fn pin_of_a_missing_app_changes_nothing() {
    let (hub, f) = hub_with_fakes("sidebar-pin-missing");
    own_tools(&hub, &["alpha"]);
    let apps = [installed_program("a.desktop", "/bin/sh")];
    for bad in ["desktop:b.desktop", "desktop:", "nope", "../x"] {
        let err = pin_tools(&hub, &apps, vec![], &ids(&[bad]), None)
            .await
            .unwrap_err();
        assert!(
            err.contains("not an app on this computer") || err.contains("unknown tool"),
            "{bad}: {err}"
        );
    }
    let long = format!("desktop:{}", "x".repeat(256));
    let err = pin_tools(&hub, &apps, vec![], &[long], None)
        .await
        .unwrap_err();
    assert!(err.contains("not an app on this computer"), "{err}");
    // A bad id among good ones stops all of them.
    let err = pin_tools(
        &hub,
        &apps,
        vec![],
        &ids(&["desktop:a.desktop", "desktop:b.desktop"]),
        None,
    )
    .await
    .unwrap_err();
    assert!(err.contains("not an app on this computer"), "{err}");
    assert_eq!(tools::load_all(&hub.tools_dir).len(), 1);
    assert_eq!(sidebar_saved(&hub), None);
    assert!(f.calls().is_empty());
}

#[tokio::test]
async fn pinning_an_app_twice_keeps_one_record_and_its_place() {
    let (hub, _f) = hub_with_fakes("sidebar-pin-twice");
    own_tools(&hub, &["alpha", "beta"]);
    // Two start menu entries of one program.
    let mut a = installed_program("office-writer.desktop", "/bin/sh");
    a.name = "Writer".into();
    let apps = [
        a.clone(),
        installed_program("office-calc.desktop", "/bin/sh"),
    ];
    let order = pin_tools(
        &hub,
        &apps,
        vec![],
        &ids(&["desktop:office-writer.desktop"]),
        Some(1),
    )
    .await
    .unwrap();
    let writer = local_apps::local_id("office-writer.desktop");
    assert_eq!(
        order,
        vec!["alpha".to_string(), writer.clone(), "beta".into()]
    );
    // Pinned already: stays where it is.
    let again = pin_tools(
        &hub,
        &apps,
        vec![],
        &ids(&["desktop:office-writer.desktop"]),
        Some(0),
    )
    .await
    .unwrap();
    assert_eq!(again, order);
    assert_eq!(tools::load_all(&hub.tools_dir).len(), 3);
    assert_eq!(sidebar_saved(&hub).unwrap().order, order);
    // Several at once land in the given order at `at`; `at` past the end
    // means the end.
    let order = pin_tools(
        &hub,
        &apps,
        vec![],
        &ids(&["desktop:office-calc.desktop"]),
        Some(99),
    )
    .await
    .unwrap();
    assert_eq!(
        order.last().unwrap(),
        &local_apps::local_id("office-calc.desktop")
    );
}

#[tokio::test]
async fn pinning_another_entry_of_a_recorded_app_reuses_its_record() {
    let (hub, f) = hub_with_fakes("sidebar-pin-same-app");
    f.flatpak_with(&[tools::Installation::User]);
    let apps = [
        installed_flatpak("x.desktop", "net.example.demo"),
        installed_flatpak("x-second.desktop", "net.example.demo"),
    ];
    pin_tools(&hub, &apps, vec![], &ids(&["desktop:x.desktop"]), None)
        .await
        .unwrap();
    let order = pin_tools(
        &hub,
        &apps,
        vec![],
        &ids(&["desktop:x-second.desktop"]),
        None,
    )
    .await
    .unwrap();
    assert_eq!(order.len(), 1);
    assert_eq!(tools::load_all(&hub.tools_dir).len(), 1);
}

#[tokio::test]
async fn unpinning_an_own_tool_keeps_it_installed() {
    let (hub, f) = hub_with_fakes("sidebar-unpin-own");
    f.flatpak_with(&[tools::Installation::User]);
    own_tools(&hub, &["alpha", "beta"]);
    std::fs::create_dir_all(&hub.settings_dir).unwrap();
    std::fs::write(hub.settings_path("alpha"), "{}").unwrap();
    let order = unpin_tool(&hub, "alpha").unwrap();
    assert_eq!(order, ids(&["beta"]));
    let saved = recorded(&hub, "alpha").unwrap();
    assert!(!saved.pinned);
    assert!(hub.settings_path("alpha").is_file());
    // Not in the sidebar, but still installed for the workshop.
    let listed: Vec<_> = tool_views(&hub)
        .await
        .into_iter()
        .map(|t| t.entry.id)
        .collect();
    assert_eq!(listed, ids(&["beta"]));
    // Pinned again: back without a new record.
    let order = pin_tools(&hub, &[], vec![], &ids(&["alpha"]), Some(0))
        .await
        .unwrap();
    assert_eq!(order, ids(&["alpha", "beta"]));
    assert!(recorded(&hub, "alpha").unwrap().pinned);
}

#[tokio::test]
async fn unpinning_an_adopted_app_forgets_it_and_leaves_the_app() {
    let (hub, _f) = hub_with_fakes("sidebar-unpin-adopted");
    let apps = [installed_program("a.desktop", "/bin/sh")];
    let order = pin_tools(&hub, &apps, vec![], &ids(&["desktop:a.desktop"]), None)
        .await
        .unwrap();
    let id = order[0].clone();
    assert_eq!(unpin_tool(&hub, &id).unwrap(), Vec::<String>::new());
    assert!(recorded(&hub, &id).is_none());
    assert!(Path::new("/bin/sh").is_file());
    assert_eq!(unpin_tool(&hub, &id).unwrap_err(), "unknown tool");
    assert_eq!(unpin_tool(&hub, "../etc").unwrap_err(), "unknown tool");
}

#[tokio::test]
async fn set_order_accepts_only_a_permutation() {
    let (hub, _f) = hub_with_fakes("sidebar-order");
    own_tools(&hub, &["a", "b", "c"]);
    set_sidebar_order(&hub, &ids(&["c", "a", "b"])).unwrap();
    let before = std::fs::read_to_string(sidebar_file(&hub)).unwrap();
    for bad in [
        ids(&["c", "a"]),
        ids(&["c", "a", "b", "d"]),
        ids(&["c", "a", "a", "b"]),
    ] {
        assert_eq!(
            set_sidebar_order(&hub, &bad).unwrap_err(),
            "order does not match the sidebar"
        );
    }
    assert_eq!(std::fs::read_to_string(sidebar_file(&hub)).unwrap(), before);
    assert_eq!(current_order(&hub), ids(&["c", "a", "b"]));
}

#[tokio::test]
async fn old_records_without_pinned_are_pinned() {
    let (hub, _f) = hub_with_fakes("sidebar-old-record");
    let inst = Installed::new(flatpak_app("old"));
    let mut value = serde_json::to_value(&inst).unwrap();
    value.as_object_mut().unwrap().remove("pinned");
    let dir = hub.tools_dir.join("old");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tool.json"), value.to_string()).unwrap();
    assert!(tools::load(&hub.tools_dir, "old").unwrap().pinned);
    assert_eq!(current_order(&hub), ids(&["old"]));
}

fn builtin_systems() -> Installed {
    let mut inst = Installed::new(workshop_entry("systems", json!({ "type": "builtin" })));
    inst.version = Some("0.18.0".into());
    inst
}

/// Randfall 7: Systems is never in the sidebar, also not when an old
/// order or an old record still has it.
#[tokio::test]
async fn builtin_tools_are_never_in_the_sidebar() {
    let (hub, _f) = hub_with_fakes("sidebar-builtin");
    let mut systems = builtin_systems();
    systems.pinned = true;
    record(&hub, &systems);
    record(&hub, &Installed::new(flatpak_app("alpha")));
    let saved = sidebar::Sidebar {
        order: ids(&["systems", "alpha"]),
        ..Default::default()
    };
    sidebar::save(&sidebar_file(&hub), &saved).unwrap();
    assert_eq!(current_order(&hub), ids(&["alpha"]));
    let err = pin_tools(&hub, &[], vec![], &ids(&["systems"]), None).await;
    assert!(err.unwrap_err().contains("part of tuxhub"));
    assert_eq!(current_order(&hub), ids(&["alpha"]));
}

/// Randfall 8: a builtin record without a store entry is not offered in
/// the store, has no update and cannot be removed; an old store index
/// that still lists it changes nothing.
#[tokio::test]
async fn builtin_tools_are_not_in_the_store_and_cannot_be_removed() {
    let (hub, _f) = hub_with_fakes("store-builtin");
    let systems = builtin_systems();
    record(&hub, &systems);
    let old_entry = workshop_entry(
        "systems",
        json!({ "type": "github-release", "asset": "*x86_64-linux.tar.gz" }),
    );
    let items = workshop_items(&hub, vec![old_entry, flatpak_app("alpha")]).await;
    let listed: Vec<&str> = items.iter().map(|i| i.entry.id.as_str()).collect();
    assert_eq!(listed, ["alpha"]);
    assert!(
        tools::check_removable(&systems)
            .unwrap_err()
            .contains("part of tuxhub")
    );
    assert_eq!(tools::check_update(&systems, &hub.programs).await, Ok(None));
    assert!(
        check_installable(Some(&systems))
            .unwrap_err()
            .contains("part of tuxhub")
    );
    assert!(check_installable(Some(&Installed::new(flatpak_app("alpha")))).is_ok());
    assert!(check_installable(None).is_ok());
}

#[tokio::test]
async fn tool_list_has_only_pinned_tools_in_their_order() {
    let (hub, f) = hub_with_fakes("sidebar-tool-list");
    f.flatpak_with(&[tools::Installation::User]);
    own_tools(&hub, &["a", "b", "c", "d"]);
    unpin_tool(&hub, "b").unwrap();
    set_sidebar_order(&hub, &ids(&["d", "a", "c"])).unwrap();
    let listed: Vec<_> = tool_views(&hub)
        .await
        .into_iter()
        .map(|t| t.entry.id)
        .collect();
    assert_eq!(listed, ids(&["d", "a", "c"]));
}

#[tokio::test]
async fn a_removed_app_leaves_the_sidebar_and_its_updates() {
    let (hub, _f) = hub_with_fakes("remove-forget");
    own_tools(&hub, &["alpha"]);
    let apps = [installed_program("a.desktop", "/bin/sh")];
    let order = pin_tools(&hub, &apps, vec![], &ids(&["desktop:a.desktop"]), None)
        .await
        .unwrap();
    let id = local_apps::local_id("a.desktop");
    assert!(order.contains(&id));
    hub.updates.lock().unwrap().insert(id.clone(), "2".into());
    hub.local_updates
        .lock()
        .unwrap()
        .versions
        .insert("a.desktop".into(), "2".into());
    forget_removed(&hub, &apps[0]);
    assert_eq!(current_order(&hub), ids(&["alpha"]));
    assert_eq!(sidebar_saved(&hub).unwrap().order, ids(&["alpha"]));
    assert!(recorded(&hub, &id).is_none());
    assert!(hub.updates.lock().unwrap().is_empty());
    assert!(hub.local_updates.lock().unwrap().versions.is_empty());
}

#[tokio::test]
async fn only_tools_tuxhub_installed_are_removed_as_tools() {
    let (hub, _f) = hub_with_fakes("remove-tool");
    record(&hub, &Installed::new(flatpak_app("demo")));
    let app = installed_flatpak("x.desktop", "net.example.demo");
    assert_eq!(is_tuxhub_tool(&hub, &app).as_deref(), Some("demo"));
    assert_eq!(remove_preview(&hub, &app).await.method, "tool");
    let mut adopted = Installed::new(flatpak_app("demo"));
    adopted.adopted = true;
    record(&hub, &adopted);
    assert_eq!(is_tuxhub_tool(&hub, &app), None);
    assert_eq!(remove_preview(&hub, &app).await.method, "flatpak");
}

#[tokio::test]
async fn an_app_outside_the_sidebar_starts_with_its_command() {
    let (hub, f) = hub_with_fakes("launch-local");
    let marker = f.dir.join("started");
    let script = f.dir.join("app.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let app = installed_program("a.desktop", script.to_str().unwrap());
    launch_local(&hub, &app).await.unwrap();
    for _ in 0..100 {
        if marker.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(marker.exists());
    // Nothing is recorded.
    assert!(tools::load_all(&hub.tools_dir).is_empty());
}
