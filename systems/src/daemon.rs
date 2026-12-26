//! The background service. It owns the settings, programs and automations,
//! and tuxhub and the command line are its clients.
//!
//! Lifetime: **permanent**. Automations and the history work without an open
//! interface, so the service keeps running without clients and starts at
//! login. After an update it restarts itself (Linux).
//!
//! Exactly one service runs per user (`platform::InstanceLock`). Clients
//! talk to it over the live socket or pipe, one JSON object per line.

use crate::active;
use crate::backup::{self, Roots};
use crate::collect::apps;
use crate::config::{self, Document, Settings};
use crate::enforce::Enforcer;
use crate::engine::{
    self, Engine, Fire,
    model::{self, Action, Automation},
};
use crate::integration;
use crate::live::{self, Failure};
use crate::monitor::Monitor;
use crate::platform::{self, InstanceLock, Listener, Stream};
use crate::programs::{self, Program};
use crate::runner::{self, Report, Runner};
use crate::service::{Clients, Writer, read_line};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::io::{self, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EXE_CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// Methods answered by `Service::program_request`.
const PROGRAM_METHODS: [&str; 11] = [
    "systems.programs.list",
    "systems.programs.add",
    "systems.programs.add_file",
    "systems.programs.update",
    "systems.programs.remove",
    "systems.programs.watch",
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
    /// From a running automation.
    Report(Report),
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
    let send: runner::Send = {
        let tx = Mutex::new(tx.clone());
        Arc::new(move |r| {
            let _ = tx.lock().unwrap().send(Msg::Report(r));
        })
    };
    let clients = Clients::default();
    {
        let clients = clients.clone();
        std::thread::Builder::new()
            .name("accept".into())
            .spawn(move || accept(listener, clients, tx))?;
    }

    let mut service = Service::new(roots, clients, send);
    if let Err(e) = integration::refresh(&service.settings) {
        eprintln!("desktop integration: {e}");
    }
    let restart = service.run(rx);
    platform::unlisten();
    drop(lock);
    let exe = std::mem::replace(&mut service.exe, Exe::new());
    if restart {
        service.enforcer.keep_network();
    }
    // Undoes held states before the new version takes over.
    drop(service);
    if restart {
        exe.restart();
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

/// A start through Systems that waits for its actions and limits.
struct Launch {
    program: String,
    pid: u32,
    /// Automations that still run, and whether the start needs them.
    waiting: HashMap<String, bool>,
    end: Instant,
    limits: Option<Receiver<()>>,
    refused: Option<&'static str>,
}

struct Service {
    roots: Roots,
    settings: Settings,
    programs: Vec<Program>,
    automations: Vec<Automation>,
    /// Entries of the file that are not valid, with the reason: off, but kept.
    broken: Vec<(serde_json::Map<String, Value>, String)>,
    engine: Engine,
    runner: Runner,
    send: runner::Send,
    enforcer: Enforcer,
    launches: HashMap<u64, Launch>,
    next_launch: u64,
    /// When slower checks are due: connections, traffic, menu entries.
    checked: Instant,
    entries: Instant,
    /// Programs whose menu entry cannot start through Systems.
    no_entry: Vec<String>,
    clients: Clients,
    exe: Exe,
    monitor: Monitor,
    cleanup: crate::cleanup::Cleanup,
    optimize: crate::optimize::Optimize,
    fans: crate::fans::Fans,
    fan_hold: crate::fans::ProfileHold,
    fan_optimize: crate::fans::Optimizing,
}

impl Service {
    fn new(roots: Roots, clients: Clients, send: runner::Send) -> Self {
        let roots_config = roots.config.clone();
        let mut service = Self {
            monitor: Monitor::new(&roots.data),
            settings: Settings::default(),
            programs: Vec::new(),
            automations: Vec::new(),
            broken: Vec::new(),
            engine: Engine::default(),
            runner: Runner::default(),
            send,
            enforcer: Enforcer::new(),
            launches: HashMap::new(),
            next_launch: 0,
            checked: Instant::now(),
            entries: Instant::now(),
            no_entry: Vec::new(),
            roots,
            cleanup: crate::cleanup::Cleanup::new(clients.clone()),
            optimize: crate::optimize::Optimize::new(clients.clone()),
            clients,
            exe: Exe::new(),
            fans: crate::fans::Fans::load(&roots_config),
            fan_hold: crate::fans::ProfileHold::default(),
            fan_optimize: crate::fans::Optimizing::default(),
        };
        service.reload();
        // The interface names every password dialog before it opens.
        let clients = service.clients.clone();
        crate::elevate::watch(move |asking| clients.notify("password-prompt", asking));
        // Development builds and tests never open a password dialog.
        if cfg!(not(debug_assertions)) && crate::fans::first_start(&service.roots.config) {
            let (config, clients) = (service.roots.config.clone(), service.clients.clone());
            std::thread::spawn(move || {
                let result = crate::fans::run_setup(&config);
                clients.notify("fans-changed", json!({ "failed": result.err() }));
                clients.notify("helper-changed", crate::helper::status());
            });
        }
        service
    }

    /// Reads all files again, after the start or an import.
    fn reload(&mut self) {
        self.settings = Settings::load(&self.roots.config);
        self.fans = crate::fans::Fans::load(&self.roots.config);
        self.programs =
            programs::from_document(&Document::load(&config::programs_file(&self.roots.config)));
        self.monitor.set_programs(&self.programs);
        let doc = Document::load(&config::automations_file(&self.roots.config));
        let (good, bad) = model::from_document(&doc);
        self.automations = good;
        self.broken = bad
            .into_iter()
            .filter_map(|(id, why)| Some((doc.items.iter().find(|i| i["id"] == id)?.clone(), why)))
            .collect();
        self.monitor.set_used(self.used_programs());
        for a in &self.automations {
            self.engine.reset(&a.id);
        }
        self.sync_entries();
    }

    /// Processes messages until the service ends. Returns true if the
    /// executable was replaced and the service should restart itself.
    fn run(&mut self, rx: Receiver<Msg>) -> bool {
        let mut events = vec![engine::Event::Login];
        loop {
            self.monitor.set_pace(
                Duration::from_millis(self.settings.sample_interval_ms),
                self.automations.iter().any(Automation::awaits),
            );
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
                Ok(Msg::Report(r)) => self.report(r),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.monitor.tick(self.settings.history_days, &self.clients);
            events.extend(self.monitor.take_changes());
            let fires = self.engine.tick(&self.automations, &events, &self.monitor);
            events.clear();
            for f in fires {
                self.fire(f);
            }
            self.enforce();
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
            "focus": crate::desktop::knows_focus(),
        })
    }

    /// Hardware, live values, warnings and recent events for the overview.
    fn overview(&self) -> Value {
        let mut out = self.monitor.overview();
        out["programs"] = json!(self.programs.len());
        out["automations"] = json!(self.automations.len() + self.broken.len());
        out["pinned"] = json!(self.enforcer.desired.pinned);
        out["rules"] = json!(
            self.automations
                .iter()
                .filter(|a| self.enforcer.desired.active.contains(&a.id))
                .map(|a| json!({ "id": a.id, "name": a.name }))
                .collect::<Vec<_>>()
        );
        out["first_run"] = json!(self.programs.is_empty() && self.automations.is_empty());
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
        // The root service checks the restored fan settings again (spec §6).
        if let Err(e) = self.fans.push() {
            eprintln!("restored fan settings refused by the fan service: {e}");
        }
        self.clients.notify("fans-changed", json!({}));
        if old.start_at_login != self.settings.start_at_login
            && let Err(e) = integration::refresh(&self.settings)
        {
            eprintln!("desktop integration: {e}");
        }
        Ok(result)
    }

    /// Starts a run unless the automation's mode or the loop protection
    /// prevents it. Returns whether it started (or waits for its turn).
    fn fire(&mut self, fire: Fire) -> bool {
        let Some(a) = self.automations.iter().find(|a| a.id == fire.automation) else {
            return false;
        };
        let was_stopped = self.engine.is_stopped(&a.id);
        if !self.runner.accepts(a) {
            return false;
        }
        if !self.engine.allow(&a.id, crate::collect::now_ms()) {
            if !was_stopped {
                let data = json!({ "name": a.name });
                self.monitor.log(
                    "loop-stopped",
                    &format!("auto:{}", a.id),
                    data,
                    &self.clients,
                );
                self.clients.notify("automations-changed", json!({}));
            }
            return false;
        }
        let folder = crate::act::folder(&self.roots.config, &a.id);
        self.runner.start(a, fire, folder, &self.send);
        self.clients.notify("automations-changed", json!({}));
        true
    }

    /// Applies the "While … keep …" automations.
    fn enforce(&mut self) {
        let desired = engine::state::resolve(&self.automations, &self.monitor);
        if desired.active != self.enforcer.desired.active {
            self.clients.notify("automations-changed", json!({}));
        }
        let fan_profile = desired.fan_profile.clone();
        self.enforcer
            .update(desired, &mut self.monitor, &self.clients);
        let current = self.fans.config.profile.clone();
        if let Some(name) = self.fan_hold.step(fan_profile.as_deref(), &current) {
            match self
                .fans
                .command("systems.fans.profile", &json!({ "name": name }))
            {
                Ok(_) => self.clients.notify("fans-changed", json!({})),
                Err((_, e)) => eprintln!("fan profile {name}: {e}"),
            }
        }
        if self.checked.elapsed() >= Duration::from_secs(5) {
            self.checked = Instant::now();
            let triggers = self
                .automations
                .iter()
                .filter(|a| a.enabled)
                .flat_map(|a| a.when.iter().flat_map(|w| &w.triggers));
            let watched: BTreeSet<String> = triggers
                .filter_map(|t| match t {
                    model::Trigger::Connection { program } => Some(program.clone()),
                    _ => None,
                })
                .collect();
            self.monitor.watch_connections(&watched);
            let used = || {
                self.automations
                    .iter()
                    .filter(|a| a.enabled)
                    .flat_map(|a| a.when.iter().flat_map(|w| &w.triggers))
            };
            let idle = used().any(|t| matches!(t, model::Trigger::Idle { .. }));
            let focus = used().any(|t| matches!(t, model::Trigger::Background { .. }));
            let tools = used()
                .filter_map(|t| match t {
                    model::Trigger::Tool { tool, .. } => Some(tool.clone()),
                    _ => None,
                })
                .collect();
            self.monitor.desktop.need(idle, focus, tools);
            for p in self.enforcer.desired.capture.clone() {
                // Programs append, so cutting the file is safe.
                if let Some(path) = self.output_file(&p)
                    && std::fs::metadata(&path).is_ok_and(|m| m.len() > 10 << 20)
                    && let Ok(f) = std::fs::OpenOptions::new().write(true).open(&path)
                {
                    let _ = f.set_len(0);
                }
            }
            self.monitor.set_traffic(self.enforcer.traffic());
        }
        if self.entries.elapsed() >= Duration::from_secs(60) {
            // An update may have changed the original entries.
            self.sync_entries();
        }
    }

    /// Lets programs that need it start through Systems from the menu.
    fn sync_entries(&mut self) {
        self.entries = Instant::now();
        use model::{Keep, NetMode, ProgramEvent, Trigger};
        let mut ids = BTreeSet::new();
        for a in self.automations.iter().filter(|a| a.enabled) {
            for t in a.when.iter().flat_map(|w| &w.triggers) {
                if let Trigger::Program {
                    program,
                    event: ProgramEvent::BeforeStart,
                } = t
                {
                    ids.insert(program.clone());
                }
            }
            for k in a.hold.iter().flat_map(|h| &h.keep) {
                let needs = match k {
                    Keep::Network { mode, .. } => *mode != NetMode::Count,
                    Keep::BlockStart { .. } | Keep::CaptureOutput { .. } => true,
                    _ => false,
                };
                ids.extend(k.program().filter(|_| needs).map(str::to_string));
            }
        }
        let programs = self.programs.iter().filter(|p| ids.contains(&p.id));
        #[cfg(unix)]
        let result = {
            let wanted: Vec<_> = programs.map(|p| (p.id.clone(), p.menu_entry())).collect();
            std::env::current_exe().and_then(|exe| crate::redirect::sync(&wanted, &exe))
        };
        #[cfg(windows)]
        let result = {
            let wanted: Vec<_> = programs
                .map(|p| (p.id.clone(), p.windows.clone()))
                .collect();
            std::env::current_exe()
                .and_then(|exe| crate::shortcuts::sync(&wanted, &exe, &self.roots.data))
        };
        match result {
            Ok(failed) => self.no_entry = failed,
            Err(e) => eprintln!("menu entries: {e}"),
        }
    }

    /// Hotkeys for automations that run by hand.
    fn shortcuts(&self) -> Value {
        let manual = |a: &&Automation| {
            a.enabled
                && a.when
                    .iter()
                    .any(|w| w.triggers.contains(&model::Trigger::Manual {}))
        };
        self.automations
            .iter()
            .filter(manual)
            .map(|a| json!({ "id": a.id, "label": a.name, "shortcut": "" }))
            .collect()
    }

    /// A program is about to start through Systems: runs what comes before.
    fn prepare(&mut self, params: &Value) -> Result<Value, Failure> {
        let program = params["id"].as_str().unwrap_or_default().to_string();
        let pid = params["pid"]
            .as_u64()
            .and_then(|p| u32::try_from(p).ok())
            .ok_or_else(|| live::on_field("pid", "`pid` is missing"))?;
        let mut refused = self.enforcer.refusal(&program, &self.monitor);
        let before = model::Trigger::Program {
            program: program.clone(),
            event: model::ProgramEvent::BeforeStart,
        };
        let mut waiting = HashMap::new();
        if refused.is_none() {
            let due: Vec<(String, bool)> = self
                .automations
                .iter()
                .filter(|a| a.enabled)
                .filter_map(|a| Some((a, a.when.as_ref()?)))
                .filter(|(_, w)| {
                    w.triggers.contains(&before)
                        && w.conditions.iter().all(|c| engine::holds(c, &self.monitor))
                })
                .map(|(a, w)| {
                    let required = w
                        .actions
                        .iter()
                        .any(|x| matches!(x, Action::RunFile { required: true, .. }));
                    (a.id.clone(), required)
                })
                .collect();
            for (id, required) in due {
                let fire = Fire {
                    automation: id.clone(),
                    event: "before_start".into(),
                    program: Some(program.clone()),
                    pid: Some(pid),
                };
                // A run that is already under way counts as well.
                if self.fire(fire) || (required && self.runner.is_running(&id)) {
                    waiting.insert(id, required);
                } else if required {
                    refused = Some("script-failed");
                }
            }
        }
        self.next_launch += 1;
        let token = self.next_launch;
        // A start that needs its files waits for their own time limits.
        let needed = self
            .automations
            .iter()
            .filter(|a| waiting.get(&a.id) == Some(&true));
        let seconds: u64 = needed
            .flat_map(|a| a.when.iter().flat_map(|w| &w.actions))
            .map(|x| match x {
                Action::RunFile { timeout_s, .. } => u64::from(*timeout_s),
                Action::Wait { seconds } => u64::from(*seconds),
                _ => 1,
            })
            .sum();
        let end = Instant::now() + Duration::from_secs(30 + seconds);
        self.launches
            .retain(|_, l| l.end + Duration::from_secs(60) > Instant::now());
        self.launches.insert(
            token,
            Launch {
                program,
                pid,
                waiting,
                end,
                limits: None,
                refused,
            },
        );
        self.launch_status(token)
    }

    fn launch_status(&mut self, token: u64) -> Result<Value, Failure> {
        let l = self.launches.get_mut(&token).ok_or("unknown start")?;
        if Instant::now() >= l.end && l.waiting.values().any(|required| *required) {
            l.refused = Some("script-failed");
        }
        if let Some(reason) = l.refused {
            let (program, reason) = (l.program.clone(), reason);
            self.launches.remove(&token);
            let name = self.monitor.program_name(&program);
            crate::enforce::notify(&name, format!("Not started: {reason}"));
            self.monitor.log(
                "start-refused",
                &format!("prog:{program}"),
                json!({ "name": name, "reason": reason }),
                &self.clients,
            );
            return Ok(json!({ "state": "refused", "reason": reason }));
        }
        if !l.waiting.is_empty() && Instant::now() < l.end {
            return Ok(json!({ "state": "waiting", "token": token }));
        }
        if l.limits.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            l.limits = Some(rx);
            self.enforcer.launch(&l.program, l.pid, &self.monitor, tx);
        }
        if l.limits.as_ref().is_some_and(|r| r.try_recv().is_err()) && Instant::now() < l.end {
            return Ok(json!({ "state": "waiting", "token": token }));
        }
        let program = l.program.clone();
        let capture = self
            .enforcer
            .desired
            .capture
            .contains(&program)
            .then(|| self.output_file(&program))
            .flatten();
        self.launches.remove(&token);
        Ok(json!({ "state": "ready", "capture": capture }))
    }

    /// Where the output of a program is kept.
    fn output_file(&self, program: &str) -> Option<std::path::PathBuf> {
        let dir = self.roots.data.join("output");
        std::fs::create_dir_all(&dir).ok()?;
        config::valid_id(program).then(|| dir.join(format!("{program}.log")))
    }

    /// Handles what a running automation reports.
    fn report(&mut self, r: Report) {
        match r {
            Report::Event {
                automation,
                kind,
                data,
            } => {
                self.monitor
                    .log(kind, &format!("auto:{automation}"), data, &self.clients);
            }
            Report::Program { start, id, reply } => {
                let method = if start {
                    "systems.programs.start"
                } else {
                    "systems.programs.stop"
                };
                let result = self.program_request(method, &json!({ "id": id }));
                let _ = reply.send(result.map(|_| ()).map_err(|f| f.message));
            }
            Report::Done {
                automation,
                run,
                ok,
            } => {
                for l in self.launches.values_mut() {
                    if l.waiting.remove(&automation) == Some(true) && !ok {
                        l.refused = Some("script-failed");
                    }
                }
                if let Some((a, fire)) = self.runner.done(&automation, run) {
                    let folder = crate::act::folder(&self.roots.config, &a.id);
                    self.runner.start(&a, fire, folder, &self.send);
                }
                self.clients.notify("automations-changed", json!({}));
            }
        }
    }

    /// Saves the automations (invalid entries stay in the file) and tells
    /// everyone.
    fn save_automations(&mut self) -> Result<(), Failure> {
        let good = self
            .automations
            .iter()
            .filter_map(|a| json!(a).as_object().cloned());
        let items = good
            .chain(self.broken.iter().map(|(i, _)| i.clone()))
            .collect();
        Document { items }
            .save(&config::automations_file(&self.roots.config))
            .map_err(|e| format!("could not save the automations: {e}"))?;
        self.sync_entries();
        self.monitor.set_used(self.used_programs());
        self.clients.notify("shortcuts", self.shortcuts());
        self.clients.notify("automations-changed", json!({}));
        Ok(())
    }

    /// `ok`, `disabled`, `loop-stopped` or `missing-file`.
    fn automation_state(&self, a: &Automation) -> &'static str {
        let folder = crate::act::folder(&self.roots.config, &a.id);
        let missing =
            |x: &Action| matches!(x, Action::RunFile { file, .. } if !folder.join(file).is_file());
        if !a.enabled {
            "disabled"
        } else if self.engine.is_stopped(&a.id) {
            "loop-stopped"
        } else if a.when.iter().flat_map(|w| &w.actions).any(missing) {
            "missing-file"
        } else {
            "ok"
        }
    }

    /// Answers the methods of automations and their files.
    fn automation_request(&mut self, method: &str, params: &Value) -> Result<Value, Failure> {
        let id = |key: &str| {
            params
                .get(key)
                .and_then(Value::as_str)
                .filter(|i| config::valid_id(i))
                .map(str::to_string)
                .ok_or_else(|| live::on_field(key, "invalid or missing id"))
        };
        let unknown = || live::on_field("id", "unknown automation");
        match method {
            "systems.automations.list" => {
                let mut list: Vec<Value> = self
                    .automations
                    .iter()
                    .map(|a| {
                        let mut v = json!(a);
                        v["state"] = json!(self.automation_state(a));
                        v["running"] = json!(self.runner.is_running(&a.id));
                        if let Some(h) = &a.hold {
                            v["active"] = json!(self.enforcer.desired.active.contains(&a.id));
                            v["conflict"] = json!(self.enforcer.desired.conflicts.contains(&a.id));
                            v["error"] = json!(self.enforcer.error(&h.keep));
                        }
                        let about = a.when.iter().flat_map(|w| &w.triggers).any(|t| matches!(t, model::Trigger::Program { program, event: model::ProgramEvent::BeforeStart } if self.no_entry.contains(program)));
                        v["no_entry"] = json!(about);
                        v["last"] = json!(self.monitor.last_event(&format!("auto:{}", a.id)));
                        v
                    })
                    .collect();
                for (item, why) in &self.broken {
                    let mut v = json!(item);
                    v["state"] = json!("invalid");
                    v["reason"] = json!(why);
                    list.push(v);
                }
                Ok(json!({ "automations": list }))
            }
            "systems.automations.save" => {
                let a = Automation::parse(params.get("automation").unwrap_or(&Value::Null))?;
                self.engine.reset(&a.id);
                self.broken.retain(|(i, _)| i["id"] != a.id);
                match self.automations.iter().position(|x| x.id == a.id) {
                    Some(i) => self.automations[i] = a.clone(),
                    None if self.automations.len() >= model::MAX_AUTOMATIONS => {
                        return Err("at most 500 automations are supported".into());
                    }
                    None => self.automations.push(a.clone()),
                }
                if !a.enabled {
                    self.runner.cancel(&a.id);
                }
                self.save_automations()?;
                Ok(json!({ "automation": a, "state": self.automation_state(&a) }))
            }
            "systems.automations.delete" => {
                let id = id("id")?;
                let before = self.automations.len() + self.broken.len();
                self.automations.retain(|a| a.id != id);
                self.broken.retain(|(i, _)| i["id"] != id);
                if self.automations.len() + self.broken.len() == before {
                    return Err(unknown());
                }
                self.runner.cancel(&id);
                self.engine.reset(&id);
                self.save_automations()?;
                let _ = std::fs::remove_dir_all(crate::act::folder(&self.roots.config, &id));
                Ok(json!(true))
            }
            "systems.automations.run" => {
                let id = id("id")?;
                let a = self
                    .automations
                    .iter()
                    .find(|a| a.id == id)
                    .ok_or_else(unknown)?;
                if self.engine.is_stopped(&a.id) {
                    return Err("stopped because it ran too often; save it to use it again".into());
                }
                let fire = Fire {
                    automation: id,
                    event: "manual".into(),
                    program: None,
                    pid: None,
                };
                Ok(json!({ "started": self.fire(fire) }))
            }
            "systems.automations.reorder" => {
                let ids: Vec<String> = serde_json::from_value(params["ids"].clone())
                    .map_err(|_| live::on_field("ids", "expected a list of ids"))?;
                // Automations that are not named keep their order at the end.
                self.automations
                    .sort_by_key(|a| ids.iter().position(|i| *i == a.id).unwrap_or(usize::MAX));
                self.save_automations()?;
                Ok(json!(true))
            }
            "systems.files.add" => {
                let folder = crate::act::folder(&self.roots.config, &id("automation_id")?);
                let paths: Vec<std::path::PathBuf> =
                    serde_json::from_value(params["paths"].clone())
                        .ok()
                        .filter(|p: &Vec<_>| (1..=20).contains(&p.len()))
                        .ok_or_else(|| live::on_field("paths", "expected 1 to 20 paths"))?;
                let (mut files, mut started) = (Vec::new(), Vec::new());
                for path in paths {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or_default();
                    if matches!(ext, "desktop" | "lnk") {
                        // Edge case 8: a launcher becomes "start program".
                        let r = self.program_request(
                            "systems.programs.add_file",
                            &json!({ "path": path }),
                        )?;
                        started.push(r["program"]["id"].clone());
                        continue;
                    }
                    let name = crate::act::add_file(&folder, &path)
                        .map_err(|e| live::on_field("paths", e))?;
                    let size = std::fs::metadata(folder.join(&name)).map_or(0, |m| m.len());
                    files.push(json!({ "name": name, "size": size }));
                }
                Ok(json!({ "files": files, "programs": started }))
            }
            "systems.files.add_data" => {
                let folder = crate::act::folder(&self.roots.config, &id("automation_id")?);
                let text = |k: &str| params.get(k).and_then(Value::as_str).unwrap_or_default();
                let name = crate::act::add_data(&folder, text("name"), text("data"))
                    .map_err(|e| live::on_field("name", e))?;
                Ok(json!({ "files": [{ "name": name }] }))
            }
            "systems.files.test" => {
                let id = id("automation_id")?;
                let a = Automation::parse(&json!({
                    "id": id, "name": "Test run", "enabled": true, "mode": "parallel",
                    "when": { "triggers": [{ "type": "manual" }],
                              "actions": [{ "type": "run_file", "file": params["file"], "timeout_s": 60 }] },
                }))?;
                let started = self.runner.accepts(&a);
                if started {
                    let fire = Fire {
                        automation: id.clone(),
                        event: "test".into(),
                        program: None,
                        pid: None,
                    };
                    self.runner.start(
                        &a,
                        fire,
                        crate::act::folder(&self.roots.config, &id),
                        &self.send,
                    );
                }
                Ok(json!({ "started": started }))
            }
            other => Err(format!("unknown method {other:?}").into()),
        }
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

    /// Switches "always watch" of a program or of a running one (`live:…`).
    /// Returns the program, or nothing if it left the list.
    fn watch(&mut self, id: &str, on: bool) -> Result<Option<Program>, Failure> {
        if id.starts_with(active::LIVE) {
            let found = self.monitor.find_live(id);
            let g = found.ok_or_else(|| live::on_field("id", "unknown program"))?;
            let key = if cfg!(windows) { "windows" } else { "linux" };
            let new = json!({ "name": g.name, key: g.rule, "icon": g.icon, "command": g.command });
            return Ok(Some(programs::add(&mut self.programs, &new)?.0));
        }
        let i = (self.programs.iter().position(|p| p.id == id))
            .ok_or_else(|| live::on_field("id", "unknown program"))?;
        if !on && self.used_programs().contains(id) {
            return Err(live::on_field("on", "an automation uses this program"));
        }
        if !on && self.programs[i].origin == programs::Origin::Added {
            self.programs.remove(i);
            return Ok(None);
        }
        self.programs[i].watch = on;
        Ok(Some(self.programs[i].clone()))
    }

    /// Ids of the programs that automations refer to.
    fn used_programs(&self) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for a in &self.automations {
            programs::referenced(&json!(a), &mut ids);
        }
        for (item, _) in &self.broken {
            programs::referenced(&json!(item), &mut ids);
        }
        ids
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
                self.save_programs()?;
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
                self.save_programs()?;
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
            "systems.programs.watch" => {
                let p = self.watch(id()?, params["on"].as_bool().unwrap_or(true))?;
                self.save_programs()?;
                Ok(json!({ "program": p }))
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
                if p.command.is_empty() {
                    return Err("this program has no start command".into());
                }
                if !apps::is_program(&p.command[0]) {
                    return Err(
                        format!("could not start {}: {} is missing", p.name, p.command[0]).into(),
                    );
                }
                // Through `launch`, like a start from the menu.
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let mut cmd = std::process::Command::new(exe);
                cmd.args(["launch", &p.id, "--"])
                    .args(&p.command)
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
                if id.starts_with(active::LIVE) {
                    let found = self.monitor.find_live(id);
                    let g = found.ok_or_else(|| live::on_field("id", "unknown program"))?;
                    // Ending a service of the session can end the session.
                    if !g.app {
                        return Err("services in the background are not closed".into());
                    }
                }
                let pids = self.monitor.program_pids(id);
                // Edge case 6: processes of other users are only watched.
                if !pids.is_empty() && !pids.iter().any(|(_, own)| *own) {
                    return Err("its processes belong to another user".into());
                }
                for (pid, _) in pids.into_iter().filter(|(_, own)| *own) {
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
        if method.starts_with("systems.automations.") || method.starts_with("systems.files.") {
            return self.automation_request(method, &params);
        }
        if method.starts_with("systems.optimize.") {
            return self.optimize.request(method, &params);
        }
        if method.starts_with("systems.cleanup.") {
            return self
                .cleanup
                .request(method, &params, &self.monitor.partitions());
        }
        match method {
            "systems.fans.get" => Ok(self.fans.get()),
            "systems.fans.optimize.start" => {
                let clients = self.clients.clone();
                crate::fans::optimize_start(
                    &self.fan_optimize,
                    &self.fans.config,
                    &params,
                    move |status| clients.notify("fans-optimize", status),
                )?;
                Ok(json!(true))
            }
            "systems.fans.optimize.abort" => {
                crate::fans::optimize_abort(&self.fan_optimize);
                Ok(json!(true))
            }
            "systems.fans.optimize.status" => {
                let r = self.fan_optimize.lock().unwrap_or_else(|e| e.into_inner());
                Ok(json!({ "running": r.running, "status": r.status }))
            }
            "systems.fans.optimize.apply" => {
                let config =
                    self.fans
                        .optimize_apply(&self.fan_optimize)
                        .map_err(|(_, message)| Failure {
                            message,
                            field: None,
                        })?;
                self.clients.notify("fans-changed", json!({}));
                Ok(config)
            }
            "systems.fans.setup.status" => Ok(self.fans.setup_status(&self.roots.config)),
            "systems.fans.setup.mok" => {
                // The password dialog can take a while.
                let clients = self.clients.clone();
                let config = self.roots.config.clone();
                std::thread::spawn(move || {
                    let result = crate::fans::request_mok(&config);
                    clients.notify("fans-changed", json!({ "failed": result.err() }));
                });
                Ok(json!(true))
            }
            "systems.fans.setup.run" | "systems.fans.overdrive" => {
                // The password dialog can take a while.
                let clients = self.clients.clone();
                let config = self.roots.config.clone();
                let (setup, on) = (
                    method.ends_with("run"),
                    params["on"].as_bool().unwrap_or(false),
                );
                std::thread::spawn(move || {
                    let result = if setup {
                        crate::fans::run_setup(&config).map(|_| ())
                    } else {
                        crate::fans::overdrive(on)
                    };
                    clients.notify("fans-changed", json!({ "failed": result.err() }));
                    clients.notify("helper-changed", crate::helper::status());
                });
                Ok(json!(true))
            }
            "systems.fans.save" => {
                let config = self
                    .fans
                    .save(&params)
                    .map_err(|(field, message)| Failure {
                        message,
                        field: Some(field),
                    })?;
                self.clients.notify("fans-changed", json!({}));
                Ok(config)
            }
            "systems.fans.profile"
            | "systems.fans.hold"
            | "systems.fans.release"
            | "systems.fans.take"
            | "systems.fans.calibrate"
            | "systems.fans.abort"
            | "systems.fans.identify"
            | "systems.fans.unhold" => {
                let result =
                    self.fans
                        .command(method, &params)
                        .map_err(|(_, message)| Failure {
                            message,
                            field: None,
                        })?;
                self.clients.notify("fans-changed", json!({}));
                Ok(result)
            }
            "systems.logs.list" => Ok(json!({ "logs": crate::logs::list() })),
            "systems.logs.read" => crate::logs::read(&params),
            "hello" => {
                let answer = live::hello(&params)?;
                // tuxhub registers the hotkeys right away.
                self.clients
                    .notify_one(client, "shortcuts", self.shortcuts());
                Ok(answer)
            }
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
            "systems.launch.prepare" => self.prepare(&params),
            "systems.launch.status" => self.launch_status(params["token"].as_u64().unwrap_or(0)),
            "systems.programs.output" => {
                let path = self.output_file(params["id"].as_str().unwrap_or_default());
                let text = path.and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
                let end = &text[text.len().saturating_sub(64 * 1024)..];
                Ok(json!({ "output": String::from_utf8_lossy(end) }))
            }
            "systems.helper.status" => Ok(crate::helper::status()),
            "systems.prompt" => Ok(crate::elevate::current()),
            "systems.helper.setup" | "systems.helper.remove" => {
                // The password dialog can take a while.
                let (setup, clients) = (method.ends_with("setup"), self.clients.clone());
                let config = self.roots.config.clone();
                std::thread::spawn(move || {
                    let result = if setup {
                        crate::fans::run_setup(&config).map(|_| ())
                    } else {
                        crate::fans::run_remove(&config)
                    };
                    std::thread::sleep(Duration::from_millis(500));
                    let mut status = crate::helper::status();
                    status["failed"] = json!(result.err());
                    clients.notify("helper-changed", status);
                });
                Ok(json!(true))
            }
            "systems.overview" => Ok(self.overview()),
            "backup.describe" => Ok(backup::describe(locale())),
            "backup.export" => backup::export(&self.roots, &params),
            "backup.import" => self.import(&params),
            "action" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
                self.automation_request("systems.automations.run", &json!({ "id": id }))
            }
            other => Err(format!("unknown method {other:?}").into()),
        }
    }
}
