//! The control logic, without any file access: once per tick it turns
//! temperatures, speeds and the configuration into one output per fan
//! (spec §8.1 and §8.4). The root service feeds it every 250 ms; tests feed
//! it a simulated PC.

use super::config::{Config, Control, CurveKind, Kind, MixFn, Safety, Source, Tuning, group_key};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// A sensor without a valid value for this long has failed.
pub const SENSOR_TIMEOUT: f64 = 2.0;
/// A value that does not change for this long is frozen.
pub const SENSOR_FROZEN: f64 = 30.0;
/// Plausible temperatures.
pub const SENSOR_RANGE: (f64, f64) = (0.0, 150.0);
/// How long a standing fan gets its start value.
pub const START_BOOST: f64 = 2.0;
/// A fan that should run but shows 0 rpm this long is stuck.
pub const STOPPED_AFTER: f64 = 5.0;
/// Emergency ends this many °C below its limit …
pub const EMERGENCY_MARGIN: f64 = 10.0;
/// … once it stayed there this long.
pub const EMERGENCY_CALM: f64 = 30.0;
/// Longest sensor history kept for smoothing.
const HISTORY: f64 = 60.0;

/// What the root service knows about a fan in this tick.
#[derive(Debug, Clone)]
pub struct FanInput {
    pub id: String,
    /// Systems may set it (driver allows writing, not released).
    pub controllable: bool,
    /// Has a speed sensor.
    pub tach: bool,
    pub rpm: Option<u32>,
    /// Output the chip has right now, in percent.
    pub current: Option<u8>,
    /// Name of the header from the driver (`CPU Fan`, `Pump Fan`): without
    /// an own setting a pump header is a pump and a CPU header cools the
    /// processor.
    pub label: String,
}

/// Pump and processor fan: the user's setting, else what the header says.
pub fn hints(entry: Option<&super::config::FanEntry>, label: &str) -> (bool, bool) {
    match entry {
        Some(e) => (e.kind == Kind::Pump, e.cpu),
        None => {
            let l = label.to_ascii_lowercase();
            (l.contains("pump"), l.contains("cpu"))
        }
    }
}

/// Sensors that stand for processor, graphics card and water.
#[derive(Debug, Clone, Default)]
pub struct Roles {
    pub cpu: Option<String>,
    /// One per card: each has its own limit to keep.
    pub gpu: Vec<String>,
    pub water: Option<String>,
}

impl Roles {
    /// Every sensor with the emergency limit it must stay below.
    pub fn limits(&self, safety: &Safety) -> Vec<(&String, f64)> {
        let mut out = Vec::new();
        out.extend(self.cpu.iter().map(|id| (id, safety.cpu)));
        out.extend(self.gpu.iter().map(|id| (id, safety.gpu)));
        out.extend(self.water.iter().map(|id| (id, safety.water)));
        out
    }
}

pub struct Input<'a> {
    /// Seconds since some fixed point; only differences count.
    pub now: f64,
    pub sensors: &'a BTreeMap<String, Option<f64>>,
    pub fans: &'a [FanInput],
    pub roles: &'a Roles,
    /// Fixed values for a while (fine tuning, "Find"): fan → percent.
    pub holds: &'a BTreeMap<String, u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Curve,
    Fixed,
    Hold,
    /// Left to BIOS or card.
    Bios,
    Emergency,
    SensorFailed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FanOutput {
    pub id: String,
    /// `None`: Systems does not set this fan.
    pub percent: Option<u8>,
    pub reason: Reason,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Warning {
    SensorFailed { sensor: String },
    Stopped { fan: String },
    Emergency { sensor: String },
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Output {
    pub fans: Vec<FanOutput>,
    pub emergency: bool,
    pub warnings: Vec<Warning>,
}

impl Output {
    pub fn percent(&self, fan: &str) -> Option<u8> {
        self.fans.iter().find(|f| f.id == fan)?.percent
    }
}

#[derive(Default)]
struct SensorTrack {
    /// Valid readings `(time, °C)`, newest last.
    history: VecDeque<(f64, f64)>,
    last_ok: Option<f64>,
    changed: f64,
}

#[derive(Default)]
struct CurveState {
    /// Temperature the curve currently uses (after hysteresis).
    effective: Option<f64>,
    /// Since when the temperature asks for more.
    pending: Option<f64>,
    trigger_on: bool,
}

#[derive(Default)]
struct FanState {
    /// Current output in percent (with fractions, for the ramps).
    output: Option<f64>,
    boost_until: Option<f64>,
    last_boost: Option<f64>,
    zero_since: Option<f64>,
    stopped: bool,
}

#[derive(Default)]
pub struct Engine {
    started: Option<f64>,
    last: Option<f64>,
    sensors: BTreeMap<String, SensorTrack>,
    curves: BTreeMap<String, CurveState>,
    fans: BTreeMap<String, FanState>,
    emergency: bool,
    calm_since: Option<f64>,
    /// Fans that go to their target at once in the next tick.
    jump: BTreeSet<String>,
    /// What the curves say in this tick: many fans and mixes share them.
    values: BTreeMap<String, Result<f64, Failed>>,
}

/// A curve could not be computed: one of its sensors failed.
#[derive(Clone)]
struct Failed(String);

fn interpolate(points: &[(f64, u8)], t: f64) -> f64 {
    let first = points[0];
    let last = points[points.len() - 1];
    if t <= first.0 {
        return f64::from(first.1);
    }
    if t >= last.0 {
        return f64::from(last.1);
    }
    for w in points.windows(2) {
        let ((t0, p0), (t1, p1)) = (w[0], w[1]);
        if t <= t1 {
            let f = (t - t0) / (t1 - t0);
            return f64::from(p0) + f * (f64::from(p1) - f64::from(p0));
        }
    }
    f64::from(last.1)
}

/// Fine tuning after the curve (spec §8.1.4 without start and ramps).
pub fn tune(value: f64, t: &Tuning, pump: bool, pump_floor: u8, may_stop: bool) -> f64 {
    let mut v = value;
    if t.offset != 0 && (!t.offset_above_start || v >= f64::from(t.start)) {
        v += f64::from(t.offset);
    }
    v = v.clamp(0.0, 100.0);
    if pump {
        // Never off, never below the floor (spec §8.4).
        let floor = f64::from(pump_floor.max(t.min));
        return v.clamp(floor, f64::from(t.max.max(pump_floor)));
    }
    if t.stop_below > 0 && v < f64::from(t.stop_below) {
        return if t.allow_off && may_stop {
            0.0
        } else {
            f64::from(t.min)
        };
    }
    v.clamp(f64::from(t.min), f64::from(t.max))
}

impl Engine {
    fn track(&mut self, now: f64, sensors: &BTreeMap<String, Option<f64>>) {
        for (id, value) in sensors {
            let s = self
                .sensors
                .entry(id.clone())
                .or_insert_with(|| SensorTrack {
                    changed: now,
                    ..SensorTrack::default()
                });
            let Some(v) =
                value.filter(|v| v.is_finite() && (SENSOR_RANGE.0..=SENSOR_RANGE.1).contains(v))
            else {
                continue;
            };
            if s.history.back().is_none_or(|(_, last)| *last != v) {
                s.changed = now;
            }
            s.last_ok = Some(now);
            s.history.push_back((now, v));
            while s.history.front().is_some_and(|(t, _)| now - t > HISTORY) {
                s.history.pop_front();
            }
        }
    }

    /// The sensor value averaged over `smoothing` seconds, or why not.
    fn sensor(&self, now: f64, id: &str, smoothing: f64) -> Result<f64, Failed> {
        let failed = || Failed(id.to_string());
        let start = self.started.unwrap_or(now);
        let Some(s) = self.sensors.get(id) else {
            return if now - start > SENSOR_TIMEOUT {
                Err(failed())
            } else {
                Ok(0.0)
            };
        };
        let last_ok = s.last_ok.unwrap_or(start);
        if now - last_ok > SENSOR_TIMEOUT || now - s.changed >= SENSOR_FROZEN {
            return Err(failed());
        }
        let window: Vec<f64> = s
            .history
            .iter()
            .filter(|(t, _)| now - t <= smoothing)
            .map(|(_, v)| *v)
            .collect();
        match (window.is_empty(), s.history.back()) {
            (false, _) => Ok(window.iter().sum::<f64>() / window.len() as f64),
            (true, Some((_, v))) => Ok(*v),
            // Not read yet, within the first seconds: no opinion.
            (true, None) => Ok(0.0),
        }
    }

    fn source(&self, now: f64, source: &Source, smoothing: f64) -> Result<f64, Failed> {
        let mut best = f64::MIN;
        for id in source.sensors() {
            best = best.max(self.sensor(now, id, smoothing)?);
        }
        Ok(best)
    }

    /// Temperature after hysteresis and response time.
    fn settled(
        &mut self,
        curve: &str,
        now: f64,
        t: f64,
        hysteresis: f64,
        response: f64,
        down_only: bool,
    ) -> f64 {
        let st = self.curves.entry(curve.to_string()).or_default();
        let e = *st.effective.get_or_insert(t);
        let rise_at = if down_only { e } else { e + hysteresis };
        if t > rise_at {
            let since = *st.pending.get_or_insert(now);
            if now - since >= response {
                st.effective = Some(t);
                st.pending = None;
            }
        } else {
            st.pending = None;
            if t <= e - hysteresis {
                st.effective = Some(t);
            }
        }
        st.effective.unwrap_or(t)
    }

    /// The value of a curve, computed once per tick.
    fn curve(&mut self, config: &Config, id: &str, now: f64) -> Result<f64, Failed> {
        if let Some(v) = self.values.get(id) {
            return v.clone();
        }
        // A mix that leads back to itself is refused with the configuration;
        // it would end here.
        self.values.insert(id.to_string(), Ok(100.0));
        let v = self.compute(config, id, now);
        self.values.insert(id.to_string(), v.clone());
        v
    }

    fn compute(&mut self, config: &Config, id: &str, now: f64) -> Result<f64, Failed> {
        let Some(c) = config.curve(id) else {
            return Ok(100.0);
        };
        match &c.kind {
            CurveKind::Graph {
                source,
                points,
                hysteresis,
                response,
                smoothing,
                hysteresis_down_only,
            } => {
                let t = self.source(now, source, *smoothing)?;
                let e = self.settled(id, now, t, *hysteresis, *response, *hysteresis_down_only);
                Ok(interpolate(points, e))
            }
            CurveKind::Linear {
                source,
                from,
                to,
                hysteresis,
                response,
                smoothing,
            } => {
                let t = self.source(now, source, *smoothing)?;
                let e = self.settled(id, now, t, *hysteresis, *response, true);
                Ok(interpolate(&[*from, *to], e))
            }
            CurveKind::Flat { percent } => Ok(f64::from(*percent)),
            CurveKind::Trigger {
                source,
                idle,
                load,
                on,
                off,
                response,
            } => {
                let t = self.source(now, source, 0.0)?;
                let st = self.curves.entry(id.to_string()).or_default();
                if !st.trigger_on && t >= *on {
                    let since = *st.pending.get_or_insert(now);
                    if now - since >= *response {
                        st.trigger_on = true;
                        st.pending = None;
                    }
                } else {
                    st.pending = None;
                    if st.trigger_on && t < *off {
                        st.trigger_on = false;
                    }
                }
                Ok(f64::from(if st.trigger_on { *load } else { *idle }))
            }
            CurveKind::Mix { func, curves } => {
                let mut values = Vec::new();
                for p in curves {
                    values.push(self.curve(config, p, now)?);
                }
                Ok(match func {
                    MixFn::Max => values.iter().copied().fold(0.0, f64::max),
                    MixFn::Min => values.iter().copied().fold(100.0, f64::min),
                    MixFn::Avg => values.iter().sum::<f64>() / values.len().max(1) as f64,
                    MixFn::Sum => values.iter().sum::<f64>().min(100.0),
                })
            }
            CurveKind::Follow { fan, offset } => {
                // The other fan's output of the last tick: 250 ms behind.
                let other = self.fans.get(fan).and_then(|s| s.output).unwrap_or(100.0);
                Ok((other + f64::from(*offset)).clamp(0.0, 100.0))
            }
        }
    }

    fn update_emergency(&mut self, now: f64, input: &Input, safety: &Safety, out: &mut Output) {
        let mut hot = None;
        let mut calm = true;
        for (id, limit) in input.roles.limits(safety) {
            let Some(Some(t)) = input.sensors.get(id) else {
                continue;
            };
            if *t >= limit {
                hot = Some(id.clone());
            }
            if *t > limit - EMERGENCY_MARGIN {
                calm = false;
            }
        }
        if let Some(sensor) = hot {
            self.emergency = true;
            self.calm_since = None;
            out.warnings.push(Warning::Emergency { sensor });
        } else if self.emergency {
            if calm {
                let since = *self.calm_since.get_or_insert(now);
                if now - since >= EMERGENCY_CALM {
                    self.emergency = false;
                    self.calm_since = None;
                }
            } else {
                self.calm_since = None;
            }
        }
        out.emergency = self.emergency;
    }

    pub fn tick(&mut self, config: &Config, input: &Input) -> Output {
        let now = input.now;
        self.started.get_or_insert(now);
        let dt = self.last.map_or(0.0, |l| (now - l).max(0.0));
        self.last = Some(now);
        self.track(now, input.sensors);
        self.values.clear();
        let safety = config.safety.clamped();
        let mut out = Output::default();
        self.update_emergency(now, input, &safety, &mut out);

        let profile = config.active();
        let mut failed = BTreeSet::new();
        // Groups whose fan stands: the whole group runs at 100 %.
        let stuck_groups: BTreeSet<String> = input
            .fans
            .iter()
            .filter(|f| self.fans.get(&f.id).is_some_and(|s| s.stopped))
            .filter_map(|f| config.fans.get(&f.id)?.group.clone())
            .collect();

        for fan in input.fans {
            let entry = config.fans.get(&fan.id).cloned().unwrap_or_default();
            let (pump, cpu) = hints(config.fans.get(&fan.id), &fan.label);
            let group = entry
                .group
                .as_ref()
                .and_then(|g| config.groups.iter().find(|x| &x.id == g));
            let key = group.map_or_else(|| fan.id.clone(), |g| group_key(&g.id));
            let tuning = group.map_or(entry.tuning, |g| g.tuning);
            let may_stop = !cpu || entry.off_confirmed;
            let control = profile
                .and_then(|p| p.controls.get(&key).or(p.others.as_ref()))
                .cloned()
                .unwrap_or(Control::Bios);

            if !fan.controllable {
                self.fans.remove(&fan.id);
                out.fans.push(FanOutput {
                    id: fan.id.clone(),
                    percent: None,
                    reason: Reason::Bios,
                });
                continue;
            }

            // What the fan should do, before start push and ramps.
            let (target, reason, immediate) = if self.emergency {
                (100.0, Reason::Emergency, true)
            } else if let Some(p) = input.holds.get(&fan.id) {
                let floor = if pump {
                    f64::from(safety.pump_floor)
                } else {
                    0.0
                };
                (f64::from(*p).max(floor), Reason::Hold, true)
            } else {
                match &control {
                    Control::Bios => {
                        self.fans.remove(&fan.id);
                        out.fans.push(FanOutput {
                            id: fan.id.clone(),
                            percent: None,
                            reason: Reason::Bios,
                        });
                        continue;
                    }
                    Control::Fixed { percent } => (
                        tune(
                            f64::from(*percent),
                            &Tuning {
                                offset: 0,
                                ..tuning
                            },
                            pump,
                            safety.pump_floor,
                            may_stop,
                        ),
                        Reason::Fixed,
                        false,
                    ),
                    Control::Curve { curve } => match self.curve(config, curve, now) {
                        Ok(v) => (
                            tune(v, &tuning, pump, safety.pump_floor, may_stop),
                            Reason::Curve,
                            false,
                        ),
                        Err(Failed(sensor)) => {
                            failed.insert(sensor);
                            (100.0, Reason::SensorFailed, true)
                        }
                    },
                }
            };

            let st = self.fans.entry(fan.id.clone()).or_default();
            let stuck_group = entry
                .group
                .as_ref()
                .is_some_and(|g| stuck_groups.contains(g));
            let (target, reason, immediate) =
                // A held fan (measurement, "Find") is set on purpose.
                if (st.stopped || stuck_group) && reason != Reason::Emergency && reason != Reason::Hold {
                    (100.0, Reason::Stopped, true)
                } else {
                    (target, reason, immediate)
                };

            let current = st
                .output
                .unwrap_or_else(|| fan.current.map_or(target, f64::from));
            let standing = current <= 0.0
                || (fan.tach && fan.rpm == Some(0) && current < f64::from(tuning.start));
            let jump = self.jump.remove(&fan.id);
            let st = self.fans.entry(fan.id.clone()).or_default();
            let mut next = if immediate || jump {
                target
            } else {
                let step_up = f64::from(tuning.up) * dt;
                let step_down = f64::from(tuning.down) * dt;
                if target > current {
                    (current + step_up).min(target)
                } else {
                    (current - step_down).max(target)
                }
            };
            // Start push: a standing fan gets its start value for 2 s.
            let start = f64::from(tuning.start);
            if !immediate
                && target > 0.0
                && target < start
                && standing
                && st.boost_until.is_none()
                && st
                    .last_boost
                    .is_none_or(|b| now - b > START_BOOST + STOPPED_AFTER)
            {
                st.boost_until = Some(now + START_BOOST);
                st.last_boost = Some(now);
            }
            if let Some(until) = st.boost_until {
                if now < until && !immediate {
                    next = start.max(target);
                } else {
                    st.boost_until = None;
                    if !immediate {
                        next = target;
                    }
                }
            }
            st.output = Some(next);

            // Stuck fan: should run above its start value, shows 0 rpm.
            // Not while it is held on purpose.
            if fan.tach && reason != Reason::Hold {
                if next > start && fan.rpm == Some(0) {
                    let since = *st.zero_since.get_or_insert(now);
                    if now - since >= STOPPED_AFTER {
                        st.stopped = true;
                    }
                } else {
                    st.zero_since = None;
                    if fan.rpm.is_some_and(|r| r > 0) {
                        st.stopped = false;
                    }
                }
            } else {
                st.zero_since = None;
            }
            if st.stopped {
                out.warnings.push(Warning::Stopped {
                    fan: fan.id.clone(),
                });
            }
            out.fans.push(FanOutput {
                id: fan.id.clone(),
                percent: Some(next.round().clamp(0.0, 100.0) as u8),
                reason,
            });
        }
        out.warnings.extend(
            failed
                .into_iter()
                .map(|sensor| Warning::SensorFailed { sensor }),
        );
        out.warnings.sort();
        out.warnings.dedup();
        out
    }

    /// The fan goes to its target at once in the next tick, without ramp
    /// (after a measurement: "old values at once").
    pub fn jump(&mut self, fan: &str) {
        self.jump.insert(fan.to_string());
    }

    pub fn emergency(&self) -> bool {
        self.emergency
    }
}

#[cfg(test)]
mod tests {
    use super::super::config::{Curve, FanEntry, Group, Profile};
    use super::*;

    const FAN: &str = "nct6687:platform/nct6687.2592:pwm1";
    const FAN2: &str = "nct6687:platform/nct6687.2592:pwm2";
    const CPU: &str = "coretemp:platform/coretemp.0:temp1";
    const GPU: &str = "amdgpu:pci/0000:03:00.0:temp2";

    fn graph(points: &[(f64, u8)], hysteresis: f64) -> Curve {
        Curve {
            id: "cpu".into(),
            name: "CPU".into(),
            kind: CurveKind::Graph {
                source: Source::One(CPU.into()),
                points: points.to_vec(),
                hysteresis,
                response: 0.0,
                smoothing: 0.0,
                hysteresis_down_only: true,
            },
        }
    }

    fn config(curve: Curve, controls: &[(&str, Control)]) -> Config {
        let mut c = Config {
            curves: vec![curve],
            ..Config::default()
        };
        c.profiles = vec![Profile {
            id: "p".into(),
            name: "P".into(),
            controls: controls
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            others: None,
        }];
        c.profile = "p".into();
        // Plain tuning: no floor, fast ramps, so values are easy to read.
        for id in [FAN, FAN2] {
            c.fans.insert(
                id.into(),
                FanEntry {
                    tuning: open(),
                    ..FanEntry::default()
                },
            );
        }
        c
    }

    fn open() -> Tuning {
        Tuning {
            min: 0,
            max: 100,
            start: 0,
            stop_below: 0,
            offset: 0,
            up: 100,
            down: 100,
            allow_off: false,
            offset_above_start: false,
        }
    }

    fn curve_control() -> Control {
        Control::Curve {
            curve: "cpu".into(),
        }
    }

    struct Rig {
        engine: Engine,
        now: f64,
        sensors: BTreeMap<String, Option<f64>>,
        fans: Vec<FanInput>,
        roles: Roles,
        holds: BTreeMap<String, u8>,
    }

    impl Rig {
        fn new(fans: &[&str]) -> Self {
            Self {
                engine: Engine::default(),
                now: 0.0,
                sensors: [(CPU.to_string(), Some(40.0)), (GPU.to_string(), Some(50.0))].into(),
                fans: fans
                    .iter()
                    .map(|id| FanInput {
                        id: id.to_string(),
                        controllable: true,
                        tach: true,
                        rpm: Some(800),
                        current: Some(40),
                        label: String::new(),
                    })
                    .collect(),
                roles: Roles {
                    cpu: Some(CPU.into()),
                    gpu: vec![GPU.into()],
                    water: None,
                },
                holds: BTreeMap::new(),
            }
        }

        fn temp(&mut self, t: f64) -> &mut Self {
            self.sensors.insert(CPU.into(), Some(t));
            self
        }

        fn tick(&mut self, c: &Config) -> Output {
            let input = Input {
                now: self.now,
                sensors: &self.sensors,
                fans: &self.fans,
                roles: &self.roles,
                holds: &self.holds,
            };
            let out = self.engine.tick(c, &input);
            self.now += 0.25;
            out
        }

        /// Ticks for `seconds` and returns the last output.
        fn run(&mut self, c: &Config, seconds: f64) -> Output {
            let mut out = self.tick(c);
            for _ in 1..(seconds / 0.25).round() as usize {
                out = self.tick(c);
            }
            out
        }
    }

    #[test]
    fn graph_interpolates_between_points() {
        let c = config(
            graph(&[(30.0, 20), (60.0, 50), (80.0, 100)], 0.0),
            &[(FAN, curve_control())],
        );
        let mut rig = Rig::new(&[FAN]);
        for (t, want) in [(20.0, 20), (45.0, 35), (70.0, 75), (90.0, 100)] {
            rig.temp(t);
            assert_eq!(rig.run(&c, 1.0).percent(FAN), Some(want), "{t} °C");
        }
    }

    #[test]
    fn fans_without_control_are_left_to_the_bios() {
        let c = config(graph(&[(30.0, 20), (80.0, 100)], 0.0), &[]);
        let mut rig = Rig::new(&[FAN]);
        let out = rig.tick(&c);
        assert_eq!((out.percent(FAN), out.fans[0].reason), (None, Reason::Bios));
    }

    // Edge case 10.
    #[test]
    fn hysteresis_keeps_the_value_until_two_degrees_lower() {
        let c = config(
            graph(&[(50.0, 20), (70.0, 60)], 2.0),
            &[(FAN, curve_control())],
        );
        let mut rig = Rig::new(&[FAN]);
        rig.temp(60.0);
        assert_eq!(rig.run(&c, 1.0).percent(FAN), Some(40));
        rig.temp(61.0);
        assert_eq!(rig.run(&c, 1.0).percent(FAN), Some(42));
        rig.temp(59.5);
        assert_eq!(
            rig.run(&c, 1.0).percent(FAN),
            Some(42),
            "within the hysteresis"
        );
        rig.temp(58.9);
        assert_eq!(
            rig.run(&c, 1.0).percent(FAN),
            Some(38),
            "2 °C below: slower"
        );
    }

    #[test]
    fn response_time_delays_speeding_up() {
        let mut curve = graph(&[(50.0, 20), (70.0, 60)], 2.0);
        if let CurveKind::Graph { response, .. } = &mut curve.kind {
            *response = 3.0;
        }
        let c = config(curve, &[(FAN, curve_control())]);
        let mut rig = Rig::new(&[FAN]);
        rig.temp(50.0);
        rig.run(&c, 1.0);
        rig.temp(70.0);
        assert_eq!(rig.run(&c, 2.0).percent(FAN), Some(20), "still waiting");
        assert_eq!(rig.run(&c, 1.5).percent(FAN), Some(60));
    }

    #[test]
    fn smoothing_averages_the_sensor() {
        let mut curve = graph(&[(0.0, 0), (100.0, 100)], 0.0);
        if let CurveKind::Graph {
            smoothing,
            hysteresis_down_only,
            ..
        } = &mut curve.kind
        {
            *smoothing = 4.0;
            *hysteresis_down_only = false;
        }
        let c = config(curve, &[(FAN, curve_control())]);
        let mut rig = Rig::new(&[FAN]);
        rig.temp(40.0);
        rig.run(&c, 5.0);
        rig.temp(80.0);
        // One second of 80 within four of 40: well below 80.
        let p = rig.run(&c, 1.0).percent(FAN).unwrap();
        assert!((45..=55).contains(&p), "{p}");
        assert_eq!(rig.run(&c, 5.0).percent(FAN), Some(80));
    }

    // Edge case 11.
    #[test]
    fn trigger_does_not_flap() {
        let curve = Curve {
            id: "cpu".into(),
            name: "T".into(),
            kind: CurveKind::Trigger {
                source: Source::One(CPU.into()),
                idle: 25,
                load: 70,
                on: 65.0,
                off: 55.0,
                response: 0.0,
            },
        };
        let c = config(curve, &[(FAN, curve_control())]);
        let mut rig = Rig::new(&[FAN]);
        let mut seen = Vec::new();
        for t in [50.0, 66.0, 60.0, 64.0, 66.0, 56.0, 54.0, 60.0, 64.0] {
            rig.temp(t);
            seen.push(rig.run(&c, 1.0).percent(FAN).unwrap());
        }
        assert_eq!(seen, [25, 70, 70, 70, 70, 70, 25, 25, 25]);
    }

    // Edge case 12.
    #[test]
    fn a_standing_fan_gets_its_start_value_for_two_seconds() {
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 25 },
            },
            &[(FAN, curve_control())],
        );
        c.fans.get_mut(FAN).unwrap().tuning = Tuning {
            start: 30,
            ..open()
        };
        let mut rig = Rig::new(&[FAN]);
        rig.fans[0].rpm = Some(0);
        rig.fans[0].current = Some(0);
        let first: Vec<_> = (0..8).map(|_| rig.tick(&c).percent(FAN).unwrap()).collect();
        assert_eq!(first, [30; 8], "2 s at the start value");
        rig.fans[0].rpm = Some(500);
        assert_eq!(rig.tick(&c).percent(FAN), Some(25));
    }

    // Edge case 13.
    #[test]
    fn below_switch_off_means_off_or_minimum() {
        let t = Tuning {
            min: 20,
            stop_below: 15,
            allow_off: true,
            ..open()
        };
        assert_eq!(tune(10.0, &t, false, 60, true), 0.0);
        assert_eq!(
            tune(
                10.0,
                &Tuning {
                    allow_off: false,
                    ..t
                },
                false,
                60,
                true
            ),
            20.0
        );
        // A processor fan may stop only after a confirmation.
        assert_eq!(tune(10.0, &t, false, 60, false), 20.0);
        assert_eq!(tune(50.0, &t, false, 60, true), 50.0);
    }

    #[test]
    fn offset_min_and_max_apply_in_order() {
        let t = Tuning {
            min: 20,
            max: 80,
            offset: 10,
            start: 30,
            ..open()
        };
        assert_eq!(tune(75.0, &t, false, 60, true), 80.0);
        assert_eq!(tune(5.0, &t, false, 60, true), 20.0);
        assert_eq!(tune(40.0, &t, false, 60, true), 50.0);
        let only_above = Tuning {
            offset_above_start: true,
            ..t
        };
        assert_eq!(tune(25.0, &only_above, false, 60, true), 25.0);
        assert_eq!(tune(35.0, &only_above, false, 60, true), 45.0);
    }

    #[test]
    fn ramps_limit_the_change_per_second() {
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 80 },
            },
            &[(FAN, curve_control())],
        );
        c.fans.get_mut(FAN).unwrap().tuning = Tuning {
            up: 10,
            down: 5,
            ..open()
        };
        let mut rig = Rig::new(&[FAN]);
        rig.tick(&c);
        assert_eq!(rig.run(&c, 1.0).percent(FAN), Some(50), "40 % + 10 %/s");
        rig.run(&c, 3.0);
        c.curves[0].kind = CurveKind::Flat { percent: 20 };
        assert_eq!(rig.run(&c, 2.0).percent(FAN), Some(70), "80 % − 2 × 5 %/s");
    }

    // Edge case 15.
    #[test]
    fn a_profile_change_continues_the_ramp() {
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 100 },
            },
            &[(FAN, curve_control())],
        );
        c.fans.get_mut(FAN).unwrap().tuning = Tuning {
            up: 10,
            down: 10,
            ..open()
        };
        c.profiles.push(Profile {
            id: "quiet".into(),
            name: "Q".into(),
            controls: [(FAN.to_string(), Control::Fixed { percent: 30 })].into(),
            others: None,
        });
        let mut rig = Rig::new(&[FAN]);
        rig.tick(&c);
        assert_eq!(rig.run(&c, 2.0).percent(FAN), Some(60));
        c.profile = "quiet".into();
        assert_eq!(
            rig.run(&c, 1.0).percent(FAN),
            Some(50),
            "from 60 down, not a jump"
        );
        assert_eq!(rig.run(&c, 4.0).percent(FAN), Some(30));
    }

    #[test]
    fn emergency_sets_all_fans_to_full_and_ends_calmly() {
        let c = config(
            graph(&[(30.0, 20), (80.0, 40)], 0.0),
            &[
                (FAN, curve_control()),
                (FAN2, Control::Fixed { percent: 30 }),
            ],
        );
        let mut rig = Rig::new(&[FAN, FAN2]);
        rig.temp(96.0);
        let out = rig.tick(&c);
        assert!(out.emergency);
        assert_eq!(
            (out.percent(FAN), out.percent(FAN2)),
            (Some(100), Some(100))
        );
        assert_eq!(out.warnings, [Warning::Emergency { sensor: CPU.into() }]);
        rig.temp(90.0);
        assert!(rig.run(&c, 60.0).emergency, "only 5 °C below");
        rig.temp(84.0);
        assert!(rig.run(&c, 29.0).emergency, "not 30 s yet");
        assert!(!rig.run(&c, 2.0).emergency);
    }

    #[test]
    fn the_second_graphics_card_has_a_limit_too() {
        let mut rig = Rig::new(&[FAN]);
        let c = config(graph(&[(30.0, 20), (80.0, 100)], 0.0), &[]);
        rig.roles.gpu.push("card2".into());
        rig.sensors.insert("card2".into(), Some(50.0));
        assert!(!rig.tick(&c).emergency);
        rig.sensors.insert("card2".into(), Some(120.0));
        assert!(rig.tick(&c).emergency);
    }

    #[test]
    fn nested_mixes_are_computed_once_per_tick() {
        let text = super::super::config::tests::nested_mixes().to_string();
        let c = Config::parse(&text).unwrap();
        let mut rig = Rig::new(&["nct6687:platform/nct6687.2592:pwm1"]);
        let start = std::time::Instant::now();
        rig.run(&c, 5.0);
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn emergency_limits_cannot_be_moved_out_of_range() {
        let mut c = config(
            graph(&[(30.0, 20), (80.0, 40)], 0.0),
            &[(FAN, curve_control())],
        );
        c.safety.gpu = 200.0;
        let mut rig = Rig::new(&[FAN]);
        rig.sensors.insert(GPU.into(), Some(106.0));
        assert!(rig.tick(&c).emergency);
    }

    // Edge case 6.
    #[test]
    fn a_failed_sensor_runs_its_fans_at_full_speed() {
        let c = config(
            graph(&[(30.0, 20), (80.0, 40)], 0.0),
            &[
                (FAN, curve_control()),
                (FAN2, Control::Fixed { percent: 30 }),
            ],
        );
        let mut rig = Rig::new(&[FAN, FAN2]);
        rig.run(&c, 1.0);
        rig.sensors.insert(CPU.into(), None);
        assert_eq!(
            rig.run(&c, 2.0).percent(FAN),
            Some(24),
            "within 2 s nothing happens"
        );
        let out = rig.run(&c, 0.5);
        assert_eq!(
            (out.percent(FAN), out.fans[0].reason),
            (Some(100), Reason::SensorFailed)
        );
        assert_eq!(out.percent(FAN2), Some(30), "fans of other curves stay");
        assert_eq!(out.warnings, [Warning::SensorFailed { sensor: CPU.into() }]);
    }

    #[test]
    fn implausible_and_frozen_sensors_fail() {
        let c = config(
            graph(&[(30.0, 20), (80.0, 40)], 0.0),
            &[(FAN, curve_control())],
        );
        let mut rig = Rig::new(&[FAN]);
        rig.temp(200.0);
        assert_eq!(rig.run(&c, 3.0).percent(FAN), Some(100));
        let mut rig = Rig::new(&[FAN]);
        rig.temp(45.0);
        assert_eq!(rig.run(&c, 29.0).percent(FAN), Some(26));
        assert_eq!(
            rig.run(&c, 1.5).percent(FAN),
            Some(100),
            "30 s the same value"
        );
    }

    // Edge case 14.
    #[test]
    fn pumps_keep_their_floor_also_in_a_group() {
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 10 },
            },
            &[("group:loop", curve_control())],
        );
        c.groups.push(Group {
            id: "loop".into(),
            name: "Loop".into(),
            tuning: Tuning {
                stop_below: 20,
                allow_off: true,
                ..open()
            },
        });
        for id in [FAN, FAN2] {
            c.fans.get_mut(id).unwrap().group = Some("loop".into());
        }
        c.fans.get_mut(FAN2).unwrap().kind = Kind::Pump;
        let mut rig = Rig::new(&[FAN, FAN2]);
        let out = rig.run(&c, 1.0);
        assert_eq!((out.percent(FAN), out.percent(FAN2)), (Some(0), Some(60)));
        // A fixed value or a hold below the floor does not change that.
        c.profiles[0]
            .controls
            .insert("group:loop".into(), Control::Fixed { percent: 0 });
        assert_eq!(rig.run(&c, 1.0).percent(FAN2), Some(60));
        rig.holds.insert(FAN2.into(), 5);
        assert_eq!(rig.tick(&c).percent(FAN2), Some(60));
    }

    #[test]
    fn a_stuck_fan_runs_its_group_at_full_speed() {
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 50 },
            },
            &[("group:front", curve_control())],
        );
        c.groups.push(Group {
            id: "front".into(),
            name: "Front".into(),
            tuning: Tuning {
                start: 30,
                ..open()
            },
        });
        for id in [FAN, FAN2] {
            c.fans.get_mut(id).unwrap().group = Some("front".into());
        }
        let mut rig = Rig::new(&[FAN, FAN2]);
        rig.fans[0].rpm = Some(0);
        assert_eq!(rig.run(&c, 4.0).percent(FAN2), Some(50));
        rig.run(&c, 1.5);
        let out = rig.run(&c, 0.5);
        assert_eq!(out.warnings, [Warning::Stopped { fan: FAN.into() }]);
        assert_eq!(
            (out.percent(FAN), out.percent(FAN2)),
            (Some(100), Some(100))
        );
        // It runs again: back to normal.
        rig.fans[0].rpm = Some(700);
        let out = rig.run(&c, 1.0);
        assert!(out.warnings.is_empty());
        assert_eq!(out.percent(FAN2), Some(50));
    }

    // Edge case 1: without tach there is no "fan stands" rule.
    #[test]
    fn fans_without_tach_are_never_stuck() {
        let c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 50 },
            },
            &[(FAN, curve_control())],
        );
        let mut rig = Rig::new(&[FAN]);
        rig.fans[0].tach = false;
        rig.fans[0].rpm = None;
        let out = rig.run(&c, 10.0);
        assert!(out.warnings.is_empty());
        assert_eq!(out.percent(FAN), Some(50));
    }

    #[test]
    fn holds_win_over_the_curve_but_not_over_an_emergency() {
        let c = config(
            graph(&[(30.0, 20), (80.0, 40)], 0.0),
            &[(FAN, curve_control())],
        );
        let mut rig = Rig::new(&[FAN]);
        rig.holds.insert(FAN.into(), 90);
        assert_eq!(rig.tick(&c).percent(FAN), Some(90));
        rig.temp(99.0);
        assert_eq!(rig.tick(&c).fans[0].reason, Reason::Emergency);
    }

    #[test]
    fn mix_and_follow_combine_curves_and_fans() {
        let mut c = config(graph(&[(0.0, 0), (100.0, 100)], 0.0), &[]);
        c.curves.push(Curve {
            id: "low".into(),
            name: "L".into(),
            kind: CurveKind::Flat { percent: 30 },
        });
        c.curves.push(Curve {
            id: "max".into(),
            name: "M".into(),
            kind: CurveKind::Mix {
                func: MixFn::Max,
                curves: vec!["cpu".into(), "low".into()],
            },
        });
        c.curves.push(Curve {
            id: "sum".into(),
            name: "S".into(),
            kind: CurveKind::Mix {
                func: MixFn::Sum,
                curves: vec!["cpu".into(), "low".into()],
            },
        });
        c.curves.push(Curve {
            id: "follow".into(),
            name: "F".into(),
            kind: CurveKind::Follow {
                fan: FAN.into(),
                offset: -10,
            },
        });
        c.profiles[0].controls = [
            (
                FAN.to_string(),
                Control::Curve {
                    curve: "max".into(),
                },
            ),
            (
                FAN2.to_string(),
                Control::Curve {
                    curve: "follow".into(),
                },
            ),
        ]
        .into();
        let mut rig = Rig::new(&[FAN, FAN2]);
        rig.temp(20.0);
        let out = rig.run(&c, 1.0);
        assert_eq!((out.percent(FAN), out.percent(FAN2)), (Some(30), Some(20)));
        rig.temp(60.0);
        assert_eq!(rig.run(&c, 1.0).percent(FAN2), Some(50));
        c.profiles[0].controls.insert(
            FAN.into(),
            Control::Curve {
                curve: "sum".into(),
            },
        );
        assert_eq!(rig.run(&c, 1.0).percent(FAN), Some(90));
        rig.temp(90.0);
        assert_eq!(
            rig.run(&c, 1.0).percent(FAN),
            Some(100),
            "a sum stops at 100 %"
        );
    }

    #[test]
    fn the_highest_of_several_sensors_counts() {
        let mut curve = graph(&[(0.0, 0), (100.0, 100)], 0.0);
        if let CurveKind::Graph { source, .. } = &mut curve.kind {
            *source = Source::Max {
                max: vec![CPU.into(), GPU.into()],
            };
        }
        let c = config(curve, &[(FAN, curve_control())]);
        let mut rig = Rig::new(&[FAN]);
        rig.temp(40.0);
        assert_eq!(rig.run(&c, 1.0).percent(FAN), Some(50));
    }

    #[test]
    fn released_fans_are_not_set() {
        let c = config(
            graph(&[(30.0, 20), (80.0, 40)], 0.0),
            &[(FAN, curve_control())],
        );
        let mut rig = Rig::new(&[FAN]);
        rig.fans[0].controllable = false;
        rig.temp(99.0);
        assert_eq!(rig.tick(&c).percent(FAN), None);
    }

    #[test]
    fn others_covers_fans_without_an_entry() {
        let mut c = config(
            graph(&[(30.0, 20), (80.0, 40)], 0.0),
            &[(FAN, Control::Fixed { percent: 30 })],
        );
        c.profiles[0].others = Some(Control::Fixed { percent: 100 });
        let mut rig = Rig::new(&[FAN, FAN2]);
        let out = rig.run(&c, 1.0);
        assert_eq!((out.percent(FAN), out.percent(FAN2)), (Some(30), Some(100)));
    }

    // A fan held low on purpose (measurement, "Find") is not "stuck".
    #[test]
    fn a_held_fan_is_never_stuck() {
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 50 },
            },
            &[(FAN, curve_control())],
        );
        c.fans.get_mut(FAN).unwrap().tuning = Tuning {
            start: 30,
            ..open()
        };
        let mut rig = Rig::new(&[FAN]);
        rig.fans[0].rpm = Some(0);
        rig.holds.insert(FAN.into(), 35);
        let out = rig.run(&c, 10.0);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert_eq!(out.percent(FAN), Some(35));
    }

    // The count of "0 rpm" starts again whenever the output is low.
    #[test]
    fn the_stuck_timer_restarts_below_the_start_value() {
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 50 },
            },
            &[(FAN, curve_control())],
        );
        c.fans.get_mut(FAN).unwrap().tuning = Tuning {
            start: 30,
            ..open()
        };
        let mut rig = Rig::new(&[FAN]);
        rig.fans[0].rpm = Some(0);
        rig.run(&c, 4.0);
        c.curves[0].kind = CurveKind::Flat { percent: 10 };
        rig.run(&c, 2.0);
        c.curves[0].kind = CurveKind::Flat { percent: 50 };
        assert!(
            rig.run(&c, 4.0).warnings.is_empty(),
            "4 s, not 10 s in a row"
        );
        assert_eq!(
            rig.run(&c, 1.5).warnings,
            [Warning::Stopped { fan: FAN.into() }]
        );
    }

    #[test]
    fn jump_skips_the_ramp_once() {
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 100 },
            },
            &[(FAN, curve_control())],
        );
        c.fans.get_mut(FAN).unwrap().tuning = Tuning {
            up: 10,
            down: 10,
            ..open()
        };
        let mut rig = Rig::new(&[FAN]);
        rig.run(&c, 10.0);
        c.curves[0].kind = CurveKind::Flat { percent: 30 };
        rig.engine.jump(FAN);
        assert_eq!(rig.tick(&c).percent(FAN), Some(30));
    }

    // A header the driver calls "Pump" is a pump until the user says
    // otherwise: its floor applies without an own setting.
    #[test]
    fn a_pump_header_keeps_its_floor_without_an_own_setting() {
        const PUMP: &str = "nct6687:platform/nct6687.2592:pwm2x";
        let mut c = config(
            Curve {
                id: "cpu".into(),
                name: "F".into(),
                kind: CurveKind::Flat { percent: 10 },
            },
            &[(PUMP, curve_control())],
        );
        c.fans.remove(PUMP);
        let mut rig = Rig::new(&[PUMP]);
        rig.fans[0].label = "Pump Fan".into();
        assert_eq!(rig.run(&c, 4.0).percent(PUMP), Some(60));
        // Marked as a fan by the user: no floor (the default minimum, 20 %).
        c.fans.insert(
            PUMP.into(),
            FanEntry {
                kind: Kind::Fan,
                ..FanEntry::default()
            },
        );
        assert_eq!(rig.run(&c, 10.0).percent(PUMP), Some(20));
    }

    #[test]
    fn header_names_give_pump_and_processor_until_the_user_decides() {
        assert_eq!(hints(None, "Pump Fan"), (true, false));
        assert_eq!(hints(None, "CPU_OPT"), (false, true));
        assert_eq!(hints(None, "System Fan #1"), (false, false));
        let user = FanEntry {
            kind: Kind::Fan,
            cpu: false,
            ..FanEntry::default()
        };
        assert_eq!(hints(Some(&user), "Pump Fan"), (false, false));
    }
}
