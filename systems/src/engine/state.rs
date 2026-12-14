//! What the "While … keep …" automations ask for right now. Conflicts: for
//! network and limits the strictest wins, for priority, cores and power
//! profile the automation higher in the list; both get a conflict badge.

use super::model::{Automation, Keep, NetMode, Priority, Profile};
use super::{World, holds};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Limits {
    pub ram: Option<u64>,
    /// Percent of the whole processor.
    pub cpu: Option<u32>,
    pub cores: Option<Vec<u16>>,
    pub priority: Option<Priority>,
    pub net: Option<NetMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Hold {
    Awake,
    DoNotDisturb,
    Profile(Profile),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Desired {
    pub limits: BTreeMap<String, Limits>,
    pub holds: BTreeSet<Hold>,
    pub tools: BTreeSet<String>,
    pub blocked: BTreeSet<String>,
    pub single: BTreeSet<String>,
    /// Minutes by program and whether they count per run.
    pub time: BTreeMap<(String, bool), u32>,
    pub capture: BTreeSet<String>,
    pub pinned: BTreeSet<String>,
    pub hosts: BTreeSet<String>,
    /// Fan profile to hold; the automation higher in the list wins.
    pub fan_profile: Option<String>,
    /// Automations whose conditions hold.
    pub active: BTreeSet<String>,
    pub conflicts: BTreeSet<String>,
}

pub fn resolve(list: &[Automation], w: &dyn World) -> Desired {
    let mut d = Desired::default();
    // Who set a value first, and which, to notice conflicts.
    let mut first: BTreeMap<(String, &str), (String, String)> = BTreeMap::new();
    for a in list.iter().filter(|a| a.enabled) {
        let Some(hold) = &a.hold else { continue };
        if !hold.conditions.iter().all(|c| holds(c, w)) {
            continue;
        }
        d.active.insert(a.id.clone());
        for k in &hold.keep {
            let kind = match k {
                Keep::RamLimit { .. } => "ram",
                Keep::CpuLimit { .. } => "cpu",
                Keep::CpuCores { .. } => "cores",
                Keep::Priority { .. } => "priority",
                Keep::Network { .. } => "net",
                Keep::TimeLimit { per_run: true, .. } => "time-run",
                Keep::TimeLimit { .. } => "time-day",
                Keep::PowerProfile { .. } => "profile",
                Keep::FanProfile { .. } => "fan-profile",
                _ => "",
            };
            let key = (k.program().unwrap_or_default().to_string(), kind);
            let text = format!("{k:?}");
            let is_first = !first.contains_key(&key);
            if !kind.is_empty() {
                let (by, other) = first
                    .entry(key)
                    .or_insert_with(|| (a.id.clone(), text.clone()));
                if *other != text {
                    d.conflicts.extend([by.clone(), a.id.clone()]);
                }
            }
            let mut limits =
                |p: &String, set: &dyn Fn(&mut Limits)| set(d.limits.entry(p.clone()).or_default());
            fn least<T: Ord + Copy>(old: &mut Option<T>, new: T) {
                *old = Some(old.map_or(new, |o| o.min(new)));
            }
            match k {
                Keep::RamLimit { program, bytes } => {
                    limits(program, &|l| least(&mut l.ram, *bytes))
                }
                Keep::CpuLimit { program, percent } => {
                    limits(program, &|l| least(&mut l.cpu, *percent))
                }
                Keep::Network { program, mode } => limits(program, &|l| least(&mut l.net, *mode)),
                Keep::CpuCores { program, cores } if is_first => {
                    limits(program, &|l| l.cores = Some(cores.clone()))
                }
                Keep::Priority { program, level } if is_first => {
                    limits(program, &|l| l.priority = Some(*level))
                }
                Keep::PowerProfile { profile } if is_first => {
                    _ = d.holds.insert(Hold::Profile(*profile))
                }
                Keep::CpuCores { .. } | Keep::Priority { .. } | Keep::PowerProfile { .. } => {}
                Keep::BlockStart { program } => _ = d.blocked.insert(program.clone()),
                Keep::SingleInstance { program } => _ = d.single.insert(program.clone()),
                Keep::TimeLimit {
                    program,
                    minutes,
                    per_run,
                } => {
                    let t = d
                        .time
                        .entry((program.clone(), *per_run))
                        .or_insert(*minutes);
                    *t = (*t).min(*minutes);
                }
                Keep::KeepAwake {} => _ = d.holds.insert(Hold::Awake),
                Keep::DoNotDisturb {} => _ = d.holds.insert(Hold::DoNotDisturb),
                Keep::Tool { tool } => _ = d.tools.insert(tool.clone()),
                Keep::CaptureOutput { program } => _ = d.capture.insert(program.clone()),
                Keep::Pin { program } => _ = d.pinned.insert(program.clone()),
                Keep::Ping { host } => _ = d.hosts.insert(host.clone()),
                Keep::FanProfile { name } => {
                    d.fan_profile.get_or_insert_with(|| name.clone());
                }
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::LocalTime;
    use serde_json::{Value, json};

    struct Fake(bool);
    impl World for Fake {
        fn now_ms(&self) -> i64 {
            0
        }
        fn local(&self) -> LocalTime {
            LocalTime::default()
        }
        fn running(&self, _: &str) -> bool {
            self.0
        }
        fn value(&self, _: &str, _: &str) -> Option<f64> {
            None
        }
    }

    fn keep(id: &str, conditions: Value, keep: Value) -> Automation {
        Automation::parse(&json!({ "id": id, "name": id, "enabled": true, "while": { "conditions": conditions, "keep": keep } })).unwrap()
    }

    #[test]
    fn states_hold_only_while_their_conditions_do() {
        let a = [keep(
            "a",
            json!([{ "type": "program_running", "program": "g" }]),
            json!([{ "type": "keep_awake" }, { "type": "block_start", "program": "x" }]),
        )];
        assert_eq!(resolve(&a, &Fake(false)), Desired::default());
        let d = resolve(&a, &Fake(true));
        assert!(
            d.holds.contains(&Hold::Awake) && d.blocked.contains("x") && d.active.contains("a")
        );
    }

    /// Edge case 17.
    #[test]
    fn the_strictest_limit_and_the_first_priority_win_with_a_badge() {
        let l = [
            keep(
                "a",
                json!([]),
                json!([{ "type": "network", "program": "g", "mode": "lan" }, { "type": "ram_limit", "program": "g", "bytes": 2_000_000_000u64 }, { "type": "priority", "program": "g", "level": "low" }]),
            ),
            keep(
                "b",
                json!([]),
                json!([{ "type": "network", "program": "g", "mode": "block" }, { "type": "ram_limit", "program": "g", "bytes": 1_000_000_000u64 }]),
            ),
            keep(
                "c",
                json!([]),
                json!([{ "type": "priority", "program": "g", "level": "high" }]),
            ),
            keep(
                "d",
                json!([]),
                json!([{ "type": "priority", "program": "other", "level": "high" }]),
            ),
        ];
        let d = resolve(&l, &Fake(true));
        let g = &d.limits["g"];
        assert_eq!(
            (g.net, g.ram, g.priority),
            (
                Some(NetMode::Block),
                Some(1_000_000_000),
                Some(Priority::Low)
            )
        );
        assert_eq!(d.conflicts, ["a", "b", "c"].map(String::from).into());
    }

    /// A limit per day and one per run count different things.
    #[test]
    fn daily_and_per_run_time_limits_both_hold() {
        let k =
            |m, r| json!([{ "type": "time_limit", "program": "g", "minutes": m, "per_run": r }]);
        let l = [
            keep("a", json!([]), k(120, false)),
            keep("b", json!([]), k(30, true)),
            keep("c", json!([]), k(60, false)),
        ];
        let d = resolve(&l, &Fake(true));
        assert_eq!(
            d.time,
            BTreeMap::from([
                (("g".to_string(), false), 60),
                (("g".to_string(), true), 30)
            ])
        );
        assert_eq!(d.conflicts, ["a", "c"].map(String::from).into());
    }

    #[test]
    fn states_are_checked_strictly() {
        for bad in [
            json!([]),
            json!([{ "type": "ram_limit", "program": "g", "bytes": 1 }]),
            json!([{ "type": "cpu_limit", "program": "g", "percent": 0 }]),
            json!([{ "type": "ping", "host": "-c 9 x" }]),
            json!([{ "type": "priority", "program": "g", "level": "realtime" }]),
            json!([{ "type": "nope" }]),
        ] {
            let e = Automation::parse(
                &json!({ "id": "a", "name": "a", "enabled": true, "while": { "keep": bad } }),
            )
            .unwrap_err();
            assert_eq!(e.field.as_deref(), Some("keep"));
        }
        assert!(Automation::parse(&json!({ "id": "a", "name": "a", "enabled": true })).is_err());
        assert!(
            super::super::model::valid_host("router.home")
                && super::super::model::valid_host("::1")
        );
    }

    #[test]
    fn a_fan_profile_is_held_while_a_game_runs_first_one_wins() {
        let l = [
            keep(
                "game",
                json!([{ "type": "program_running", "program": "g" }]),
                json!([{ "type": "fan_profile", "name": "game" }]),
            ),
            keep(
                "loud",
                json!([]),
                json!([{ "type": "fan_profile", "name": "full" }]),
            ),
        ];
        assert_eq!(resolve(&l[..1], &Fake(false)).fan_profile, None);
        let d = resolve(&l, &Fake(true));
        assert_eq!(d.fan_profile.as_deref(), Some("game"));
        assert!(d.conflicts.contains("game") && d.conflicts.contains("loud"));
        assert!(Automation::parse(&json!({ "id": "x", "name": "x", "enabled": true, "while": { "keep": [{ "type": "fan_profile", "name": "a b" }] } })).is_err());
        assert!(Automation::parse(&json!({ "id": "y", "name": "y", "enabled": true, "when": { "triggers": [{ "type": "login" }], "actions": [{ "type": "fan_profile", "name": "quiet" }] } })).is_ok());
    }
}
