//! Runs the actions of automations, each run in a thread of its own. The
//! service stays the only owner of state: a run asks it to start or stop
//! programs and reports through `Report`.

use crate::act;
use crate::engine::Fire;
use crate::engine::model::{Action, Automation, Mode};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_WAITING: usize = 10;
const MAX_PARALLEL: usize = 10;

/// What a run tells the service.
pub enum Report {
    /// An entry for the history.
    Event {
        automation: String,
        kind: &'static str,
        data: Value,
    },
    /// Start or stop a program; the answer is an error text.
    Program {
        start: bool,
        id: String,
        reply: std::sync::mpsc::Sender<Result<(), String>>,
    },
    Done {
        automation: String,
        run: u64,
        ok: bool,
    },
}

pub type Send = Arc<dyn Fn(Report) + std::marker::Send + Sync>;

#[derive(Default)]
pub struct Runner {
    next: u64,
    active: HashMap<String, Vec<(u64, Arc<AtomicBool>)>>,
    waiting: HashMap<String, VecDeque<(Automation, Fire)>>,
}

impl Runner {
    pub fn is_running(&self, id: &str) -> bool {
        self.active.contains_key(id)
    }

    /// Whether a run would start or wait now, by the automation's mode.
    pub fn accepts(&self, a: &Automation) -> bool {
        let active = self.active.get(&a.id).map_or(0, Vec::len);
        match a.mode {
            Mode::Single => active == 0,
            Mode::Restart => true,
            Mode::Queued => self.waiting.get(&a.id).map_or(0, VecDeque::len) < MAX_WAITING,
            Mode::Parallel => active < MAX_PARALLEL,
        }
    }

    pub fn start(&mut self, a: &Automation, fire: Fire, folder: PathBuf, send: &Send) {
        if a.mode == Mode::Restart {
            self.cancel(&a.id);
        }
        if a.mode == Mode::Queued && self.is_running(&a.id) {
            self.waiting
                .entry(a.id.clone())
                .or_default()
                .push_back((a.clone(), fire));
            return;
        }
        self.next += 1;
        let (run, cancel) = (self.next, Arc::new(AtomicBool::new(false)));
        self.active
            .entry(a.id.clone())
            .or_default()
            .push((run, cancel.clone()));
        let (a, send) = (a.clone(), send.clone());
        std::thread::spawn(move || {
            let event = |kind, data| {
                send(Report::Event {
                    automation: a.id.clone(),
                    kind,
                    data,
                })
            };
            let result = actions(&a, &fire, &folder, &cancel, &send);
            let ok = result.is_ok();
            match result {
                Ok(()) => event(
                    "automation-finished",
                    json!({ "name": a.name, "event": fire.event }),
                ),
                Err(e) if e == "cancelled" => {
                    event("automation-cancelled", json!({ "name": a.name }))
                }
                Err(e) => event("automation-failed", json!({ "name": a.name, "error": e })),
            }
            send(Report::Done {
                automation: a.id.clone(),
                run,
                ok,
            });
        });
    }

    /// Cancels the runs of an automation, also those that wait.
    pub fn cancel(&mut self, id: &str) {
        self.waiting.remove(id);
        for (_, c) in self.active.get(id).into_iter().flatten() {
            c.store(true, Ordering::Relaxed);
        }
    }

    /// A run ended; returns the one that waited for it.
    pub fn done(&mut self, id: &str, run: u64) -> Option<(Automation, Fire)> {
        if let Some(list) = self.active.get_mut(id) {
            list.retain(|(r, _)| *r != run);
            if list.is_empty() {
                self.active.remove(id);
            }
        }
        let next = self.waiting.get_mut(id)?.pop_front();
        self.waiting.retain(|_, q| !q.is_empty());
        next
    }
}

/// Runs the actions in order; the first failure ends the run.
fn actions(
    a: &Automation,
    fire: &Fire,
    folder: &std::path::Path,
    cancel: &AtomicBool,
    send: &Send,
) -> Result<(), String> {
    let event = |kind, data| {
        send(Report::Event {
            automation: a.id.clone(),
            kind,
            data,
        })
    };
    for action in a.when.iter().flat_map(|w| &w.actions) {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        match action {
            Action::RunFile {
                file, timeout_s, ..
            } => {
                let env = [
                    ("TUXHUB_SYSTEMS_EVENT", fire.event.clone()),
                    (
                        "TUXHUB_SYSTEMS_PROGRAM",
                        fire.program.clone().unwrap_or_default(),
                    ),
                    (
                        "TUXHUB_SYSTEMS_PID",
                        fire.pid.map(|p| p.to_string()).unwrap_or_default(),
                    ),
                ];
                let o = act::run_file(
                    &folder.join(file),
                    &env,
                    Duration::from_secs((*timeout_s).into()),
                    cancel,
                )?;
                event(
                    "script",
                    json!({ "file": file, "code": o.code, "stopped": o.stopped, "output": o.output }),
                );
                match (o.stopped, o.code) {
                    (Some(s), _) => return Err(s.into()),
                    (None, Some(0)) => {}
                    (None, code) => {
                        return Err(format!(
                            "{file} ended with {}",
                            code.map_or("a signal".into(), |c| format!("code {c}"))
                        ));
                    }
                }
            }
            Action::Notify { title, text } => {
                notify_rust::Notification::new()
                    .appname("Systems")
                    .summary(title)
                    .body(text)
                    .icon(crate::integration::APP_ID)
                    .show()
                    .map_err(|e| format!("no notification: {e}"))?;
            }
            Action::StartProgram { program } | Action::StopProgram { program } => {
                let (reply, answer) = std::sync::mpsc::channel();
                send(Report::Program {
                    start: matches!(action, Action::StartProgram { .. }),
                    id: program.clone(),
                    reply,
                });
                answer.recv().map_err(|_| "cancelled")??;
            }
            Action::Wait { seconds } => {
                let end = Instant::now() + Duration::from_secs((*seconds).into());
                while Instant::now() < end && !cancel.load(Ordering::Relaxed) {
                    std::thread::sleep(
                        Duration::from_millis(100)
                            .min(end.saturating_duration_since(Instant::now())),
                    );
                }
            }
            Action::Log { text } => {
                event("automation-log", json!({ "name": a.name, "text": text }))
            }
            Action::FanProfile { name } => {
                crate::fans::call(&json!({ "command": "fans.profile", "name": name })).map_err(
                    |e| match e {
                        crate::fans::Unreachable::Missing => {
                            "fan control is not set up".to_string()
                        }
                        crate::fans::Unreachable::Refused(m) => m,
                    },
                )?;
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        Err("cancelled".into())
    } else {
        Ok(())
    }
}
