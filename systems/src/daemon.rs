//! The background service. It owns the settings, programs and automations,
//! and the window, tuxhub and the command line are its clients.
//!
//! Lifetime: **permanent**. Automations and the history work without an open
//! interface, so the service keeps running without clients and starts at
//! login. After an update it restarts itself (Linux).
//!
//! Exactly one service runs per user (`platform::InstanceLock`). Clients
//! talk to it over the live socket or pipe, one JSON object per line.

use crate::backup::{self, Roots};
use crate::collect::apps;
use crate::config::{self, Document, Settings};
use crate::integration;
use crate::live::{self, Failure};
use crate::monitor::Monitor;
use crate::platform::{self, InstanceLock, Listener, Stream};
use crate::programs::{self, Program};
use crate::service::{Clients, Writer, read_line};
use serde_json::{Value, json};
use std::io::{self, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EXE_CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// Methods answered by `Service::program_request`.
const PROGRAM_METHODS: [&str; 10] = [
    "systems.programs.list",
    "systems.programs.add",
    "systems.programs.add_file",
    "systems.programs.update",
    "systems.programs.remove",
    "systems.programs.candidates",
    "systems.programs.start",
    "systems.programs.stop",
    "systems.icon",
    "hub.apps",
];

enum Msg {
    Request {
        /// Connection the request came from.
        client: u64,
        method: String,
        params: Value,
        reply: Sender<Result<Value, Failure>>,
    },
    Terminate,
}

/// Runs the service until it is terminated. Returns `Ok(false)` if another
/// instance is already running.
pub fn run() -> io::Result<bool> {
    let Some(lock) = InstanceLock::try_acquire()? else {
        return Ok(false);
    };
    let listener = platform::listen()?;

    let (tx, rx) = std::sync::mpsc::channel();
    {
        let tx = tx.clone();
        ctrlc::set_handler(move || {
            let _ = tx.send(Msg::Terminate);
        })
        .map_err(io::Error::other)?;
    }

    let roots = Roots::current()?;
    let clients = Clients::default();
    {
        let clients = clients.clone();
        std::thread::Builder::new()
            .name("accept".into())
            .spawn(move || accept(listener, clients, tx))?;
    }

    let mut service = Service::new(roots, clients);
    if let Err(e) = integration::refresh(&service.settings) {
        eprintln!("desktop integration: {e}");
    }
    let restart = service.run(rx);
    platform::unlisten();
    drop(lock);
    if restart {
        service.exe.restart();
    }
    Ok(true)
}

fn accept(listener: Listener, clients: Clients, tx: Sender<Msg>) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    loop {
        let Ok(stream) = platform::accept(&listener) else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let (Ok(read), true) = (
            stream.try_clone(),
            stream
                .set_write_timeout(Some(Duration::from_secs(1)))
                .is_ok(),
        ) else {
            continue;
        };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let writer: Writer = Arc::new(Mutex::new(stream));
        clients.add(id, writer.clone());
        let (clients, tx) = (clients.clone(), tx.clone());
        let _ = std::thread::Builder::new()
            .name(format!("client-{id}"))
            .spawn(move || {
                serve_client(id, read, &writer, &tx);
                clients.remove(id);
                // Wakes up a client that is still blocked on its connection.
                let _ = writer.lock().unwrap().shutdown(std::net::Shutdown::Both);
            });
    }
}

/// Answers the requests of one connection. A line that is too long or not a
/// JSON object closes it.
fn serve_client(client: u64, read: Stream, writer: &Writer, tx: &Sender<Msg>) {
    let mut reader = BufReader::new(read);
    let mut buf = Vec::new();
    while read_line(&mut reader, &mut buf).is_some() {
        let Ok(msg @ Value::Object(_)) = serde_json::from_slice::<Value>(&buf) else {
            break;
        };
        let id = msg.get("id").cloned();
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        if method == "quit" {
            // The answer goes out before the service ends.
            if let Some(id) = id {
                let line = format!("{}\n", json!({ "id": id, "result": true }));
                let _ = writer.lock().unwrap().write_all(line.as_bytes());
            }
            let _ = tx.send(Msg::Terminate);
            break;
        }
        let (rtx, rrx) = std::sync::mpsc::channel();
        if tx
            .send(Msg::Request {
                client,
                method,
                params,
                reply: rtx,
            })
            .is_err()
        {
            break;
        }
        let result = rrx
            .recv_timeout(Duration::from_secs(4))
            .unwrap_or_else(|_| Err("the service did not respond".into()));
        if let Some(id) = id {
            let reply = match result {
                Ok(r) => json!({ "id": id, "result": r }),
                Err(Failure {
                    message,
                    field: Some(field),
                }) => json!({ "id": id, "error": { "message": message, "field": field } }),
                Err(e) => json!({ "id": id, "error": { "message": e.message } }),
            };
            // One write per line, so a line never arrives in pieces.
            if writer
                .lock()
                .unwrap()
                .write_all(format!("{reply}\n").as_bytes())
                .is_err()
            {
                break;
            }
        }
    }
}

// ------------------------------------------------------------ Executable

/// The executable as it was at start, to notice an update.
struct Exe {
    #[cfg(unix)]
    path: Option<(std::path::PathBuf, (u64, u64))>,
    checked: Instant,
}

impl Exe {
    fn new() -> Self {
        Self {
            #[cfg(unix)]
            path: std::env::current_exe()
                .ok()
                .and_then(|p| Some((p.clone(), Self::file_id(&p)?))),
            checked: Instant::now(),
        }
    }

    /// Device and inode of a file, to detect when an update replaced it.
    #[cfg(unix)]
    fn file_id(path: &std::path::Path) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }

    /// Whether an update replaced the executable. A missing file means the
    /// tool is being removed, not updated.
    fn replaced(&self) -> bool {
        #[cfg(unix)]
        if let Some((path, id)) = &self.path {
            return Self::file_id(path).is_some_and(|now| now != *id);
        }
        false
    }

    /// Replaces the process with the new executable. `current_exe()` cannot
    /// be used here: after an update it names the deleted old file.
    fn restart(&self) {
        #[cfg(unix)]
        if let Some((path, _)) = &self.path {
            use std::os::unix::process::CommandExt;
            let err = std::process::Command::new(path).arg("daemon").exec();
            eprintln!("could not restart after an update: {err}");
        }
    }
}

// ---------------------------------------------------------------- Service

struct Service {
    roots: Roots,
    settings: Settings,
    programs: Vec<Program>,
    automations: Document,
    clients: Clients,
    exe: Exe,
    monitor: Monitor,
}

impl Service {
    fn new(roots: Roots, clients: Clients) -> Self {
        let mut service = Self {
            monitor: Monitor::new(&roots.data),
            settings: Settings::default(),
            programs: Vec::new(),
            automations: Document::default(),
            roots,
            clients,
            exe: Exe::new(),
        };
        service.reload();
        service
    }

    /// Reads all files again, after the start or an import.
    fn reload(&mut self) {
        self.settings = Settings::load(&self.roots.config);
        self.programs =
            programs::from_document(&Document::load(&config::programs_file(&self.roots.config)));
        self.monitor.set_programs(&self.programs);
        self.automations = Document::load(&config::automations_file(&self.roots.config));
    }

    /// Processes messages until the service ends. Returns true if the
    /// executable was replaced and the service should restart itself.
    fn run(&mut self, rx: Receiver<Msg>) -> bool {
        loop {
            let next = (self.exe.checked + EXE_CHECK_INTERVAL).min(self.monitor.next_due());
            match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(Msg::Terminate) | Err(RecvTimeoutError::Disconnected) => return false,
                Ok(Msg::Request {
                    client,
                    method,
                    params,
                    reply,
                }) => {
                    let _ = reply.send(self.request(client, &method, params));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.monitor.tick(
                Duration::from_millis(self.settings.sample_interval_ms),
                self.settings.history_days,
                &self.clients,
            );
            if Instant::now() >= self.exe.checked + EXE_CHECK_INTERVAL {
                self.exe.checked = Instant::now();
                if self.exe.replaced() {
                    return true;
                }
            }
        }
    }

    fn set_settings(&mut self, next: Settings, origin: Option<u64>) -> Result<(), Failure> {
        if next == self.settings {
            return Ok(());
        }
        next.save(&self.roots.config)
            .map_err(|e| format!("could not save the settings: {e}"))?;
        self.apply_settings(next, origin);
        Ok(())
    }

    fn apply_settings(&mut self, next: Settings, origin: Option<u64>) {
        let old = std::mem::replace(&mut self.settings, next);
        let values = live::values(&self.settings);
        if live::values(&old) != values {
            self.clients
                .notify_except(origin, "changed", json!({ "values": values }));
        }
        if old.start_at_login != self.settings.start_at_login
            && let Err(e) = integration::refresh(&self.settings)
        {
            eprintln!("desktop integration: {e}");
        }
        self.clients.notify("config", json!(self.settings));
    }

    fn status(&self) -> Value {
        json!({
            "state": "running",
            "version": env!("CARGO_PKG_VERSION"),
            "os": platform::OS,
        })
    }

    /// Hardware, live values, warnings and recent events for the overview.
    fn overview(&self) -> Value {
        let mut out = self.monitor.overview();
        out["programs"] = json!(self.programs.len());
        out["automations"] = json!(self.automations.items.len());
        out["first_run"] = json!(self.programs.is_empty() && self.automations.items.is_empty());
        out
    }

    fn import(&mut self, params: &Value) -> Result<Value, Failure> {
        // The history file may be replaced: close it first.
        self.monitor.close_history();
        let result = backup::import(&self.roots, params);
        self.monitor.reopen_history();
        let result = result?;
        let old = self.settings.clone();
        self.reload();
        let values = live::values(&self.settings);
        // Every client, the one that asked included, shows the new state.
        self.clients.notify("changed", json!({ "values": values }));
        self.clients.notify("config", json!(self.settings));
        self.clients.notify("programs-changed", json!({}));
        self.clients.notify("automations-changed", json!({}));
        if old.start_at_login != self.settings.start_at_login
            && let Err(e) = integration::refresh(&self.settings)
        {
            eprintln!("desktop integration: {e}");
        }
        Ok(result)
    }

    /// Saves the programs after a change and tells everyone.
    fn save_programs(&mut self) -> Result<(), Failure> {
        programs::to_document(&self.programs)
            .save(&config::programs_file(&self.roots.config))
            .map_err(|e| format!("could not save the programs: {e}"))?;
        self.monitor.set_programs(&self.programs);
        self.clients.notify("programs-changed", json!({}));
        Ok(())
    }

    /// Answers the methods that change or start programs.
    fn program_request(&mut self, method: &str, params: &Value) -> Result<Value, Failure> {
        let id = || {
            params
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| live::on_field("id", "`id` is missing"))
        };
        match method {
            "systems.programs.list" => Ok(json!({ "programs": self.monitor.programs_json() })),
            "systems.programs.add" => {
                let (p, new) = programs::add(&mut self.programs, params)?;
                if new {
                    self.save_programs()?;
                }
                Ok(json!({ "program": p, "new": new }))
            }
            "systems.programs.add_file" => {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .map(std::path::PathBuf::from)
                    .ok_or_else(|| live::on_field("path", "`path` is missing"))?;
                let c = apps::from_file(&path).map_err(|code| live::on_field("path", code))?;
                let key = if cfg!(windows) { "windows" } else { "linux" };
                let (p, new) = programs::add(
                    &mut self.programs,
                    &json!({ "name": c.name, key: c.detection, "icon": c.icon, "command": c.command }),
                )?;
                if new {
                    self.save_programs()?;
                }
                Ok(json!({ "program": p, "new": new }))
            }
            "systems.programs.update" => {
                let p = programs::update(&mut self.programs, params)?;
                self.save_programs()?;
                Ok(json!({ "program": p }))
            }
            "systems.programs.remove" => {
                let id = id()?;
                let before = self.programs.len();
                self.programs.retain(|p| p.id != id);
                if self.programs.len() == before {
                    return Err(live::on_field("id", "unknown program"));
                }
                self.save_programs()?;
                Ok(json!(true))
            }
            "systems.programs.candidates" => {
                let query = params
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_lowercase();
                let mut list = apps::installed();
                list.extend(apps::services());
                list.extend(self.monitor.process_candidates());
                list.retain(|c| {
                    query.is_empty()
                        || c.name.to_lowercase().contains(&query)
                        || c.detail.to_lowercase().contains(&query)
                });
                list.truncate(300);
                Ok(json!({ "candidates": list }))
            }
            "systems.icon" => {
                let icon = params
                    .get("icon")
                    .and_then(Value::as_str)
                    .filter(|i| i.len() <= 4096)
                    .ok_or_else(|| live::on_field("icon", "`icon` is missing"))?;
                Ok(json!({ "url": apps::icon_data_url(icon) }))
            }
            "systems.programs.start" => {
                let id = id()?;
                let p = self
                    .programs
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| live::on_field("id", "unknown program"))?;
                let (program, args) = p
                    .command
                    .split_first()
                    .ok_or("this program has no start command")?;
                let mut cmd = std::process::Command::new(program);
                cmd.args(args)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                let mut child = platform::spawn_detached(&mut cmd)
                    .map_err(|e| format!("could not start {}: {e}", p.name))?;
                std::thread::spawn(move || child.wait());
                Ok(json!(true))
            }
            "systems.programs.stop" => {
                let id = id()?;
                let pids = self.monitor.program_pids(id);
                // Edge case 6: processes of other users are only watched.
                if pids.iter().any(|(_, own)| !own) {
                    return Err("some processes belong to another user".into());
                }
                for (pid, _) in pids {
                    platform::terminate(pid);
                }
                Ok(json!(true))
            }
            "hub.apps" => {
                if programs::apply_hub_apps(&mut self.programs, params)? {
                    self.save_programs()?;
                }
                Ok(json!(true))
            }
            other => Err(format!("unknown method {other:?}").into()),
        }
    }

    fn request(&mut self, client: u64, method: &str, params: Value) -> Result<Value, Failure> {
        if PROGRAM_METHODS.contains(&method) {
            return self.program_request(method, &params);
        }
        if let Some(result) = self.monitor.request(client, method, &params) {
            return result;
        }
        let locale = || params.get("locale").and_then(Value::as_str).unwrap_or("en");
        match method {
            "hello" => live::hello(&params),
            "schema" => Ok(live::schema(locale())),
            "get" => Ok(json!({ "values": live::values(&self.settings) })),
            "set" => {
                let (next, value) = live::set(&self.settings, &params)?;
                self.set_settings(next, Some(client))?;
                Ok(json!({ "value": value }))
            }
            "status" => Ok(self.status()),
            "config.get" => Ok(json!(self.settings)),
            "config.set" => {
                let next = self
                    .settings
                    .merged(&params)
                    .map_err(|(field, message)| Failure { message, field })?;
                self.set_settings(next, None)?;
                Ok(json!(self.settings))
            }
            "systems.overview" => Ok(self.overview()),
            "backup.describe" => Ok(backup::describe(locale())),
            "backup.export" => backup::export(&self.roots, &params),
            "backup.import" => self.import(&params),
            "action" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
                Err(format!("unknown action {id:?}").into())
            }
            other => Err(format!("unknown method {other:?}").into()),
        }
    }
}
