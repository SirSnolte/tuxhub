//! Decides which automations fire. Pure logic: the service passes in what
//! is the case (`World`), so every rule can be tested without a clock.

pub mod model;
pub mod state;

use model::{Automation, Condition, ProgramEvent, Trigger, minutes};
use std::collections::{HashMap, VecDeque};

/// More runs per minute than this stop an automation (edge case 16).
const MAX_RUNS_PER_MINUTE: usize = 10;

/// Local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalTime {
    /// 0 is Sunday.
    pub weekday: u8,
    /// Minutes after midnight.
    pub minute: u32,
    /// Changes every day.
    pub day: i32,
}

/// What is the case right now.
pub trait World {
    fn now_ms(&self) -> i64;
    fn local(&self) -> LocalTime;
    fn running(&self, program: &str) -> bool;
    fn value(&self, subject: &str, metric: &str) -> Option<f64>;
    fn online(&self) -> bool {
        true
    }
    fn on_battery(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Program {
        program: String,
        event: ProgramEvent,
        pid: Option<u32>,
    },
    Network(bool),
    /// A program connected to a new address.
    Connection {
        program: String,
        remote: String,
    },
    Login,
}

/// An automation that starts, and why (for the script's environment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fire {
    pub automation: String,
    pub event: String,
    pub program: Option<String>,
    pub pid: Option<u32>,
}

pub fn event_name(e: ProgramEvent) -> &'static str {
    match e {
        ProgramEvent::BeforeStart => "before_start",
        ProgramEvent::Started => "started",
        ProgramEvent::Exited => "exited",
        ProgramEvent::Crashed => "crashed",
    }
}

fn within(v: Option<f64>, above: Option<f64>, below: Option<f64>) -> bool {
    v.is_some_and(|v| above.is_none_or(|a| v > a) && below.is_none_or(|b| v < b))
}

pub fn holds(c: &Condition, w: &dyn World) -> bool {
    match c {
        Condition::ProgramRunning { program } => w.running(program),
        Condition::Time { from, to } => {
            let (Some(from), Some(to)) = (minutes(from), minutes(to)) else {
                return false;
            };
            let now = w.local().minute;
            if from < to {
                (from..to).contains(&now)
            } else {
                now >= from || now < to
            }
        }
        Condition::Weekday { days } => days.contains(&w.local().weekday),
        Condition::Value {
            subject,
            metric,
            above,
            below,
        } => within(w.value(subject, metric), *above, *below),
        Condition::Battery {} => w.on_battery(),
        Condition::Online {} => w.online(),
        Condition::Any { of } => of.iter().any(|c| holds(c, w)),
        Condition::Not { of } => !of.iter().any(|c| holds(c, w)),
    }
}

#[derive(Default)]
pub struct Engine {
    /// Since when a threshold holds, and whether it fired for that time.
    thresholds: HashMap<(String, usize), (i64, bool)>,
    last: Option<LocalTime>,
    recent: HashMap<String, VecDeque<i64>>,
    stopped: std::collections::HashSet<String>,
}

impl Engine {
    /// Forgets the state of an automation that was changed or removed.
    pub fn reset(&mut self, id: &str) {
        self.thresholds.retain(|(a, _), _| a != id);
        self.recent.remove(id);
        self.stopped.remove(id);
    }

    /// Whether the loop protection stopped an automation.
    pub fn is_stopped(&self, id: &str) -> bool {
        self.stopped.contains(id)
    }

    /// The automations that fire for `events` and the passing of time.
    pub fn tick(&mut self, list: &[Automation], events: &[Event], w: &dyn World) -> Vec<Fire> {
        let (now, local) = (w.now_ms(), w.local());
        let last = self.last.replace(local);
        let mut out = Vec::new();
        for a in list.iter().filter(|a| a.enabled) {
            let Some(when) = &a.when else { continue };
            let mut fires = Vec::new();
            let fire = |event: &str| Fire {
                automation: a.id.clone(),
                event: event.into(),
                program: None,
                pid: None,
            };
            for (i, t) in when.triggers.iter().enumerate() {
                match t {
                    Trigger::Program { program, event } => {
                        for e in events {
                            if let Event::Program {
                                program: p,
                                event: ev,
                                pid,
                            } = e
                                && p == program
                                && ev == event
                            {
                                let name = event_name(*ev);
                                fires.push(Fire {
                                    program: Some(p.clone()),
                                    pid: *pid,
                                    ..fire(name)
                                });
                            }
                        }
                    }
                    Trigger::Network { connected }
                        if events.contains(&Event::Network(*connected)) =>
                    {
                        fires.push(fire(if *connected { "online" } else { "offline" }));
                    }
                    Trigger::Connection { program } => {
                        // Several at once are one message.
                        if events.iter().any(
                            |e| matches!(e, Event::Connection { program: p, .. } if p == program),
                        ) {
                            fires.push(Fire {
                                program: Some(program.clone()),
                                ..fire("connection")
                            });
                        }
                    }
                    Trigger::Login {} if events.contains(&Event::Login) => {
                        fires.push(fire("login"))
                    }
                    Trigger::Schedule { time, days } => {
                        // Fires when the minute begins. A time passed during
                        // sleep or skipped by a clock change is not made up.
                        let began = last.is_some_and(|l| l != local);
                        let day = days.is_empty() || days.contains(&local.weekday);
                        if began && day && minutes(time) == Some(local.minute) {
                            fires.push(fire("schedule"));
                        }
                    }
                    Trigger::Threshold {
                        subject,
                        metric,
                        above,
                        below,
                        for_s,
                    } => {
                        let key = (a.id.clone(), i);
                        if !within(w.value(subject, metric), *above, *below) {
                            self.thresholds.remove(&key);
                            continue;
                        }
                        let state = self.thresholds.entry(key).or_insert((now, false));
                        if !state.1 && now - state.0 >= i64::from(*for_s) * 1000 {
                            state.1 = true;
                            fires.push(fire("threshold"));
                        }
                    }
                    Trigger::Network { .. } | Trigger::Login {} | Trigger::Manual {} => {}
                }
            }
            if !fires.is_empty() && when.conditions.iter().all(|c| holds(c, w)) {
                out.extend(fires);
            }
        }
        out
    }

    /// Counts a run. False when the automation ran too often and is (or
    /// was already) stopped.
    pub fn allow(&mut self, id: &str, now_ms: i64) -> bool {
        if self.is_stopped(id) {
            return false;
        }
        let runs = self.recent.entry(id.to_string()).or_default();
        while runs.front().is_some_and(|t| now_ms - t >= 60_000) {
            runs.pop_front();
        }
        if runs.len() >= MAX_RUNS_PER_MINUTE {
            self.stopped.insert(id.to_string());
            return false;
        }
        runs.push_back(now_ms);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[derive(Default)]
    struct Fake {
        now: i64,
        local: LocalTime,
        running: Vec<&'static str>,
        cpu: Option<f64>,
    }

    impl World for Fake {
        fn now_ms(&self) -> i64 {
            self.now
        }
        fn local(&self) -> LocalTime {
            self.local
        }
        fn running(&self, p: &str) -> bool {
            self.running.contains(&p)
        }
        fn value(&self, s: &str, m: &str) -> Option<f64> {
            (s == "cpu" && m == "usage").then_some(self.cpu).flatten()
        }
    }

    fn automation(triggers: Value, conditions: Value) -> Automation {
        Automation::parse(&json!({
            "id": "a", "name": "A", "enabled": true,
            "when": { "triggers": triggers, "conditions": conditions, "actions": [{ "type": "log", "text": "x" }] },
        }))
        .unwrap()
    }

    fn at(day: i32, minute: u32) -> LocalTime {
        LocalTime {
            weekday: 1,
            minute,
            day,
        }
    }

    #[test]
    fn unknown_types_and_bad_values_name_their_part() {
        let base = json!({ "id": "a", "name": "A", "enabled": true, "when": {
            "triggers": [{ "type": "manual" }], "actions": [{ "type": "log", "text": "x" }] } });
        assert!(Automation::parse(&base).is_ok());
        for (part, value) in [
            ("triggers", json!([{ "type": "nope" }])),
            ("triggers", json!([{ "type": "manual", "extra": 1 }])),
            ("triggers", json!([])),
            ("triggers", json!([{ "type": "schedule", "time": "24:00" }])),
            (
                "triggers",
                json!([{ "type": "threshold", "subject": "cpu", "metric": "usage" }]),
            ),
            ("conditions", json!([{ "type": "weekday", "days": [7] }])),
            ("conditions", json!([{ "type": "any", "of": [] }])),
            ("actions", json!([{ "type": "shell", "command": "rm" }])),
            (
                "actions",
                json!([{ "type": "run_file", "file": "../evil.sh" }]),
            ),
        ] {
            let mut v = base.clone();
            v["when"][part] = value.clone();
            assert_eq!(
                Automation::parse(&v).unwrap_err().field.as_deref(),
                Some(part),
                "{value}"
            );
        }
    }

    #[test]
    fn program_events_fire_only_their_automation_and_conditions_hold_it_back() {
        let a = automation(
            json!([{ "type": "program", "program": "steam", "event": "started" }]),
            json!([{ "type": "not", "of": [{ "type": "program_running", "program": "obs" }] }]),
        );
        let started = |p: &str| Event::Program {
            program: p.into(),
            event: ProgramEvent::Started,
            pid: Some(7),
        };
        let mut e = Engine::default();
        let mut w = Fake::default();
        assert!(
            e.tick(std::slice::from_ref(&a), &[started("other")], &w)
                .is_empty()
        );
        let fires = e.tick(std::slice::from_ref(&a), &[started("steam")], &w);
        assert_eq!(
            (fires.len(), fires[0].pid, fires[0].event.as_str()),
            (1, Some(7), "started")
        );
        w.running = vec!["obs"];
        assert!(
            e.tick(std::slice::from_ref(&a), &[started("steam")], &w)
                .is_empty()
        );
        let off = Automation {
            enabled: false,
            ..a
        };
        w.running.clear();
        assert!(e.tick(&[off], &[started("steam")], &w).is_empty());
    }

    /// Edge case 18: local time, once per day, missed times are not made up.
    #[test]
    fn schedules_fire_once_and_are_not_made_up() {
        let a = [automation(
            json!([{ "type": "schedule", "time": "08:00", "days": [1] }]),
            json!([]),
        )];
        let mut e = Engine::default();
        let mut w = Fake {
            local: at(1, 480),
            ..Fake::default()
        };
        assert!(e.tick(&a, &[], &w).is_empty(), "started within the minute");
        w.local = at(2, 479);
        assert!(e.tick(&a, &[], &w).is_empty());
        w.local = at(2, 480);
        assert_eq!(e.tick(&a, &[], &w).len(), 1);
        assert!(e.tick(&a, &[], &w).is_empty(), "same minute");
        w.local = at(3, 470);
        e.tick(&a, &[], &w);
        w.local = at(3, 600);
        assert!(e.tick(&a, &[], &w).is_empty(), "slept through it");
        w.local = LocalTime {
            weekday: 2,
            ..at(4, 480)
        };
        assert!(e.tick(&a, &[], &w).is_empty(), "other weekday");
    }

    #[test]
    fn thresholds_need_their_duration_and_fire_once_per_crossing() {
        let a = [automation(
            json!([{ "type": "threshold", "subject": "cpu", "metric": "usage", "above": 90.0, "for_s": 10 }]),
            json!([]),
        )];
        let mut e = Engine::default();
        let mut step = |now, cpu| {
            e.tick(
                &a,
                &[],
                &Fake {
                    now,
                    cpu,
                    ..Fake::default()
                },
            )
            .len()
        };
        assert_eq!(step(0, Some(95.0)), 0);
        assert_eq!(step(5_000, Some(50.0)), 0);
        assert_eq!(step(6_000, Some(95.0)), 0);
        assert_eq!(step(15_000, Some(95.0)), 0);
        assert_eq!(step(16_000, Some(95.0)), 1);
        assert_eq!(step(30_000, Some(95.0)), 0);
        // A missing value is no value, not 0.
        assert_eq!(step(31_000, None), 0);
        assert_eq!(step(32_000, Some(95.0)), 0);
        assert_eq!(step(42_000, Some(95.0)), 1);
    }

    #[test]
    fn time_windows_may_cross_midnight() {
        let c = Condition::Time {
            from: "22:00".into(),
            to: "06:00".into(),
        };
        let ok = |m| {
            holds(
                &c,
                &Fake {
                    local: at(1, m),
                    ..Fake::default()
                },
            )
        };
        assert!(ok(22 * 60) && ok(23 * 60) && ok(0) && ok(359));
        assert!(!ok(360) && !ok(12 * 60));
    }

    /// Edge case 16.
    #[test]
    fn loops_are_stopped_until_the_automation_changes() {
        let mut e = Engine::default();
        assert!((0..10).all(|i| e.allow("a", i * 100)));
        assert!(!e.allow("a", 2_000));
        assert!(e.is_stopped("a") && !e.allow("a", 100_000));
        assert!(e.allow("b", 2_000));
        e.reset("a");
        assert!(e.allow("a", 100_000));
    }
}
