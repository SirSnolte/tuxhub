//! Runtime for tool processes (integration level 2).
//!
//! Each tool runs as a separate process. tuxhub writes one JSON-RPC request
//! per line to its stdin (`{"id":1,"method":"…","params":…}`). The tool answers
//! on stdout (`{"id":1,"result":…}` or `{"id":1,"error":{"message":…}}`) and may
//! send notifications without an `id` at any time
//! (`{"method":"status","params":{…}}`). Notifications are forwarded to the
//! user interface as the `addon-event` Tauri event.

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, oneshot};

type Reply = Result<Value, String>;
type Pending = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Reply>>>>;

struct Proc {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Pending,
}

/// Time a tool has to take a request and answer it.
const ANSWER_TIME: Duration = Duration::from_secs(5);

#[derive(Clone, Serialize)]
pub struct AddonEvent {
    pub addon: String,
    pub method: String,
    pub params: Value,
}

#[derive(Default)]
pub struct Runtime {
    procs: Mutex<HashMap<String, Proc>>,
    next_id: AtomicU64,
}

impl Runtime {
    /// Starts the tool process unless it is already running. Returns `true`
    /// when a new process was started.
    pub async fn ensure(
        &self,
        app: &AppHandle,
        id: &str,
        exe: &Path,
        args: &[String],
        cwd: &Path,
    ) -> Result<bool, String> {
        let mut procs = self.procs.lock().await;
        if let Some(p) = procs.get_mut(id) {
            if matches!(p.child.try_wait(), Ok(None)) {
                return Ok(false);
            }
            procs.remove(id);
        }

        let mut child = Command::new(exe)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", exe.display()))?;

        let stdin = child.stdin.take().expect("stdin piped");
        let stdout = child.stdout.take().expect("stdout piped");
        let pending: Pending = Default::default();

        let pending2 = pending.clone();
        let app2 = app.clone();
        let addon = id.to_string();
        tauri::async_runtime::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    eprintln!("[{addon}] {line}");
                    continue;
                };
                if let Some(n) = msg.get("id").and_then(Value::as_u64) {
                    if let Some(tx) = pending2.lock().unwrap().remove(&n) {
                        let reply = match msg.get("error") {
                            Some(e) => Err(e
                                .get("message")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| e.to_string())),
                            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(reply);
                    }
                } else if let Some(method) = msg.get("method").and_then(Value::as_str) {
                    if method == "shortcuts" {
                        crate::tool_shortcuts_changed(
                            &app2,
                            &addon,
                            msg.get("params").unwrap_or(&Value::Null),
                        );
                    }
                    let _ = app2.emit(
                        "addon-event",
                        AddonEvent {
                            addon: addon.clone(),
                            method: method.into(),
                            params: msg.get("params").cloned().unwrap_or(Value::Null),
                        },
                    );
                }
            }
            // Pending requests fail once their senders are dropped.
            pending2.lock().unwrap().clear();
            let _ = app2.emit(
                "addon-event",
                AddonEvent {
                    addon,
                    method: "exited".into(),
                    params: Value::Null,
                },
            );
        });

        procs.insert(
            id.to_string(),
            Proc {
                child,
                stdin: Arc::new(Mutex::new(stdin)),
                pending,
            },
        );
        Ok(true)
    }

    pub async fn call(&self, id: &str, method: &str, params: Value) -> Reply {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        // The other tools must not wait for one that stopped reading.
        let (stdin, pending) = {
            let procs = self.procs.lock().await;
            let p = procs.get(id).ok_or("the tool process is not running")?;
            (p.stdin.clone(), p.pending.clone())
        };
        pending.lock().unwrap().insert(n, tx);
        let mut line = json!({ "id": n, "method": method, "params": params }).to_string();
        line.push('\n');
        let mut sent = false;
        let answer = tokio::time::timeout(ANSWER_TIME, async {
            {
                let mut stdin = stdin.lock().await;
                stdin
                    .write_all(line.as_bytes())
                    .await
                    .map_err(|e| format!("could not send to the tool process: {e}"))?;
                stdin.flush().await.map_err(|e| e.to_string())?;
            }
            sent = true;
            rx.await
                .map_err(|_| "the tool process exited".to_string())?
        })
        .await;
        pending.lock().unwrap().remove(&n);
        if answer.is_err() && !sent {
            // Half a line may be in its pipe: it cannot be talked to again.
            eprintln!("{id}: stopped, the tool process does not read its requests");
            let mut procs = self.procs.lock().await;
            if procs.get(id).is_some_and(|p| Arc::ptr_eq(&p.stdin, &stdin)) {
                procs.remove(id);
            }
        }
        answer.unwrap_or_else(|_| Err("the tool process did not respond".into()))
    }

    pub async fn is_running(&self, id: &str) -> bool {
        let mut procs = self.procs.lock().await;
        procs
            .get_mut(id)
            .is_some_and(|p| matches!(p.child.try_wait(), Ok(None)))
    }

    /// Stops all tool processes at the same time.
    pub async fn stop_all(&self) {
        let all: Vec<Proc> = self.procs.lock().await.drain().map(|(_, p)| p).collect();
        futures_util::future::join_all(all.into_iter().map(stop_proc)).await;
    }

    pub async fn stop(&self, id: &str) {
        let proc = self.procs.lock().await.remove(id);
        if let Some(p) = proc {
            stop_proc(p).await;
        }
    }

    /// Registers a process as tool `id` without reading its output. Returns its pid.
    #[cfg(all(test, unix))]
    pub(crate) async fn spawn_for_test(&self, id: &str, program: &str, args: &[&str]) -> u32 {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("test process starts");
        let pid = child.id().expect("pid");
        let stdin = child.stdin.take().expect("stdin piped");
        let proc = Proc {
            child,
            stdin: Arc::new(Mutex::new(stdin)),
            pending: Default::default(),
        };
        self.procs.lock().await.insert(id.to_string(), proc);
        pid
    }
}

/// Asks the process to exit and terminates it if it is still running after two
/// seconds, also when it does not read its standard input.
async fn stop_proc(mut p: Proc) {
    let exited = tokio::time::timeout(Duration::from_secs(2), async {
        let mut stdin = p.stdin.lock().await;
        let _ = stdin.write_all(b"{\"method\":\"shutdown\"}\n").await;
        let _ = stdin.flush().await;
        let _ = p.child.wait().await;
    })
    .await
    .is_ok();
    if !exited {
        let _ = p.child.kill().await;
    }
}
