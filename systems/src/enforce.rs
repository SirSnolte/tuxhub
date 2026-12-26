//! Brings the PC into the state the "While … keep …" automations ask for:
//! passes on limits and holds, and closes programs that must not run.

use crate::engine::state::{Desired, Limits};
use crate::holds::Holds;
use crate::limits::{Limiter, Wanted};
use crate::monitor::Monitor;
use crate::platform;
use crate::service::Clients;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// A program that was asked to close has this long before it is ended.
const GRACE: Duration = Duration::from_secs(10);
/// How long a launched process counts before the process list shows it.
const LAUNCH: Duration = Duration::from_secs(10);

pub struct Enforcer {
    pub desired: Desired,
    limiter: Limiter,
    holds: Holds,
    /// Processes that were asked to close.
    closing: BTreeMap<u32, Instant>,
    warned: BTreeSet<(String, i64, u32)>,
    launched: Vec<(String, u32, Instant)>,
}

pub fn notify(title: &str, text: String) {
    let title = title.to_string();
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .appname("Systems")
            .summary(&title)
            .body(&text)
            .icon(crate::integration::APP_ID)
            .show();
    });
}

impl Enforcer {
    pub fn new() -> Self {
        Self {
            desired: Desired::default(),
            limiter: Limiter::default(),
            holds: Holds::default(),
            closing: BTreeMap::new(),
            warned: BTreeSet::new(),
            launched: Vec::new(),
        }
    }

    fn wanted(&self, m: &Monitor) -> Wanted {
        self.desired
            .limits
            .iter()
            .map(|(p, l)| {
                let mut pids: Vec<u32> = m
                    .program_pids(p)
                    .into_iter()
                    .filter(|(_, own)| *own)
                    .map(|(p, _)| p)
                    .collect();
                pids.extend(
                    self.launched
                        .iter()
                        .filter(|(q, ..)| q == p)
                        .map(|(_, pid, _)| *pid),
                );
                pids.sort_unstable();
                pids.dedup();
                (p.clone(), (l.clone(), pids))
            })
            .collect()
    }

    /// Puts a process that is about to become `program` under its limits;
    /// `ack` is told when they apply.
    pub fn launch(&mut self, program: &str, pid: u32, m: &Monitor, ack: Sender<()>) {
        if self
            .desired
            .limits
            .get(program)
            .is_none_or(|l| *l == Limits::default())
        {
            let _ = ack.send(());
            return;
        }
        self.launched.push((program.into(), pid, Instant::now()));
        self.limiter.set(self.wanted(m), Some(ack));
    }

    /// Why a program must not start now.
    pub fn refusal(&self, program: &str, m: &Monitor) -> Option<&'static str> {
        if self.desired.blocked.contains(program) {
            return Some("blocked");
        }
        let minutes = self.desired.time.get(&(program.to_string(), false))?;
        (m.used_ms(program, false) >= i64::from(*minutes) * 60_000).then_some("time-limit")
    }

    pub fn update(&mut self, desired: Desired, m: &mut Monitor, clients: &Clients) {
        self.desired = desired;
        self.launched.retain(|(.., t)| t.elapsed() < LAUNCH);
        self.limiter.set(self.wanted(m), None);
        self.holds.set(
            &self.desired.holds,
            &self.desired.tools,
            &self.desired.hosts,
        );
        m.set_latency(self.holds.latency());

        let mut close: BTreeMap<String, &str> = self
            .desired
            .blocked
            .iter()
            .map(|p| (p.clone(), "blocked"))
            .collect();
        for ((p, per_run), minutes) in &self.desired.time {
            if !m.program_pids(p).iter().any(|(_, own)| *own) {
                continue;
            }
            let left = i64::from(*minutes) * 60_000 - m.used_ms(p, *per_run);
            if left <= 0 {
                close.insert(p.clone(), "time-limit");
                continue;
            }
            // Edge case 15: one message 5 minutes and 1 minute before.
            for warn in [5, 1] {
                let key = (p.clone(), m.period(p, *per_run), warn);
                if left <= i64::from(warn) * 60_000
                    && *minutes > warn
                    && !self.warned.contains(&key)
                {
                    self.warned.insert(key);
                    if left > i64::from(warn - 1) * 60_000 {
                        notify(
                            &m.program_name(p),
                            format!("Time limit: closes in {warn} min"),
                        );
                        m.log(
                            "time-warning",
                            &format!("prog:{p}"),
                            json!({ "name": m.program_name(p), "minutes": warn }),
                            clients,
                        );
                    }
                }
            }
        }
        let mut still = BTreeMap::new();
        for (p, why) in close {
            let mut new = false;
            for (pid, _) in m.program_pids(&p).into_iter().filter(|(_, own)| *own) {
                let asked = self.closing.get(&pid).copied();
                match asked {
                    None => {
                        platform::terminate(pid);
                        new = true;
                    }
                    Some(t) if t.elapsed() >= GRACE => platform::kill(pid),
                    Some(_) => {}
                }
                still.insert(pid, asked.unwrap_or_else(Instant::now));
            }
            if new {
                let data = json!({ "name": m.program_name(&p), "reason": why });
                m.log("program-closed", &format!("prog:{p}"), data, clients);
            }
        }
        self.closing = still;
        for p in &self.desired.single {
            for pid in m.later_instances(p) {
                platform::terminate(pid);
            }
        }
    }

    /// Bytes per program counted by the helper, and when.
    pub fn traffic(&self) -> Option<(Instant, BTreeMap<String, f64>)> {
        self.limiter.traffic()
    }

    /// The service restarts after an update: network rules stay meanwhile.
    pub fn keep_network(&mut self) {
        self.limiter.keep_network();
    }

    /// Why the state of an automation could not be reached.
    pub fn error(&self, keep: &[crate::engine::model::Keep]) -> Option<String> {
        use crate::engine::{model::Keep, state::Hold};
        let limits = self.limiter.errors();
        keep.iter().find_map(|k| match k {
            Keep::KeepAwake {} => self.holds.hold_error(Hold::Awake),
            Keep::DoNotDisturb {} => self.holds.hold_error(Hold::DoNotDisturb),
            Keep::PowerProfile { profile } => self.holds.hold_error(Hold::Profile(*profile)),
            Keep::Tool { tool } => self.holds.tool_error(tool),
            Keep::RamLimit { program, .. }
            | Keep::CpuLimit { program, .. }
            | Keep::Priority { program, .. }
            | Keep::CpuCores { program, .. } => limits
                .get(program)
                .filter(|e| *e != crate::helper::MISSING)
                .cloned(),
            Keep::Network {
                mode: crate::engine::model::NetMode::Count,
                ..
            } if cfg!(windows) => Some("not available on Windows yet".into()),
            Keep::Network { program, .. } => limits.get(program).cloned(),
            _ => None,
        })
    }
}
