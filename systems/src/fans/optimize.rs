//! "Optimize automatically" (spec §8.6): measures how loud and how warm the
//! PC gets at a few fan levels under idle, processor, graphics and combined
//! load, computes the quietest curves that keep the chosen limits, checks
//! them under load and offers them as a new profile.
//!
//! The state machine knows the PC only through `Lab`: in the service of the
//! user that is the fan service, the load programs and the microphone; in
//! tests a simulated PC.
//!
//! Simplification against the spec: all fans of a test step run at the same
//! level instead of every group on its own, and each curve follows the
//! sensor its fans are for (processor fans the processor, pumps the water or
//! the processor, the other fans the highest of processor and graphics
//! card). That keeps the test at about 20 minutes.

use super::config::{Config, Control, Curve, CurveKind, Profile, Source, Tuning};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    Quiet,
    Balanced,
    Cool,
}

impl Goal {
    /// °C kept below the chosen maximum.
    fn margin(self) -> f64 {
        match self {
            Goal::Quiet => 3.0,
            Goal::Balanced => 5.0,
            Goal::Cool => 10.0,
        }
    }

    fn hysteresis(self) -> f64 {
        match self {
            Goal::Quiet => 4.0,
            Goal::Balanced => 3.0,
            Goal::Cool => 2.0,
        }
    }
}

/// What the user chose in the dialog.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub goal: Goal,
    /// Highest temperatures under load: processor, graphics card, water.
    pub cpu_max: f64,
    pub gpu_max: f64,
    #[serde(default = "water_max")]
    pub water_max: f64,
    #[serde(default)]
    pub mic: bool,
    /// Measure the characteristic of fans that have none yet.
    #[serde(default = "yes")]
    pub calibrate: bool,
}

fn water_max() -> f64 {
    40.0
}

fn yes() -> bool {
    true
}

impl Request {
    pub fn validate(&self) -> Result<(), String> {
        let ok = |v: f64, lo, hi| v.is_finite() && (lo..=hi).contains(&v);
        if !ok(self.cpu_max, 50.0, 95.0)
            || !ok(self.gpu_max, 50.0, 100.0)
            || !ok(self.water_max, 30.0, 50.0)
        {
            return Err("limits out of range".into());
        }
        Ok(())
    }
}

/// The PC as the optimizer sees it.
pub trait Lab {
    fn now(&self) -> f64;
    /// °C of `cpu`, `gpu` and (if there is a sensor) `water`.
    fn temps(&mut self) -> BTreeMap<&'static str, f64>;
    /// Holds every fan at its level, until the next call or a few seconds.
    fn hold(&mut self, levels: &BTreeMap<String, u8>) -> Result<(), String>;
    /// Ends all holds: the configuration runs again.
    fn release(&mut self);
    fn load(&mut self, cpu: bool, gpu: bool);
    /// Loudness now in dB, if a microphone is used.
    fn noise(&mut self) -> Option<f64>;
    /// Runs a configuration for the check (the old one comes back later).
    fn try_config(&mut self, config: &Config) -> Result<(), String>;
    fn calibrate(&mut self, fans: &[String]) -> Result<(), String>;
    fn calibrating(&mut self) -> bool;
}

/// A fan the optimizer may set: its ID and what it is.
#[derive(Debug, Clone)]
pub struct Unit {
    pub fans: Vec<String>,
    /// `fan:<id>` or `group:<id>`.
    pub key: String,
    pub role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Cpu,
    Case,
    Pump,
}

/// The fans the optimizer works with: groups, then fans on their own.
/// `labels`: header names from the driver; a "Pump" or "CPU" header counts
/// as such until the user sets it otherwise.
pub fn units(
    config: &Config,
    controllable: &[String],
    labels: &BTreeMap<String, String>,
) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::new();
    let role = |ids: &[String]| {
        let hints: Vec<(bool, bool)> = ids
            .iter()
            .map(|i| {
                super::base::engine::hints(
                    config.fans.get(i),
                    labels.get(i).map_or("", String::as_str),
                )
            })
            .collect();
        if hints.iter().any(|h| h.0) {
            Role::Pump
        } else if hints.iter().any(|h| h.1) {
            Role::Cpu
        } else {
            Role::Case
        }
    };
    for g in &config.groups {
        let fans: Vec<String> = controllable
            .iter()
            .filter(|f| config.fans.get(*f).and_then(|e| e.group.as_ref()) == Some(&g.id))
            .cloned()
            .collect();
        if !fans.is_empty() {
            out.push(Unit {
                role: role(&fans),
                key: super::config::group_key(&g.id),
                fans,
            });
        }
    }
    for f in controllable {
        if config.fans.get(f).is_none_or(|e| e.group.is_none()) {
            out.push(Unit {
                role: role(std::slice::from_ref(f)),
                key: f.clone(),
                fans: vec![f.clone()],
            });
        }
    }
    out
}

/// Levels tested in each scenario.
pub const LEVELS: [u8; 3] = [30, 60, 100];
pub const QUIET: f64 = 10.0;
/// Seconds per scenario (idle, processor, graphics, both) and for checks.
pub const SCENARIOS: [(&str, bool, bool, f64); 4] = [
    ("idle", false, false, 120.0),
    ("cpu", true, false, 240.0),
    ("gpu", false, true, 240.0),
    ("both", true, true, 240.0),
];
pub const CHECK: f64 = 180.0;
/// Measuring starts again this many °C below the emergency limits.
pub const STOP_MARGIN: f64 = 5.0;
/// Seconds full speed gets to cool down before "too hot" stops the test.
pub const HOT_GRACE: f64 = 60.0;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Sample {
    pub temps: BTreeMap<String, f64>,
    pub noise: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    Quiet,
    Calibrate,
    Before,
    Scenario { name: &'static str, level: u8 },
    Check { round: u8 },
    Done,
    Aborted { why: String },
}

/// Result shown before "Apply": old and new behaviour under load.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub before: Sample,
    pub after: Sample,
    pub quiet: Option<f64>,
    pub config: Config,
    pub profile: String,
}

pub struct Optimizer {
    pub request: Request,
    units: Vec<Unit>,
    original: Config,
    pub phase: Phase,
    started: f64,
    phase_start: f64,
    /// Readings of the current step: temps and noise.
    window: Vec<(f64, BTreeMap<&'static str, f64>, Option<f64>)>,
    quiet: Option<f64>,
    before: Sample,
    /// Scenario → level → steady temps.
    measured: BTreeMap<&'static str, BTreeMap<u8, Sample>>,
    candidate: Option<Config>,
    lift: u8,
    pub outcome: Option<Outcome>,
    limits: super::config::Safety,
    to_calibrate: Vec<String>,
    /// The current level came after one that was too hot: it gets time to
    /// cool down before it can count as too hot itself.
    cooling: bool,
}

/// Mean of the readings of the last `seconds`.
fn steady(
    window: &[(f64, BTreeMap<&'static str, f64>, Option<f64>)],
    now: f64,
    seconds: f64,
) -> Sample {
    let recent: Vec<_> = window
        .iter()
        .filter(|(t, _, _)| now - t <= seconds)
        .collect();
    let mut sums: BTreeMap<&str, (f64, usize)> = BTreeMap::new();
    for (_, temps, _) in &recent {
        for (k, v) in temps {
            let e = sums.entry(k).or_default();
            e.0 += v;
            e.1 += 1;
        }
    }
    let noise: Vec<f64> = recent.iter().filter_map(|(_, _, n)| *n).collect();
    Sample {
        temps: sums
            .into_iter()
            .map(|(k, (s, n))| (k.to_string(), s / n as f64))
            .collect(),
        noise: (!noise.is_empty()).then(|| noise.iter().sum::<f64>() / noise.len() as f64),
    }
}

/// The highest reading of a role in the window (for the checks).
fn peak(window: &[(f64, BTreeMap<&'static str, f64>, Option<f64>)], role: &str) -> Option<f64> {
    window
        .iter()
        .filter_map(|(_, t, _)| t.get(role).copied())
        .reduce(f64::max)
}

impl Optimizer {
    /// `controllable`: fans that can be set; `uncalibrated`: those without
    /// a characteristic.
    pub fn new(
        request: Request,
        config: &Config,
        controllable: &[String],
        labels: &BTreeMap<String, String>,
        uncalibrated: Vec<String>,
        now: f64,
    ) -> Result<Self, String> {
        request.validate()?;
        let units = units(config, controllable, labels);
        if units.is_empty() {
            return Err("no fan can be set".into());
        }
        Ok(Self {
            units,
            original: config.clone(),
            phase: Phase::Quiet,
            started: now,
            phase_start: now,
            window: Vec::new(),
            quiet: None,
            before: Sample::default(),
            measured: BTreeMap::new(),
            candidate: None,
            lift: 0,
            outcome: None,
            limits: config.safety.clamped(),
            cooling: false,
            to_calibrate: if request.calibrate {
                uncalibrated
            } else {
                Vec::new()
            },
            request,
        })
    }

    fn levels(&self, level: u8) -> BTreeMap<String, u8> {
        let floor = self.limits.pump_floor;
        self.units
            .iter()
            .flat_map(|u| {
                let l = if u.role == Role::Pump {
                    level.max(floor)
                } else {
                    level
                };
                u.fans.iter().map(move |f| (f.clone(), l))
            })
            .collect()
    }

    fn enter(&mut self, lab: &mut dyn Lab, phase: Phase) {
        self.phase_start = lab.now();
        self.window.clear();
        match &phase {
            Phase::Quiet => {
                lab.load(false, false);
                let _ = lab.hold(&self.levels(LEVELS[0]));
            }
            Phase::Calibrate => {
                lab.release();
                let _ = lab.calibrate(&self.to_calibrate);
            }
            Phase::Before => {
                lab.release();
                lab.load(true, true);
            }
            Phase::Scenario { name, level } => {
                let (_, cpu, gpu, _) = SCENARIOS
                    .iter()
                    .find(|s| s.0 == *name)
                    .copied()
                    .expect("known");
                lab.load(cpu, gpu);
                let _ = lab.hold(&self.levels(*level));
            }
            Phase::Check { .. } => {
                lab.release();
                if let Some(c) = &self.candidate {
                    let _ = lab.try_config(c);
                }
                lab.load(true, true);
            }
            Phase::Done | Phase::Aborted { .. } => {
                lab.load(false, false);
                lab.release();
                let _ = lab.try_config(&self.original);
            }
        }
        self.phase = phase;
    }

    /// Stops at once: the old curves apply again, no new profile (edge 25).
    pub fn abort(&mut self, lab: &mut dyn Lab, why: &str) {
        self.outcome = None;
        self.enter(
            lab,
            Phase::Aborted {
                why: why.to_string(),
            },
        );
    }

    /// Too close to an emergency limit: stop.
    fn too_hot(&self, temps: &BTreeMap<&'static str, f64>) -> bool {
        let l = &self.limits;
        [("cpu", l.cpu), ("gpu", l.gpu), ("water", l.water)]
            .iter()
            .any(|(r, limit)| temps.get(r).is_some_and(|t| *t >= limit - STOP_MARGIN))
    }

    /// Progress 0–100 for the bar.
    pub fn progress(&self, now: f64) -> u8 {
        let total = QUIET
            + CHECK * 3.0
            + SCENARIOS.iter().map(|s| s.3).sum::<f64>()
            + self.to_calibrate.len() as f64 * 80.0;
        ((now - self.started) / total * 100.0).clamp(0.0, 99.0) as u8
    }

    pub fn running(&self) -> bool {
        !matches!(self.phase, Phase::Done | Phase::Aborted { .. })
    }

    pub fn step(&mut self, lab: &mut dyn Lab) {
        if !self.running() {
            return;
        }
        let now = lab.now();
        let temps = lab.temps();
        // At full speed the fans get a minute to bring the heat of the
        // lower levels down; the emergency of the fan service still applies.
        let settling = matches!(self.phase, Phase::Scenario { level, .. } if level == 100 || self.cooling)
            && now - self.phase_start < HOT_GRACE;
        if self.too_hot(&temps) && !settling {
            match self.phase.clone() {
                // Too hot at this level: it is not enough. Keep the hot
                // reading, so the curve gets more, and go on one level up.
                Phase::Scenario { name, level } if level < 100 => {
                    let sample = Sample {
                        temps: temps.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
                        noise: None,
                    };
                    self.measured.entry(name).or_default().insert(level, sample);
                    self.advance(lab, name, level);
                    self.cooling = true;
                }
                // The new curves are too weak: steeper, as when they pass
                // the chosen limit (at most twice).
                Phase::Check { round } if round < 2 => {
                    self.lift += 15;
                    self.candidate = Some(self.compute());
                    self.enter(lab, Phase::Check { round: round + 1 });
                }
                _ => self.abort(lab, "too_hot"),
            }
            return;
        }
        let noise = if self.request.mic { lab.noise() } else { None };
        self.window.push((now, temps, noise));
        let elapsed = now - self.phase_start;
        // Holds run out after a few seconds unless renewed: if this
        // program stops, the curves take over again by themselves.
        match &self.phase {
            Phase::Quiet | Phase::Scenario { .. } => {
                let level = match &self.phase {
                    Phase::Scenario { level, .. } => *level,
                    _ => LEVELS[0],
                };
                let _ = lab.hold(&self.levels(level));
            }
            _ => {}
        }
        match self.phase.clone() {
            Phase::Quiet if elapsed >= QUIET => {
                self.quiet = steady(&self.window, now, QUIET).noise;
                let next = if self.to_calibrate.is_empty() {
                    Phase::Before
                } else {
                    Phase::Calibrate
                };
                self.enter(lab, next);
            }
            Phase::Calibrate if elapsed > 2.0 && !lab.calibrating() => {
                self.enter(lab, Phase::Before)
            }
            Phase::Before if elapsed >= CHECK => {
                self.before = steady(&self.window, now, 30.0);
                self.before.temps.extend(
                    ["cpu", "gpu", "water"]
                        .iter()
                        .filter_map(|r| Some((format!("{r}_peak"), peak(&self.window, r)?))),
                );
                self.enter(
                    lab,
                    Phase::Scenario {
                        name: SCENARIOS[0].0,
                        level: LEVELS[0],
                    },
                );
            }
            Phase::Scenario { name, level } => {
                let length = SCENARIOS
                    .iter()
                    .find(|s| s.0 == name)
                    .map_or(120.0, |s| s.3)
                    / LEVELS.len() as f64;
                if elapsed < length {
                    return;
                }
                let sample = steady(&self.window, now, (length / 3.0).max(10.0));
                self.measured.entry(name).or_default().insert(level, sample);
                self.advance(lab, name, level);
                self.cooling = false;
            }
            Phase::Check { round } if elapsed >= CHECK => {
                let over = [
                    ("cpu", self.request.cpu_max),
                    ("gpu", self.request.gpu_max),
                    ("water", self.request.water_max),
                ]
                .iter()
                .any(|(r, max)| peak(&self.window, r).is_some_and(|t| t > *max));
                if over && round < 2 {
                    // Steeper and once more (spec: at most twice).
                    self.lift += 15;
                    self.candidate = Some(self.compute());
                    self.enter(lab, Phase::Check { round: round + 1 });
                    return;
                }
                let mut after = steady(&self.window, now, 30.0);
                after.temps.extend(
                    ["cpu", "gpu", "water"]
                        .iter()
                        .filter_map(|r| Some((format!("{r}_peak"), peak(&self.window, r)?))),
                );
                let config = self
                    .candidate
                    .clone()
                    .unwrap_or_else(|| self.original.clone());
                self.outcome = Some(Outcome {
                    before: self.before.clone(),
                    after,
                    quiet: self.quiet,
                    profile: config.profile.clone(),
                    config,
                });
                self.enter(lab, Phase::Done);
            }
            _ => {}
        }
    }

    /// The next level of a scenario, the next scenario, or the curves.
    fn advance(&mut self, lab: &mut dyn Lab, name: &'static str, level: u8) {
        let li = LEVELS.iter().position(|l| *l == level).unwrap_or(0);
        let si = SCENARIOS.iter().position(|s| s.0 == name).unwrap_or(0);
        if li + 1 < LEVELS.len() {
            self.enter(
                lab,
                Phase::Scenario {
                    name,
                    level: LEVELS[li + 1],
                },
            );
        } else if si + 1 < SCENARIOS.len() {
            self.enter(
                lab,
                Phase::Scenario {
                    name: SCENARIOS[si + 1].0,
                    level: LEVELS[0],
                },
            );
        } else {
            self.candidate = Some(self.compute());
            self.enter(lab, Phase::Check { round: 0 });
        }
    }

    /// The level that keeps `role` at `target` under combined load,
    /// between the measured levels.
    fn needed(&self, role: &str, target: f64) -> u8 {
        let Some(both) = self.measured.get("both") else {
            return 100;
        };
        let points: Vec<(f64, f64)> = LEVELS
            .iter()
            .filter_map(|l| Some((f64::from(*l), *both.get(l)?.temps.get(role)?)))
            .collect();
        if points.is_empty() {
            return 100;
        }
        // Temperatures fall as the level rises.
        if points[0].1 <= target {
            return points[0].0 as u8;
        }
        for w in points.windows(2) {
            let ((l0, t0), (l1, t1)) = (w[0], w[1]);
            if t1 <= target {
                let f = if t0 > t1 {
                    (t0 - target) / (t0 - t1)
                } else {
                    1.0
                };
                return (l0 + f * (l1 - l0)).ceil() as u8;
            }
        }
        100
    }

    fn idle_temp(&self, role: &str) -> f64 {
        self.measured
            .get("idle")
            .and_then(|m| m.get(&LEVELS[0]))
            .and_then(|s| s.temps.get(role).copied())
            .unwrap_or(35.0)
    }

    /// One curve per role: quiet at idle, the needed level at the target,
    /// full speed a little above it.
    fn curve_for(&self, role: Role) -> Curve {
        let r = &self.request;
        let margin = r.goal.margin();
        let (sensor_role, max) = match role {
            Role::Cpu => ("cpu", r.cpu_max),
            Role::Pump
                if self
                    .measured
                    .get("both")
                    .is_some_and(|m| m.values().any(|s| s.temps.contains_key("water"))) =>
            {
                ("water", r.water_max)
            }
            Role::Pump => ("cpu", r.cpu_max),
            Role::Case => {
                // The fan level that keeps both processor and card below.
                let cpu = self.needed("cpu", r.cpu_max - margin);
                let gpu = self.needed("gpu", r.gpu_max - margin);
                if gpu > cpu {
                    ("gpu", r.gpu_max)
                } else {
                    ("cpu", r.cpu_max)
                }
            }
        };
        let target = max - margin;
        let need = self
            .needed(sensor_role, target)
            .saturating_add(self.lift)
            .min(100);
        let low = if role == Role::Pump {
            self.limits.pump_floor
        } else {
            LEVELS[0]
        };
        let early = if r.goal == Goal::Cool { 8.0 } else { 0.0 };
        let idle = (self.idle_temp(sensor_role) + 2.0 - early).clamp(20.0, target - 15.0);
        let mid = ((idle + target - early) / 2.0).max(idle + 1.0);
        let at = (target - early).max(mid + 1.0);
        let top = (max + 2.0).max(at + 1.0).min(125.0);
        let need = need.max(low);
        let points = vec![
            (idle.round(), low),
            (mid.round(), ((u16::from(low) + u16::from(need)) / 2) as u8),
            (at.round(), need),
            (top.round(), 100),
        ];
        let source = match role {
            Role::Case => Source::Max {
                max: vec!["@cpu".into(), "@gpu".into()],
            },
            _ => Source::One(format!("@{sensor_role}")),
        };
        Curve {
            id: format!(
                "optimized-{}",
                match role {
                    Role::Cpu => "cpu",
                    Role::Case => "case",
                    Role::Pump => "pump",
                }
            ),
            name: match role {
                Role::Cpu => "Optimized CPU",
                Role::Case => "Optimized case",
                Role::Pump => "Optimized pump",
            }
            .into(),
            kind: CurveKind::Graph {
                source,
                points,
                hysteresis: r.goal.hysteresis(),
                response: 1.0,
                smoothing: 2.0,
                hysteresis_down_only: true,
            },
        }
    }

    /// The new profile with its curves; sensors are filled in by `bind`.
    fn compute(&self) -> Config {
        let mut config = self.original.clone();
        let mut roles: Vec<Role> = self.units.iter().map(|u| u.role).collect();
        roles.sort();
        roles.dedup();
        config.curves.retain(|c| !c.id.starts_with("optimized-"));
        for role in roles {
            config.curves.push(self.curve_for(role));
        }
        let id = (1..)
            .map(|n| format!("optimized-{n}"))
            .find(|id| {
                !config.profiles.iter().any(|p| {
                    &p.id == id && !self.original.profiles.is_empty() && p.id != config.profile
                })
            })
            .unwrap_or_else(|| "optimized".into());
        config.profiles.retain(|p| p.id != id);
        let mut controls = BTreeMap::new();
        for u in &self.units {
            let curve = format!(
                "optimized-{}",
                match u.role {
                    Role::Cpu => "cpu",
                    Role::Case => "case",
                    Role::Pump => "pump",
                }
            );
            controls.insert(u.key.clone(), Control::Curve { curve });
        }
        let name = match self.request.goal {
            Goal::Quiet => "Optimized quiet",
            Goal::Balanced => "Optimized",
            Goal::Cool => "Optimized cool",
        };
        config.profiles.push(Profile {
            id: id.clone(),
            name: name.into(),
            controls,
            others: None,
        });
        config.profile = id;
        // Up quickly, down slowly (spec §8.6.4).
        for u in &self.units {
            let tune = |t: &mut Tuning| {
                t.up = t.up.max(15);
                t.down = t.down.min(3);
            };
            if let Some(g) = u.key.strip_prefix("group:") {
                if let Some(g) = config.groups.iter_mut().find(|x| x.id == g) {
                    tune(&mut g.tuning);
                }
            } else if let Some(e) = config.fans.get_mut(&u.key) {
                tune(&mut e.tuning);
            }
        }
        config
    }

    pub fn status(&self, now: f64) -> Value {
        json!({
            "phase": self.phase,
            "progress": if self.running() { self.progress(now) } else { 100 },
            "outcome": self.outcome,
        })
    }
}

/// Puts the real sensor IDs (`@cpu`, `@gpu`, `@water`) into the curves.
pub fn bind(config: &mut Config, roles: &BTreeMap<&str, String>) -> Result<(), String> {
    let fix = |id: &mut String| -> Result<(), String> {
        if let Some(role) = id.strip_prefix('@') {
            *id = roles
                .get(role)
                .cloned()
                .ok_or_else(|| format!("no {role} sensor"))?;
        }
        Ok(())
    };
    for c in &mut config.curves {
        if let CurveKind::Graph { source, .. } = &mut c.kind {
            match source {
                Source::One(id) => fix(id)?,
                Source::Max { max } => {
                    max.retain(|id| id.strip_prefix('@').is_none_or(|r| roles.contains_key(r)));
                    for id in max.iter_mut() {
                        fix(id)?;
                    }
                    if max.len() == 1 {
                        *source = Source::One(max[0].clone());
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::base::backend::FanBackend;
    use super::super::base::fake::test_dir;
    use super::super::base::rig::{CPU, FakeRig, GPU, SimFan};
    use super::super::base::root::{Request as RootRequest, Root};
    use super::super::config::Kind;
    use super::*;

    /// The simulated PC behind the fan service, at 4 ticks per second.
    struct SimLab {
        rig: FakeRig,
        root: Root<FakeRig>,
        t: f64,
        holds: BTreeMap<String, u8>,
        /// Every fan level (0–100) over the whole run, for loudness.
        levels: Vec<f64>,
    }

    impl SimLab {
        fn tick(&mut self) {
            self.t += 0.25;
            self.rig.advance(0.25);
            self.root.tick(self.t);
            let mean = self.rig.with(|s| {
                s.fans.iter().map(|f| f64::from(f.pwm) / 2.55).sum::<f64>() / s.fans.len() as f64
            });
            self.levels.push(mean);
        }

        fn roles(&self) -> BTreeMap<&'static str, String> {
            [("cpu", CPU.to_string()), ("gpu", GPU.to_string())].into()
        }
    }

    impl Lab for SimLab {
        fn now(&self) -> f64 {
            self.t
        }
        fn temps(&mut self) -> BTreeMap<&'static str, f64> {
            self.rig.with(|s| [("cpu", s.cpu), ("gpu", s.gpu)].into())
        }
        fn hold(&mut self, levels: &BTreeMap<String, u8>) -> Result<(), String> {
            self.holds = levels.clone();
            for (fan, p) in levels {
                self.root
                    .request(RootRequest::Hold {
                        fan: fan.clone(),
                        percent: *p,
                        seconds: 5,
                    })
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        fn release(&mut self) {
            let fans: Vec<String> = std::mem::take(&mut self.holds).into_keys().collect();
            let _ = self.root.request(RootRequest::Unhold { fans });
        }
        fn load(&mut self, cpu: bool, gpu: bool) {
            self.rig.with(|s| {
                s.cpu_load = if cpu { 1.0 } else { 0.05 };
                s.gpu_load = if gpu { 1.0 } else { 0.02 };
            });
        }
        fn noise(&mut self) -> Option<f64> {
            None
        }
        fn try_config(&mut self, config: &Config) -> Result<(), String> {
            let mut c = config.clone();
            bind(&mut c, &self.roles())?;
            self.root
                .request(RootRequest::Apply {
                    config: serde_json::to_value(&c).unwrap(),
                })
                .map(|_| ())
        }
        fn calibrate(&mut self, fans: &[String]) -> Result<(), String> {
            self.root
                .request(RootRequest::Calibrate {
                    fans: fans.to_vec(),
                })
                .map(|_| ())
        }
        fn calibrating(&mut self) -> bool {
            self.root.state() == "calibrating"
        }
    }

    fn fan(n: u32, max: f64) -> String {
        let _ = max;
        format!("nct6687:platform/nct6687.2592:pwm{n}")
    }

    /// A PC whose curves start loud: every fan fixed at 100 %.
    fn lab(name: &str) -> (SimLab, Config) {
        let rig = FakeRig::new(vec![
            SimFan::new(1, 1800.0, 18.0, 26.0),
            SimFan::new(2, 1600.0, 20.0, 28.0),
            SimFan::new(3, 1500.0, 15.0, 22.0),
        ]);
        let mut root = Root::new(rig.clone(), &test_dir(name));
        root.set_load_probe(Box::new(|| Some(0.05)));
        let mut lab = SimLab {
            rig,
            root,
            t: 0.0,
            holds: BTreeMap::new(),
            levels: Vec::new(),
        };
        lab.tick();
        let config = Config::parse(
            &json!({
                "fans": { fan(1, 0.0): { "cpu": true } },
                "profiles": [{ "id": "loud", "name": "Loud", "controls": {}, "others": { "mode": "fixed", "percent": 100 } }],
                "profile": "loud"
            })
            .to_string(),
        )
        .unwrap();
        lab.try_config(&config).unwrap();
        // Warm up to a steady state.
        for _ in 0..(300 * 4) {
            lab.tick();
        }
        (lab, config)
    }

    fn controllable(lab: &mut SimLab) -> Vec<String> {
        lab.rig
            .clone()
            .scan()
            .fans
            .into_iter()
            .map(|f| f.id)
            .collect()
    }

    fn request() -> Request {
        Request {
            goal: Goal::Balanced,
            cpu_max: 80.0,
            gpu_max: 82.0,
            water_max: 40.0,
            mic: false,
            calibrate: false,
        }
    }

    fn run(lab: &mut SimLab, opt: &mut Optimizer) {
        while opt.running() {
            opt.step(lab);
            lab.tick();
            assert!(lab.t < 5000.0, "never ends: {:?}", opt.phase);
        }
    }

    #[test]
    fn the_result_keeps_the_limits_and_is_quieter_than_before() {
        let (mut lab, config) = lab("opt-run");
        let fans = controllable(&mut lab);
        let mut opt = Optimizer::new(
            request(),
            &config,
            &fans,
            &BTreeMap::new(),
            Vec::new(),
            lab.t,
        )
        .unwrap();
        let before = lab.levels.len();
        run(&mut lab, &mut opt);
        assert_eq!(opt.phase, Phase::Done);
        let out = opt.outcome.clone().expect("a result");
        // Under combined load the new curves keep the chosen limits …
        let cpu = out.after.temps["cpu_peak"];
        let gpu = out.after.temps["gpu_peak"];
        assert!(cpu <= 80.0 && gpu <= 82.0, "cpu {cpu:.1} gpu {gpu:.1}");
        // … and turn the fans slower than the loud start at full speed.
        let levels: Vec<f64> = out
            .config
            .curves
            .iter()
            .filter_map(|c| match &c.kind {
                CurveKind::Graph { points, .. } => Some(f64::from(points[2].1)),
                _ => None,
            })
            .collect();
        assert!(
            !levels.is_empty() && levels.iter().all(|l| *l < 100.0),
            "{levels:?}"
        );
        // The old configuration runs again until "Apply".
        assert_eq!(lab.root.config.profile, "loud");
        let _ = before;
        // The result is a new profile next to the old ones.
        assert!(out.config.profiles.iter().any(|p| p.id == "loud"));
        assert!(
            out.config
                .profiles
                .iter()
                .any(|p| p.id == out.profile && p.id != "loud")
        );
        let mut applied = out.config.clone();
        bind(&mut applied, &lab.roles()).unwrap();
        assert!(applied.validate().is_ok(), "{:?}", applied.validate());
    }

    // Edge case 25.
    #[test]
    fn abort_brings_back_the_old_curves_and_makes_no_profile() {
        let (mut lab, config) = lab("opt-abort");
        let fans = controllable(&mut lab);
        let mut opt = Optimizer::new(
            request(),
            &config,
            &fans,
            &BTreeMap::new(),
            Vec::new(),
            lab.t,
        )
        .unwrap();
        for _ in 0..(400 * 4) {
            opt.step(&mut lab);
            lab.tick();
        }
        assert!(
            matches!(opt.phase, Phase::Scenario { .. }),
            "{:?}",
            opt.phase
        );
        opt.abort(&mut lab, "user");
        for _ in 0..8 {
            lab.tick();
        }
        assert!(opt.outcome.is_none());
        assert_eq!(lab.root.config, config);
        // The holds are gone: fixed 100 % from the old profile again.
        assert!(lab.rig.with(|s| s.fans.iter().all(|f| f.pwm == 255)));
        assert_eq!(lab.rig.with(|s| (s.cpu_load, s.gpu_load)), (0.05, 0.02));
    }

    // Edge case 24: without a microphone only temperatures and speeds count.
    #[test]
    fn without_microphone_there_is_no_loudness() {
        let (mut lab, config) = lab("opt-nomic");
        let fans = controllable(&mut lab);
        let mut opt = Optimizer::new(
            Request {
                mic: true,
                ..request()
            },
            &config,
            &fans,
            &BTreeMap::new(),
            Vec::new(),
            lab.t,
        )
        .unwrap();
        run(&mut lab, &mut opt);
        let out = opt.outcome.unwrap();
        assert_eq!(
            (out.quiet, out.before.noise, out.after.noise),
            (None, None, None)
        );
    }

    /// A level that gets too hot under load counts as "not enough": the
    /// test goes on with the next level instead of stopping.
    #[test]
    fn a_level_that_gets_too_hot_counts_as_not_enough() {
        let (mut lab, mut config) = lab("opt-skip");
        // A warm room and the lowest emergency limit (80 °C, so the test
        // stops at 75 °C): 30 % and 60 % are too little, 100 % is enough.
        lab.rig.with(|s| s.ambient = 40.0);
        config.safety.cpu = 80.0;
        let fans = controllable(&mut lab);
        let mut opt = Optimizer::new(
            Request {
                cpu_max: 78.0,
                gpu_max: 95.0,
                ..request()
            },
            &config,
            &fans,
            &BTreeMap::new(),
            Vec::new(),
            lab.t,
        )
        .unwrap();
        run(&mut lab, &mut opt);
        assert_eq!(opt.phase, Phase::Done, "{:?}", opt.phase);
        let both = &opt.measured["both"];
        assert!(both[&30].temps["cpu"] >= 74.5, "{:?}", both[&30].temps);
        assert!(
            both.contains_key(&60) && both.contains_key(&100),
            "{:?}",
            both.keys().collect::<Vec<_>>()
        );
        let out = opt.outcome.unwrap();
        assert!(out.after.temps["cpu_peak"] <= 78.0, "{:?}", out.after.temps);
    }

    /// A lab with fixed temperatures, to test the steps exactly.
    struct ScriptLab {
        t: f64,
        level: u8,
        since: f64,
        both: bool,
    }

    impl Lab for ScriptLab {
        fn now(&self) -> f64 {
            self.t
        }
        fn temps(&mut self) -> BTreeMap<&'static str, f64> {
            // Under combined load: 30 % too hot; 60 % hot for 20 s from the
            // level before, then fine; 100 % cool.
            let cpu = match (self.both, self.level) {
                (true, 30) => 80.0,
                (true, 60) if self.t - self.since < 20.0 => 80.0,
                (true, 60) => 70.0,
                (true, _) => 60.0,
                _ => 50.0,
            };
            [("cpu", cpu), ("gpu", 50.0)].into()
        }
        fn hold(&mut self, levels: &BTreeMap<String, u8>) -> Result<(), String> {
            let l = levels.values().copied().min().unwrap_or(100);
            if l != self.level {
                self.level = l;
                self.since = self.t;
            }
            Ok(())
        }
        fn release(&mut self) {
            self.level = 100;
        }
        fn load(&mut self, cpu: bool, gpu: bool) {
            self.both = cpu && gpu;
        }
        fn noise(&mut self) -> Option<f64> {
            None
        }
        fn try_config(&mut self, _config: &Config) -> Result<(), String> {
            Ok(())
        }
        fn calibrate(&mut self, _fans: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn calibrating(&mut self) -> bool {
            false
        }
    }

    /// After a level that was too hot, the next one first gets time to
    /// cool down, so it is really measured and not skipped for the heat of
    /// the one before.
    #[test]
    fn the_next_level_gets_time_to_cool_down() {
        let mut config = Config::default();
        config.safety.cpu = 80.0; // the test stops at 75 °C
        let mut lab = ScriptLab {
            t: 0.0,
            level: 100,
            since: 0.0,
            both: false,
        };
        let mut opt = Optimizer::new(
            Request {
                cpu_max: 78.0,
                gpu_max: 95.0,
                ..request()
            },
            &config,
            &[fan(1, 0.0)],
            &BTreeMap::new(),
            Vec::new(),
            0.0,
        )
        .unwrap();
        while opt.running() && lab.t < 5000.0 {
            opt.step(&mut lab);
            lab.t += 1.0;
        }
        let both = &opt.measured["both"];
        assert_eq!(both[&30].temps["cpu"], 80.0, "30 % counts as too hot");
        assert_eq!(
            both[&60].temps["cpu"], 70.0,
            "60 % is measured after the heat is gone"
        );
        assert_eq!(opt.phase, Phase::Done, "{:?}", opt.phase);
    }

    #[test]
    fn header_names_give_the_roles() {
        let labels: BTreeMap<String, String> = [
            (fan(1, 0.0), "CPU Fan".to_string()),
            (fan(2, 0.0), "Pump Fan".to_string()),
            (fan(3, 0.0), "System Fan #1".to_string()),
        ]
        .into();
        let u = units(
            &Config::default(),
            &[fan(1, 0.0), fan(2, 0.0), fan(3, 0.0)],
            &labels,
        );
        let roles: Vec<_> = u.iter().map(|u| u.role).collect();
        assert_eq!(roles, [Role::Cpu, Role::Pump, Role::Case]);
    }

    #[test]
    fn too_hot_even_at_full_speed_still_stops() {
        let (mut lab, config) = lab("opt-hopeless");
        lab.rig.with(|s| s.ambient = 75.0);
        let fans = controllable(&mut lab);
        let mut opt = Optimizer::new(
            request(),
            &config,
            &fans,
            &BTreeMap::new(),
            Vec::new(),
            lab.t,
        )
        .unwrap();
        run(&mut lab, &mut opt);
        assert_eq!(
            opt.phase,
            Phase::Aborted {
                why: "too_hot".into()
            }
        );
        assert!(opt.outcome.is_none());
    }

    #[test]
    fn it_stops_before_an_emergency() {
        let (mut lab, config) = lab("opt-hot");
        let fans = controllable(&mut lab);
        let mut opt = Optimizer::new(
            request(),
            &config,
            &fans,
            &BTreeMap::new(),
            Vec::new(),
            lab.t,
        )
        .unwrap();
        opt.step(&mut lab);
        lab.rig.with(|s| s.cpu = 91.0);
        opt.step(&mut lab);
        assert_eq!(
            opt.phase,
            Phase::Aborted {
                why: "too_hot".into()
            }
        );
    }

    #[test]
    fn requests_and_units_are_checked() {
        assert!(
            Request {
                cpu_max: 120.0,
                ..request()
            }
            .validate()
            .is_err()
        );
        let config = Config::default();
        assert!(
            Optimizer::new(request(), &config, &[], &BTreeMap::new(), Vec::new(), 0.0).is_err()
        );
        let mut c = Config::default();
        c.groups.push(super::super::config::Group {
            id: "front".into(),
            name: "Front".into(),
            tuning: Tuning::default(),
        });
        c.fans.insert(
            fan(1, 0.0),
            super::super::config::FanEntry {
                group: Some("front".into()),
                ..Default::default()
            },
        );
        c.fans.insert(
            fan(2, 0.0),
            super::super::config::FanEntry {
                kind: Kind::Pump,
                ..Default::default()
            },
        );
        let u = units(
            &c,
            &[fan(1, 0.0), fan(2, 0.0), fan(3, 0.0)],
            &BTreeMap::new(),
        );
        let summary: Vec<_> = u.iter().map(|u| (u.key.as_str(), u.role)).collect();
        assert_eq!(
            summary,
            [
                ("group:front", Role::Case),
                (fan(2, 0.0).as_str(), Role::Pump),
                (fan(3, 0.0).as_str(), Role::Case)
            ]
        );
    }
}
