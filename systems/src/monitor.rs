//! Measuring in the service: takes a sample every sample interval, keeps
//! the history, sends live values to the clients that asked for them, and
//! notices removed drives, warnings and sleep.

use crate::collect::{self, Collector, Item, Snapshot, Spec};
use crate::history::{self, History};
use crate::live::{Failure, on_field};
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
        }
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
