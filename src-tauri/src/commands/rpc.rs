//! Starting tool processes and services, and calling them.

use crate::*;

/// Starts the RPC process of a tool if needed and sends it the settings on the
/// first start.
pub(crate) async fn ensure_rpc(app: &AppHandle, id: &str) -> Result<(), String> {
    let hub = app.state::<Hub>();
    let (inst, m) = hub.load(id)?;
    let rpc = m
        .rpc
        .clone()
        .ok_or("this tool has no background process (`rpc`)")?;
    let root = inst
        .root_dir(&hub.tools_dir)
        .ok_or("the tool has no folder")?;
    let exe = root.join(&rpc.command);
    if !exe.is_file() {
        return Err(format!("{} is missing", exe.display()));
    }
    if hub.runtime.ensure(app, id, &exe, &rpc.args, &root).await? {
        hub.runtime
            .call(id, "configure", Value::Object(hub.settings(id, &m)))
            .await?;
    }
    Ok(())
}

/// Starts the RPC processes of all installed tools that request `autostart`.
pub(crate) async fn start_background_tools(app: AppHandle) {
    let ids: Vec<String> = {
        let hub = app.state::<Hub>();
        tools::load_all(&hub.tools_dir)
            .into_iter()
            .filter(|t| t.manifest(&hub.tools_dir).rpc.is_some_and(|r| r.autostart))
            .map(|t| t.entry.id)
            .collect()
    };
    for id in ids {
        if let Err(e) = ensure_rpc(&app, &id).await {
            eprintln!("{id}: could not start in the background: {e}");
        }
    }
}

#[derive(Clone, Serialize, serde::Deserialize, PartialEq)]
pub(crate) struct DynShortcut {
    pub id: String,
    pub label: String,
    pub shortcut: String,
}

/// A tool reports its current runtime hotkeys with
/// `{"method":"shortcuts","params":[{id,label,shortcut}]}`. Hotkeys are
/// registered again when the list changes.
pub(crate) fn tool_shortcuts_changed(app: &AppHandle, id: &str, params: &Value) {
    if save_dyn_shortcuts(&app.state::<Hub>(), id, params) {
        shortcuts::rebind(app.clone());
    }
}

/// Saves the runtime hotkeys of a tool. `true` when they changed.
pub(crate) fn save_dyn_shortcuts(hub: &Hub, id: &str, params: &Value) -> bool {
    let Ok(list) = serde_json::from_value::<Vec<DynShortcut>>(params.clone()) else {
        eprintln!("{id}: invalid shortcuts notification");
        return false;
    };
    let list: Vec<DynShortcut> = list
        .into_iter()
        .filter(|s| !s.id.is_empty() && !s.id.contains("::") && !s.shortcut.trim().is_empty())
        .take(64)
        .collect();
    if hub.dyn_shortcuts(id) == list {
        return false;
    }
    let path = hub.dyn_shortcuts_path(id);
    let res = if list.is_empty() {
        std::fs::remove_file(&path).or(Ok(()))
    } else {
        std::fs::write(&path, serde_json::to_string_pretty(&list).unwrap())
    };
    if let Err(e) = res {
        eprintln!("{id}: could not save hotkeys: {e}");
        return false;
    }
    true
}

/// Checks that `action` is declared in the manifest or reported as a runtime
/// hotkey. `true` for a live tool.
pub(crate) fn known_action(hub: &Hub, id: &str, action: &str) -> Result<bool, String> {
    let (_, m) = hub.load(id)?;
    if !m.actions.iter().any(|a| a.id == action)
        && !hub.dyn_shortcuts(id).iter().any(|s| s.id == action)
    {
        return Err(format!("{id} has no action {action:?}"));
    }
    Ok(m.is_live())
}

/// Runs an action of a live tool, after starting its service if needed.
pub(crate) async fn action_on(hub: &Hub, id: &str, action: &str) -> Result<Value, String> {
    if !known_action(hub, id, action)? {
        return Err(format!("{id} has no live interface"));
    }
    ensure_live(hub, id).await?;
    hub.live
        .call(id, "action", json!({ "id": action }))
        .await
        .map_err(|e| e.message)
}

/// Request of a tool page to its live service.
pub(crate) async fn call_on(
    hub: &Hub,
    id: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    live::bridge_method(method).map_err(|e| e.message)?;
    // Actions follow the same rules as from `tuxhub.action`.
    if method == "action" {
        let action = params.get("id").and_then(Value::as_str).unwrap_or_default();
        return action_on(hub, id, action).await;
    }
    ensure_live(hub, id).await?;
    hub.live
        .call(id, method, params)
        .await
        .map_err(|e| e.message)
}

/// Makes sure the live service of tool `id` listens: starts it from the
/// `[live]` section when its socket is missing.
pub(crate) async fn ensure_live(hub: &Hub, id: &str) -> Result<(), String> {
    ensure_live_within(hub, id, LIVE_START_WAIT).await
}

pub(crate) async fn ensure_live_within(
    hub: &Hub,
    id: &str,
    wait: std::time::Duration,
) -> Result<(), String> {
    let (inst, m) = hub.load(id)?;
    if !m.is_live() {
        return Err(format!("{id} has no live interface"));
    }
    if hub.live.running(id).await {
        return Ok(());
    }
    let name = &inst.entry.name;
    let Some(start) = m.live_start() else {
        return Err(format!("{name} is not running"));
    };
    // One start at a time; whoever waited finds the service running.
    let lock = hub
        .live_starts
        .lock()
        .unwrap()
        .entry(id.to_string())
        .or_default()
        .clone();
    let _starting = lock.lock().await;
    if hub.live.running(id).await {
        return Ok(());
    }
    let root = inst
        .root_dir(&hub.tools_dir)
        .ok_or("the tool has no folder")?;
    let exe = root.join(&start.command);
    if !exe.is_file() {
        return Err(format!("{} is missing", exe.display()));
    }
    // Without a shell, in its own process group: the service keeps running
    // when tuxhub exits. A program still open for writing ("Text file busy",
    // e.g. a forked process inherited the handle or an update is finishing)
    // is tried again for a short while.
    let mut attempts = 0;
    let mut child = loop {
        let mut cmd = tokio::process::Command::new(&exe);
        cmd.args(&start.args)
            .current_dir(&root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let spawned = platform::detach(&mut cmd).spawn();
        match spawned {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 20 => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            other => break other.map_err(|e| format!("{name} does not start: {e}"))?,
        }
    };
    let deadline = tokio::time::Instant::now() + wait;
    let mut exited = None;
    let result = loop {
        if hub.live.running(id).await {
            break Ok(());
        }
        // A service that ended without listening will not come, unless
        // another instance (own window, login) is just starting: it held the
        // lock, so give it a moment to open the socket.
        if exited.is_none() && matches!(child.try_wait(), Ok(Some(_))) {
            exited = Some(tokio::time::Instant::now());
        }
        if exited.is_some_and(|t| t.elapsed() >= STARTED_ELSEWHERE_WAIT) {
            break Err(format!("{name} does not start"));
        }
        if tokio::time::Instant::now() >= deadline {
            break Err(format!("{name} does not start"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    // Collect the exit status whenever the service ends.
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    result
}

pub(crate) async fn run_action(app: &AppHandle, id: &str, action: &str) -> Result<Value, String> {
    if known_action(&app.state::<Hub>(), id, action)? {
        return action_on(&app.state::<Hub>(), id, action).await;
    }
    ensure_rpc(app, id).await?;
    app.state::<Hub>()
        .runtime
        .call(id, "action", json!({ "id": action }))
        .await
}
