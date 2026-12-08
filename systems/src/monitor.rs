//! Measuring in the service: takes a sample every sample interval, keeps
//! the history, sends live values to the clients that asked for them, and
//! notices removed drives, warnings and sleep.

use crate::collect::procs::{self, Proc, Totals, Tracker};
use crate::collect::{self, Collector, Item, Metrics, Snapshot, Spec};
use crate::engine::{Event, World, model::ProgramEvent};
use crate::history::{self, History};
use crate::live::{Failure, on_field};
use crate::platform::ExitWatch;
use crate::programs::{Detection, Program};
use crate::service::Clients;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DRIVE_INTERVAL: Duration = Duration::from_secs(5);
const PRUNE_INTERVAL: Duration = Duration::from_secs(3600);
const HEALTH_INTERVAL: Duration = Duration::from_secs(600);
/// The wall clock ran this much longer than the service: the PC slept.
const SLEEP_GAP_MS: i64 = 5000;
const MAX_SUBJECTS: usize = 64;
const MAX_RANGE_MS: i64 = 400 * 24 * 3600 * 1000;

type Health = Arc<Mutex<BTreeMap<String, bool>>>;

pub struct Monitor {
    collector: Collector,
    history: History,
    last: Snapshot,
    /// Subjects each client wants live values of; `*` is all.
    subs: BTreeMap<u64, BTreeSet<String>>,
    next_sample: Instant,
    next_drives: Instant,
    next_prune: Instant,
    /// Wall and monotonic time of the last sample, to notice sleep.
    clock: (i64, Instant),
    /// Keys of the warnings that are active, to log each one once.
    warned: BTreeSet<String>,
    health: Health,
    tracker: Tracker,
    programs: Vec<Program>,
    rules: Vec<Option<Detection>>,
    procs: Vec<Proc>,
    totals: Vec<Totals>,
    /// Open run of each running program: id in the history.
    runs: BTreeMap<String, i64>,
    /// Programs seen before: one that runs when it is first seen did not
    /// just start.
    seen: BTreeSet<String>,
    /// Starts and ends since the automations last looked.
    changes: Vec<Event>,
    /// Start of the current run and the watch for a crash.
    current: BTreeMap<String, (i64, ExitWatch)>,
    /// Ended programs whose core dump may still come.
    ended: Vec<(String, ExitWatch, Instant)>,
    online: Option<bool>,
    pub desktop: crate::desktop::Desktop,
    latency: BTreeMap<String, Option<f64>>,
    /// Addresses each program of `watch_connections` used in this run.
    remotes: BTreeMap<String, BTreeSet<String>>,
    /// Network bytes per program from the helper, and when they were read.
    traffic: (Instant, BTreeMap<String, f64>),
    rates: BTreeMap<String, (f64, f64)>,
    #[cfg(unix)]
    meter: collect::traffic::Meter,
    /// Bytes per second each process receives and sends (TCP, Linux).
    flow: std::collections::HashMap<u32, (f64, f64)>,
}

impl Monitor {
    pub fn new(data_dir: &Path) -> Self {
        let now = collect::now_ms();
        let mut history = History::open(&history::path(data_dir), now);
        history.event(
            now,
            "service-started",
            None,
            json!({ "version": env!("CARGO_PKG_VERSION") }),
        );
        let collector = Collector::new();
        let health: Health = Arc::default();
        {
            // The health checks ask udisks2, which can take a moment.
            let (health, drives) = (health.clone(), collector.drives_handle());
            let _ = std::thread::Builder::new()
                .name("health".into())
                .spawn(move || {
                    loop {
                        let list = drives.lock().unwrap().clone();
                        let result = collect::drive_health(&list);
                        *health.lock().unwrap() = result.into_iter().collect();
                        std::thread::sleep(HEALTH_INTERVAL);
                    }
                });
        }
        let t = Instant::now();
        Self {
            collector,
            history,
            last: Snapshot::default(),
            subs: BTreeMap::new(),
            next_sample: t,
            next_drives: t + DRIVE_INTERVAL,
            next_prune: t,
            clock: (now, t),
            warned: BTreeSet::new(),
            health,
            tracker: Tracker::new(),
            programs: Vec::new(),
            rules: Vec::new(),
            procs: Vec::new(),
            totals: Vec::new(),
            runs: BTreeMap::new(),
            seen: BTreeSet::new(),
            changes: Vec::new(),
            current: BTreeMap::new(),
            ended: Vec::new(),
            online: None,
            desktop: Default::default(),
            latency: BTreeMap::new(),
            remotes: BTreeMap::new(),
            traffic: (t, BTreeMap::new()),
            #[cfg(unix)]
            meter: Default::default(),
            flow: Default::default(),
            rates: BTreeMap::new(),
        }
    }

    /// The programs to watch, after a change of the list.
    pub fn set_programs(&mut self, programs: &[Program]) {
        self.programs = programs.to_vec();
        self.rules = procs::resolve_rules(programs);
        self.assign();
    }

    fn assign(&mut self) {
        let assigned = procs::assign(&self.procs, &self.rules);
        #[cfg(windows)]
        for p in &self.procs {
            if let (Some(i), Some(exe)) = (assigned.get(&p.pid), &p.exe) {
                crate::helper::learn(&self.programs[*i].id, exe);
            }
        }
        #[cfg(windows)]
        for p in &self.programs {
            if let Some(Detection::Exe(exe)) = &p.windows {
                crate::helper::learn(&p.id, exe);
            }
        }
        self.totals = procs::totals(&self.procs, &assigned, self.programs.len());
    }

    /// Watches the programs: values for the history, and a run in the
    /// history (with an event) when one starts or ends.
    fn track(&mut self, snap: &mut Snapshot, clients: &Clients) {
        let watched: Vec<u32> = self
            .totals
            .iter()
            .flat_map(|t| t.pids.iter().map(|(p, _)| *p))
            .collect();
        // Values of every process only while an interface shows them.
        let all_values = !self.subs.is_empty();
        self.procs = self.tracker.scan(&watched, all_values);
        self.assign();
        #[cfg(unix)]
        {
            let own = self.procs.iter().filter(|p| p.own).map(|p| p.pid);
            let pids = if all_values {
                own.collect()
            } else {
                let totals = self.totals.iter().flat_map(|t| &t.pids);
                let programs: std::collections::HashSet<u32> = totals.map(|(p, _)| *p).collect();
                own.filter(|p| programs.contains(p)).collect()
            };
            self.flow = self.meter.sample(pids);
            let seconds = self.meter.seconds;
            for (p, t) in self.programs.iter().zip(&self.totals) {
                let (rx, tx) = self.flow_of(t);
                for (metric, rate) in [("rx_bytes", rx), ("tx_bytes", tx)] {
                    if rate > 0.0 {
                        let subject = format!("prog:{}", p.id);
                        self.history.add(&subject, metric, rate * seconds);
                    }
                }
            }
        }
        let flows: Vec<(f64, f64)> = self.totals.iter().map(|t| self.flow_of(t)).collect();
        for ((p, t), (rx, tx)) in self.programs.iter().zip(&self.totals).zip(flows) {
            let running = !t.pids.is_empty();
            if running {
                let mut m = Metrics::from([
                    ("cpu", Some(t.cpu)),
                    ("ram", Some(t.memory as f64)),
                    ("gpu", t.gpu),
                    ("read", Some(t.read)),
                    ("write", Some(t.write)),
                ]);
                if cfg!(unix) {
                    m.extend([("rx", Some(rx)), ("tx", Some(tx))]);
                }
                snap.subjects.insert(format!("prog:{}", p.id), m);
            }
            let subject = format!("prog:{}", p.id);
            let known = !self.seen.insert(p.id.clone());
            let change = |event| Event::Program {
                program: p.id.clone(),
                event,
                pid: t
                    .pids
                    .iter()
                    .min_by_key(|(_, start)| *start)
                    .map(|(pid, _)| *pid),
            };
            match (running, self.runs.get(&p.id).copied()) {
                (true, None) => {
                    if let Some((pid, _)) = t.pids.iter().min_by_key(|(_, start)| *start) {
                        self.current
                            .insert(p.id.clone(), (snap.ts_ms, ExitWatch::new(*pid)));
                    }
                    if known {
                        self.changes.push(change(ProgramEvent::Started));
                    }
                    if let Some(id) = self.history.run_started(&p.id, snap.ts_ms, &t.pids) {
                        self.runs.insert(p.id.clone(), id);
                    }
                    let e = self.history.event(
                        snap.ts_ms,
                        "program-started",
                        Some(&subject),
                        json!({ "name": p.name }),
                    );
                    clients.notify("event", e);
                    clients.notify("programs-changed", json!({}));
                }
                (false, Some(id)) => {
                    self.changes.push(change(ProgramEvent::Exited));
                    if let Some((_, watch)) = self.current.remove(&p.id) {
                        self.ended.push((p.id.clone(), watch, Instant::now()));
                    }
                    self.runs.remove(&p.id);
                    self.history.run_ended(id, snap.ts_ms);
                    let e = self.history.event(
                        snap.ts_ms,
                        "program-exited",
                        Some(&subject),
                        json!({ "name": p.name }),
                    );
                    clients.notify("event", e);
                    clients.notify("programs-changed", json!({}));
                }
                _ => {}
            }
        }
        // A core dump is written a moment after the end.
        let mut crashed = Vec::new();
        self.ended.retain(|(p, w, t)| {
            let crash = w.crashed();
            if crash {
                crashed.push(p.clone());
            }
            !crash && t.elapsed() < Duration::from_secs(10)
        });
        for p in crashed {
            self.changes.push(Event::Program {
                program: p.clone(),
                event: ProgramEvent::Crashed,
                pid: None,
            });
            self.log(
                "program-crashed",
                &format!("prog:{p}"),
                json!({ "name": self.program_name(&p) }),
                clients,
            );
        }
        // Programs removed from the list end their run too.
        let ids: BTreeSet<&str> = self.programs.iter().map(|p| p.id.as_str()).collect();
        let gone: Vec<(String, i64)> = self
            .runs
            .iter()
            .filter(|(k, _)| !ids.contains(k.as_str()))
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        self.seen.retain(|s| ids.contains(s.as_str()));
        for (k, id) in gone {
            self.runs.remove(&k);
            self.history.run_ended(id, snap.ts_ms);
        }
    }

    pub fn set_latency(&mut self, l: BTreeMap<String, Option<f64>>) {
        self.latency = l;
    }

    pub fn program_name(&self, id: &str) -> String {
        self.programs
            .iter()
            .find(|p| p.id == id)
            .map_or_else(|| id.into(), |p| p.name.clone())
    }

    /// Start of the local day.
    fn today() -> i64 {
        let now = collect::now_ms();
        now - i64::from(crate::platform::local_time().minute) * 60_000 - now.rem_euclid(60_000)
    }

    /// Run time of a program today, or in its current run.
    pub fn used_ms(&self, id: &str, per_run: bool) -> i64 {
        let now = collect::now_ms();
        if per_run {
            return self.current.get(id).map_or(0, |(start, _)| now - start);
        }
        self.history.runtime_since(id, Self::today(), now)
    }

    /// Tells days, or runs, apart.
    pub fn period(&self, id: &str, per_run: bool) -> i64 {
        if per_run {
            self.current.get(id).map_or(0, |(s, _)| *s)
        } else {
            i64::from(crate::platform::local_time().day)
        }
    }

    /// Main processes of a program started after its first one: same
    /// program file, not started by the program itself.
    pub fn later_instances(&self, id: &str) -> Vec<u32> {
        let pids: BTreeSet<u32> = self.program_pids(id).into_iter().map(|(p, _)| p).collect();
        let mut roots: Vec<&Proc> = self
            .procs
            .iter()
            .filter(|p| {
                p.own && pids.contains(&p.pid) && p.parent.is_none_or(|q| !pids.contains(&q))
            })
            .collect();
        roots.sort_by_key(|p| (p.start, p.pid));
        let Some(first) = roots.first().copied() else {
            return Vec::new();
        };
        roots
            .iter()
            .skip(1)
            .filter(|p| p.exe == first.exe && p.name == first.name)
            .map(|p| p.pid)
            .collect()
    }

    /// Looks for connections of these programs to new addresses.
    pub fn watch_connections(&mut self, programs: &BTreeSet<String>) {
        self.remotes.retain(|p, _| programs.contains(p));
        for p in programs {
            let pids: Vec<u32> = self.program_pids(p).into_iter().map(|(p, _)| p).collect();
            if pids.is_empty() {
                self.remotes.remove(p);
                continue;
            }
            let first = !self.remotes.contains_key(p);
            let seen = self.remotes.entry(p.clone()).or_default();
            for c in collect::conns::of(&pids) {
                let remote = c.remote.rsplit_once(':').map_or("", |(a, _)| a).to_string();
                let local = ["0.0.0.0", "[::]", "127.", "[::1]"]
                    .iter()
                    .any(|l| remote.starts_with(l));
                if !local && !remote.is_empty() && seen.insert(remote.clone()) && !first {
                    self.changes.push(Event::Connection {
                        program: p.clone(),
                        remote,
                    });
                }
            }
        }
    }

    /// Network use per program, from the counters of the helper.
    pub fn set_traffic(&mut self, counted: Option<(Instant, BTreeMap<String, f64>)>) {
        let Some((at, bytes)) = counted else {
            self.rates.clear();
            return;
        };
        let seconds = at.saturating_duration_since(self.traffic.0).as_secs_f64();
        if seconds < 1.0 {
            return;
        }
        self.rates = bytes
            .iter()
            .map(|(p, b)| {
                let before = self.traffic.1.get(p).copied().unwrap_or(*b);
                // Means per second of each minute, so times 60.
                let today = self
                    .history
                    .sum_since(&format!("prog:{p}"), "net", Self::today())
                    * 60.0;
                (p.clone(), ((b - before).max(0.0) / seconds, today))
            })
            .collect();
        self.traffic = (at, bytes);
    }

    /// Program starts and ends since the last call.
    pub fn take_changes(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.changes)
    }

    /// Stores an event and sends it to the clients.
    pub fn log(&mut self, kind: &str, subject: &str, data: Value, clients: &Clients) {
        let e = self
            .history
            .event(collect::now_ms(), kind, Some(subject), data);
        clients.notify("event", e);
    }

    /// The newest event of a subject.
    pub fn last_event(&self, subject: &str) -> Option<Value> {
        self.history.events(1, Some(subject)).pop()
    }

    /// State of a program: `running`, `stopped` or `not-found` (no longer
    /// installed; its properties pause).
    fn state(&self, i: usize) -> &'static str {
        if !self.totals.get(i).is_none_or(|t| t.pids.is_empty()) {
            return "running";
        }
        let installed = match self.programs[i].detection() {
            Some(d) => collect::apps::installed_target(d) && self.rules[i].is_some(),
            None => false,
        };
        if installed { "stopped" } else { "not-found" }
    }

    /// The programs with state and current values.
    pub fn programs_json(&self) -> Vec<Value> {
        self.programs
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let t = self.totals.get(i).cloned().unwrap_or_default();
                let mut m = crate::programs::to_json(p);
                m.insert("state".into(), json!(self.state(i)));
                m.insert("subject".into(), json!(format!("prog:{}", p.id)));
                m.insert("processes".into(), json!(t.pids.len()));
                m.insert("foreign".into(), json!(t.foreign));
                m.insert("values".into(), {
                    let (rx, tx) = self.flow_of(&t);
                    json!({ "cpu": t.cpu, "ram": t.memory, "gpu": t.gpu, "rx": rx, "tx": tx })
                });
                m.insert("supported".into(), json!(p.detection().is_some()));
                Value::Object(m)
            })
            .collect()
    }

    /// Details of one program: values, processes, runs and run time per day.
    pub fn program(&self, params: &Value) -> Result<Value, Failure> {
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| on_field("id", "`id` is missing"))?;
        let i = self
            .programs
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| on_field("id", "unknown program"))?;
        let offset = params
            .get("offset_min")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(-840, 840)
            * 60_000;
        let t = self.totals.get(i).cloned().unwrap_or_default();
        let processes: Vec<Value> = self
            .procs
            .iter()
            .filter(|p| t.pids.contains(&(p.pid, p.start)))
            .map(|p| json!({ "pid": p.pid, "name": p.name, "exe": p.exe, "own": p.own, "cpu": p.cpu, "ram": p.memory }))
            .collect();
        let now = collect::now_ms();
        Ok(json!({
            "program": self.programs_json()[i],
            "processes": processes,
            "runs": self.history.runs(id, 20),
            "per_day": self.history.runtime_per_day(id, now, 7, offset),
            "events": self.history.events(20, Some(&format!("prog:{id}"))),
            "resolved": self.rules[i],
            "folders": self.folders(id),
            "today": {
                "rx": self.history.total_since(&format!("prog:{id}"), "rx_bytes", Self::today()),
                "tx": self.history.total_since(&format!("prog:{id}"), "tx_bytes", Self::today()),
            },
        }))
    }

    /// What the processes of a program receive and send per second.
    fn flow_of(&self, t: &Totals) -> (f64, f64) {
        let flows = t.pids.iter().filter_map(|(p, _)| self.flow.get(p));
        flows.fold((0.0, 0.0), |a, f| (a.0 + f.0, a.1 + f.1))
    }

    /// Where a program keeps its files.
    fn folders(&self, id: &str) -> Vec<crate::folders::Folder> {
        let Some(i) = self.programs.iter().position(|p| p.id == id) else {
            return Vec::new();
        };
        let t = &self.totals[i];
        let running = self
            .procs
            .iter()
            .filter(|p| t.pids.contains(&(p.pid, p.start)));
        let exes: BTreeSet<String> = running.filter_map(|p| p.exe.clone()).collect();
        let exes: Vec<String> = exes.into_iter().collect();
        crate::folders::of(&self.programs[i].name, self.rules[i].as_ref(), &exes)
    }

    /// Processes of a program as `(pid, own)`.
    pub fn program_pids(&self, id: &str) -> Vec<(u32, bool)> {
        let Some(i) = self.programs.iter().position(|p| p.id == id) else {
            return Vec::new();
        };
        let t = &self.totals[i];
        self.procs
            .iter()
            .filter(|p| t.pids.contains(&(p.pid, p.start)))
            .map(|p| (p.pid, p.own))
            .collect()
    }

    /// The busiest programs right now, grouped by name, by `cpu`, `ram`,
    /// `gpu` or `net`.
    pub fn top(&self, by: &str, limit: usize) -> Vec<Value> {
        #[derive(Default)]
        struct Group {
            cpu: f64,
            ram: u64,
            gpu: f64,
            rx: f64,
            tx: f64,
            processes: usize,
        }
        let mut groups: BTreeMap<String, Group> = BTreeMap::new();
        for p in &self.procs {
            let g = groups.entry(p.display_name()).or_default();
            g.cpu += p.cpu;
            g.ram += p.memory;
            g.gpu += p.gpu.unwrap_or(0.0);
            let (rx, tx) = self.flow.get(&p.pid).copied().unwrap_or_default();
            g.rx += rx;
            g.tx += tx;
            g.processes += 1;
        }
        let key = |g: &Group| match by {
            "ram" => g.ram as f64,
            "gpu" => g.gpu,
            "net" => g.rx + g.tx,
            _ => g.cpu,
        };
        let mut list: Vec<(String, Group)> = groups.into_iter().collect();
        if by == "net" {
            list.retain(|(_, g)| key(g) > 0.0);
        }
        list.sort_by(|a, b| key(&b.1).total_cmp(&key(&a.1)));
        list.into_iter()
            .take(limit)
            .map(|(name, g)| {
                json!({
                    "name": name, "cpu": g.cpu, "ram": g.ram, "gpu": g.gpu,
                    "rx": g.rx, "tx": g.tx, "processes": g.processes,
                })
            })
            .collect()
    }

    /// Running processes as candidates for "Add program", one per program.
    pub fn process_candidates(&self) -> Vec<collect::apps::Candidate> {
        let mut out: Vec<collect::apps::Candidate> = Vec::new();
        for p in self.procs.iter().filter(|p| p.own) {
            let detection = match (&p.flatpak, &p.exe) {
                (Some(f), _) => Detection::Flatpak(f.clone()),
                (None, Some(e)) => Detection::Exe(e.clone()),
                (None, None) => continue,
            };
            if out.iter().any(|c| c.detection == detection) {
                continue;
            }
            out.push(collect::apps::Candidate {
                name: p.display_name(),
                source: "process",
                icon: None,
                detail: match &detection {
                    Detection::Flatpak(f) | Detection::Exe(f) => f.clone(),
                    _ => String::new(),
                },
                detection,
                command: Vec::new(),
            });
        }
        out.sort_by_key(|c| c.name.to_lowercase());
        out
    }

    pub fn next_due(&self) -> Instant {
        self.next_sample.min(self.next_drives).min(self.next_prune)
    }

    /// Does the work that is due.
    pub fn tick(&mut self, interval: Duration, history_days: u64, clients: &Clients) {
        let now = Instant::now();
        if now >= self.next_prune {
            self.next_prune = now + PRUNE_INTERVAL;
            self.history.prune(collect::now_ms(), history_days);
        }
        if now >= self.next_drives {
            self.next_drives = now + DRIVE_INTERVAL;
            self.check_drives(clients);
        }
        if now >= self.next_sample {
            self.next_sample = now + interval;
            self.sample(clients);
        }
    }

    fn sample(&mut self, clients: &Clients) {
        let snap = self.collector.sample();
        let (wall, mono) = self.clock;
        let slept = (snap.ts_ms - wall) - mono.elapsed().as_millis() as i64;
        if slept > SLEEP_GAP_MS && !self.last.subjects.is_empty() {
            // Edge case 19: a gap in the graphs, and an event.
            self.history.gap(wall + 1);
            let e = self
                .history
                .event(snap.ts_ms, "resumed", None, json!({ "slept_ms": slept }));
            clients.notify("event", e);
        }
        self.clock = (snap.ts_ms, Instant::now());
        let mut snap = snap;
        self.track(&mut snap, clients);
        for (host, ms) in &self.latency {
            snap.subjects
                .insert(format!("ping:{host}"), Metrics::from([("latency", *ms)]));
        }
        for (p, (rate, today)) in &self.rates {
            if let Some(m) = snap.subjects.get_mut(&format!("prog:{p}")) {
                m.insert("net", Some(*rate));
                m.insert("data", Some(*today));
            }
        }
        let online = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|s| s.connect("192.0.2.1:9"))
            .is_ok();
        if self.online.replace(online).is_some_and(|o| o != online) {
            self.changes.push(Event::Network(online));
        }
        self.history.record(&snap);
        self.warn(&snap, clients);
        self.subs.retain(|id, _| clients.contains(*id));
        for (client, subjects) in &self.subs {
            let only: Option<Vec<String>> =
                (!subjects.contains("*")).then(|| subjects.iter().cloned().collect());
            clients.notify_one(*client, "samples", snap.to_json(only.as_deref()));
        }
        self.last = snap;
    }

    /// Edge case 20: a removed drive stays listed as disconnected, and the
    /// change is logged.
    fn check_drives(&mut self, clients: &Clients) {
        let (added, removed) = self.collector.refresh_drives();
        if added.is_empty() && removed.is_empty() {
            return;
        }
        let ts = collect::now_ms();
        for (ids, kind) in [(added, "drive-connected"), (removed, "drive-disconnected")] {
            for id in ids {
                let subject = format!("drive:{id}");
                let e = self.history.event(ts, kind, Some(&subject), Value::Null);
                clients.notify("event", e);
            }
        }
        clients.notify("hardware-changed", json!({}));
    }

    /// Logs each new warning once.
    fn warn(&mut self, snap: &Snapshot, clients: &Clients) {
        let warnings = self.collector.warnings(snap);
        let keys: BTreeSet<String> = warnings
            .iter()
            .map(|w| format!("{}:{}", w["kind"], w["item"]))
            .collect();
        for w in &warnings {
            let key = format!("{}:{}", w["kind"], w["item"]);
            if !self.warned.contains(&key) {
                let subject = w["item"].as_str().map(str::to_string);
                let e = self
                    .history
                    .event(snap.ts_ms, "warning", subject.as_deref(), w.clone());
                clients.notify("event", e);
            }
        }
        self.warned = keys;
    }

    /// The hardware with the drive health added.
    fn items(&self) -> Vec<Item> {
        let health = self.health.lock().unwrap().clone();
        let mut items = self.collector.items();
        for item in &mut items {
            if item.kind == "drive"
                && let Some(ok) = item.id.strip_prefix("drive-").and_then(|id| health.get(id))
            {
                item.specs
                    .push(Spec::new("health", if *ok { "good" } else { "failing" }));
            }
        }
        items
    }

    /// Closes the history before an import replaces it.
    pub fn close_history(&mut self) {
        self.history.close();
    }

    pub fn reopen_history(&mut self) {
        self.history.reopen(collect::now_ms());
    }

    /// Answers the hardware and history methods; `None` for other methods.
    pub fn request(
        &mut self,
        client: u64,
        method: &str,
        params: &Value,
    ) -> Option<Result<Value, Failure>> {
        Some(match method {
            "systems.subscribe" => self.subscribe(client, params),
            "systems.unsubscribe" => {
                self.subs.remove(&client);
                Ok(json!(true))
            }
            "systems.hardware.list" => Ok(json!({ "items": self.items() })),
            "systems.hardware.get" => self.get(params),
            "systems.specs" => {
                let (system, items) = (self.collector.system_specs(), self.items());
                let text = collect::summary_text(&system, &items);
                Ok(json!({ "system": system, "items": items, "text": text }))
            }
            "systems.history.query" => self.query(params),
            "systems.programs.top" => {
                let by = params.get("by").and_then(Value::as_str).unwrap_or("cpu");
                Ok(json!({ "top": self.top(by, 8) }))
            }
            "systems.programs.get" => self.program(params),
            "systems.programs.open_folder" => {
                let id = params["id"].as_str().unwrap_or_default();
                let path = params["path"].as_str().unwrap_or_default();
                match self
                    .folders(id)
                    .iter()
                    .find(|f| f.path.to_str() == Some(path))
                {
                    Some(f) => crate::folders::open(&f.path)
                        .map(|()| json!(true))
                        .map_err(Failure::from),
                    None => Err(on_field("path", "not a folder of this program")),
                }
            }
            "systems.programs.connections" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
                let pids: Vec<u32> = self.program_pids(id).into_iter().map(|(p, _)| p).collect();
                Ok(json!({ "connections": collect::conns::of(&pids) }))
            }
            "systems.events.query" => {
                let limit = params
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .min(500);
                let subject = params.get("subject").and_then(Value::as_str);
                Ok(json!({ "events": self.history.events(limit as u32, subject) }))
            }
            _ => return None,
        })
    }

    /// The partitions of all connected drives.
    pub fn partitions(&self) -> Vec<collect::Partition> {
        let drives = self.collector.drives_handle();
        let drives = drives.lock().unwrap();
        drives.iter().flat_map(|d| d.partitions.clone()).collect()
    }

    /// Values and lists for the overview page.
    pub fn overview(&self) -> Value {
        let items: Vec<Value> = self
            .items()
            .into_iter()
            .filter(|i| i.kind != "sensors")
            .map(|i| {
                let parts: Vec<Value> = i
                    .children
                    .iter()
                    .filter(|c| c.kind == "partition")
                    .map(|c| json!({ "id": c.id, "name": c.name, "subject": c.subject, "specs": c.specs }))
                    .collect();
                json!({
                    "id": i.id, "kind": i.kind, "name": i.name, "connected": i.connected,
                    "subject": i.subject, "na": i.na, "specs": i.specs, "partitions": parts,
                })
            })
            .collect();
        json!({
            "items": items,
            "values": self.last.to_json(None),
            "warnings": self.collector.warnings(&self.last),
            "events": self.history.events(20, None),
            "top": self.top("cpu", 5),
        })
    }

    fn subscribe(&mut self, client: u64, params: &Value) -> Result<Value, Failure> {
        let subjects = params
            .get("subjects")
            .and_then(Value::as_array)
            .filter(|a| a.len() <= MAX_SUBJECTS)
            .ok_or_else(|| on_field("subjects", "expected a list of up to 64 subjects"))?;
        let mut set = BTreeSet::new();
        for s in subjects {
            let s = s
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or_else(|| on_field("subjects", "subjects are short texts"))?;
            set.insert(s.to_string());
        }
        let only: Vec<String> = set.iter().cloned().collect();
        let current = if set.contains("*") {
            self.last.to_json(None)
        } else {
            self.last.to_json(Some(&only))
        };
        self.subs.insert(client, set);
        Ok(current)
    }

    fn get(&self, params: &Value) -> Result<Value, Failure> {
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| on_field("id", "`id` is missing"))?;
        fn find(items: Vec<Item>, id: &str) -> Option<Item> {
            for i in items {
                if i.id == id {
                    return Some(i);
                }
                if let Some(c) = find(i.children, id) {
                    return Some(c);
                }
            }
            None
        }
        let item = find(self.items(), id).ok_or_else(|| on_field("id", "unknown hardware"))?;
        let events = item
            .subject
            .as_deref()
            .map(|s| self.history.events(20, Some(s)))
            .unwrap_or_default();
        Ok(json!({ "item": item, "events": events }))
    }

    fn query(&self, params: &Value) -> Result<Value, Failure> {
        let text = |k: &str, max: usize| {
            params
                .get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= max)
                .ok_or_else(|| on_field(k, format!("`{k}` is missing or too long")))
        };
        let (subject, metric) = (text("subject", 128)?, text("metric", 32)?);
        let int = |k: &str| {
            params
                .get(k)
                .and_then(Value::as_i64)
                .ok_or_else(|| on_field(k, format!("`{k}` must be a time in milliseconds")))
        };
        let (from, to) = (int("from")?, int("to")?);
        if from > to || to - from > MAX_RANGE_MS {
            return Err(on_field(
                "from",
                "the range must be positive and at most 400 days",
            ));
        }
        Ok(json!({ "points": self.history.query(subject, metric, from, to) }))
    }
}

impl World for Monitor {
    fn now_ms(&self) -> i64 {
        collect::now_ms()
    }

    fn local(&self) -> crate::engine::LocalTime {
        crate::platform::local_time()
    }

    fn running(&self, program: &str) -> bool {
        self.programs
            .iter()
            .zip(&self.totals)
            .any(|(p, t)| p.id == program && !t.pids.is_empty())
    }

    fn value(&self, subject: &str, metric: &str) -> Option<f64> {
        self.last.get(subject, metric)
    }

    fn online(&self) -> bool {
        self.online.unwrap_or(true)
    }

    fn idle_s(&self) -> Option<u64> {
        self.desktop.idle_s()
    }

    fn foreground(&self, program: &str) -> Option<bool> {
        let f = self.desktop.focus()?;
        let entry = self.programs.iter().find(|p| p.id == program)?.menu_entry();
        Some(
            self.program_pids(program)
                .iter()
                .any(|(pid, _)| *pid == f.pid)
                || (!f.entry.is_empty() && entry.as_ref() == Some(&f.entry)),
        )
    }

    fn tool(&self, id: &str) -> Option<bool> {
        self.desktop.tool(id)
    }

    fn on_battery(&self) -> bool {
        collect::on_battery()
    }
}
