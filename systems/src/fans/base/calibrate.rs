//! Measuring the characteristic of one fan (spec §8.3): speed for each
//! output, where it stops and where it starts again. A state machine without
//! file access: the root service holds the output it asks for and feeds it
//! the speed 4 times a second.
//!
//! 1. 100 % for 5 s: top speed.
//! 2. Down in steps of 3 s, 10 % above 50 % (no fan stops up there) and
//!    5 % below, until it stands; then once more from the last running step
//!    down in 1 % steps (2 s each): stop point.
//! 3. 0 % for 3 s, then up in 2 % steps (3 s each) from the stop point
//!    (a fan never starts below it) until it turns: start point.
//!
//! Pumps never go below their floor and get no stop point. A fan whose
//! speed does not follow the output is reported, not measured.

use serde::{Deserialize, Serialize};

pub const LIMIT: f64 = 90.0;
const TOP: f64 = 5.0;
const STEP: f64 = 3.0;
const FINE: f64 = 2.0;
const SPIN_UP: f64 = 2.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Characteristic {
    /// Unix seconds.
    pub measured: u64,
    pub max_rpm: u32,
    /// Lowest output at which a running fan keeps turning.
    pub stop: Option<u8>,
    /// Lowest output at which a standing fan starts.
    pub start: Option<u8>,
    /// `[%, rpm]` going down and going up.
    pub falling: Vec<(u8, u32)>,
    pub rising: Vec<(u8, u32)>,
}

impl Characteristic {
    /// Output for a speed level: `level` % of the top speed, as this fan
    /// needs it (spec §5, groups). Never below the stop point.
    pub fn output_for(&self, level: f64) -> f64 {
        if level <= 0.0 || self.max_rpm == 0 {
            return level.max(0.0);
        }
        let want = level / 100.0 * f64::from(self.max_rpm);
        let mut points: Vec<(f64, f64)> = self
            .falling
            .iter()
            .filter(|(_, r)| *r > 0)
            .map(|(p, r)| (f64::from(*p), f64::from(*r)))
            .collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        let floor = f64::from(self.stop.unwrap_or(0));
        let Some(first) = points.first().copied() else {
            return level;
        };
        if want <= first.1 {
            return first.0.max(floor);
        }
        for w in points.windows(2) {
            let ((p0, r0), (p1, r1)) = (w[0], w[1]);
            if want <= r1 {
                let f = if r1 > r0 {
                    (want - r0) / (r1 - r0)
                } else {
                    1.0
                };
                return (p0 + f * (p1 - p0)).max(floor);
            }
        }
        100.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// The speed does not follow the output: the header is probably set to
    /// DC instead of PWM in the BIOS.
    NotResponding,
    /// No speed even at full output.
    NoSpeed,
    TimedOut,
    Aborted,
    TooHot,
    /// Other programs kept the PC busy.
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Top,
    Down,
    /// Full output for 2 s, so the stopped fan turns again.
    Push,
    Fine,
    Zero,
    Up,
}

#[derive(Debug, Clone)]
pub struct Run {
    pub fan: String,
    pump_floor: Option<u8>,
    pub phase: Phase,
    pub percent: u8,
    started: f64,
    step_start: f64,
    /// Speeds of the last second of a step.
    samples: Vec<u32>,
    max_rpm: u32,
    falling: Vec<(u8, u32)>,
    rising: Vec<(u8, u32)>,
    last_running: u8,
    stop: Option<u8>,
}

pub enum Step {
    Continue,
    Done(Characteristic),
    Failed(Failure),
}

impl Run {
    /// `pump_floor`: `Some` for pumps.
    pub fn new(fan: &str, pump_floor: Option<u8>, now: f64) -> Self {
        Self {
            fan: fan.to_string(),
            pump_floor,
            phase: Phase::Top,
            percent: 100,
            started: now,
            step_start: now,
            samples: Vec::new(),
            max_rpm: 0,
            falling: Vec::new(),
            rising: Vec::new(),
            last_running: 100,
            stop: None,
        }
    }

    /// 0–100 for the progress bar.
    pub fn progress(&self, now: f64) -> u8 {
        ((now - self.started) / LIMIT * 100.0).clamp(0.0, 99.0) as u8
    }

    fn spinning(&self, rpm: u32) -> bool {
        rpm >= 50.max(self.max_rpm / 50)
    }

    fn next_step(&mut self, now: f64, percent: u8) {
        self.percent = percent;
        self.step_start = now;
        self.samples.clear();
    }

    fn done(&self, now_unix: u64) -> Step {
        Step::Done(Characteristic {
            measured: now_unix,
            max_rpm: self.max_rpm,
            stop: self.stop,
            start: if self.pump_floor.is_some() || self.stop.is_none() {
                None
            } else {
                self.rising
                    .iter()
                    .find(|(_, r)| self.spinning(*r))
                    .map(|(p, _)| *p)
            },
            falling: self.falling.clone(),
            rising: self.rising.clone(),
        })
    }

    /// One tick: `rpm` is the speed now. `unix` stamps the result.
    pub fn step(&mut self, now: f64, rpm: Option<u32>, unix: u64) -> Step {
        if now - self.started > LIMIT {
            return Step::Failed(Failure::TimedOut);
        }
        let length = match self.phase {
            Phase::Top => TOP,
            Phase::Push => SPIN_UP,
            Phase::Fine => FINE,
            _ => STEP,
        };
        let elapsed = now - self.step_start;
        if elapsed >= length - 1.0 {
            self.samples.push(rpm.unwrap_or(0));
        }
        if elapsed < length {
            return Step::Continue;
        }
        // The next step starts when this one should end: no drift from the
        // tick that notices it.
        let now = self.step_start + length;
        let avg = if self.samples.is_empty() {
            rpm.unwrap_or(0)
        } else {
            (self.samples.iter().map(|&r| u64::from(r)).sum::<u64>() / self.samples.len() as u64)
                as u32
        };
        // Whether it turns is decided by the speed at the end of the step: a
        // fan that runs down still shows speed for a while.
        let last = rpm.unwrap_or(0);
        let p = self.percent;
        match self.phase {
            Phase::Top => {
                if avg == 0 {
                    return Step::Failed(Failure::NoSpeed);
                }
                self.max_rpm = avg;
                self.falling.push((100, avg));
                self.next_step(now, 90);
                self.phase = Phase::Down;
            }
            Phase::Down => {
                self.falling.push((p, avg));
                // Half way down and the speed has hardly moved: DC header.
                if p <= 50 && f64::from(avg) > 0.9 * f64::from(self.max_rpm) {
                    return Step::Failed(Failure::NotResponding);
                }
                let floor = self.pump_floor.unwrap_or(0);
                if self.spinning(last) {
                    self.last_running = p;
                    if p <= floor {
                        // A pump at its floor, or a fan that never stops.
                        return self.done(unix);
                    }
                    let step = if p > 50 { 10 } else { 5 };
                    let next = p.saturating_sub(step).max(floor);
                    self.next_step(now, next);
                } else {
                    // It stopped: find the exact point from the last
                    // running step, after a short push to get it going.
                    self.stop = Some(self.last_running);
                    self.phase = Phase::Push;
                    self.next_step(now, 100);
                }
            }
            Phase::Push => {
                self.phase = Phase::Fine;
                self.next_step(now, self.last_running);
            }
            Phase::Fine => {
                if self.spinning(last) {
                    self.stop = Some(p);
                    if p == 0 {
                        return self.done(unix);
                    }
                    self.next_step(now, p - 1);
                } else {
                    self.phase = Phase::Zero;
                    self.next_step(now, 0);
                }
            }
            Phase::Zero => {
                self.phase = Phase::Up;
                let from = self.stop.unwrap_or(2).max(2);
                self.next_step(now, from);
            }
            Phase::Up => {
                self.rising.push((p, avg));
                if self.spinning(last) {
                    return self.done(unix);
                }
                if p >= 100 {
                    return Step::Failed(Failure::NoSpeed);
                }
                self.next_step(now, (p + 2).min(100));
            }
        }
        Step::Continue
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::fake::test_dir;
    use super::super::rig::{CPU, FakeRig, SimFan};
    use super::super::root::{Request, Root};
    use super::*;
    use serde_json::{Value, json};

    struct Pc {
        rig: FakeRig,
        root: Root<FakeRig>,
        t: f64,
    }

    impl Pc {
        fn new(name: &str, fans: Vec<SimFan>) -> Self {
            let rig = FakeRig::new(fans);
            let mut root = Root::new(rig.clone(), &test_dir(name));
            root.set_load_probe(Box::new(|| Some(0.05)));
            root.tick(0.0);
            Self { rig, root, t: 0.0 }
        }

        fn run(&mut self, seconds: f64) {
            for _ in 0..(seconds / 0.25).round() as usize {
                self.t += 0.25;
                self.rig.advance(0.25);
                self.root.tick(self.t);
            }
        }

        /// Runs until no measurement is going on; returns the seconds.
        fn until_done(&mut self) -> f64 {
            let start = self.t;
            while self.root.state() == "calibrating" {
                self.run(0.25);
                assert!(self.t - start < 400.0, "never ends");
            }
            self.t - start
        }

        fn apply(&mut self, config: Value) {
            self.root.request(Request::Apply { config }).unwrap();
        }

        fn calibrate(&mut self, fans: &[&str]) -> Result<Value, String> {
            self.root.request(Request::Calibrate {
                fans: fans.iter().map(|f| f.to_string()).collect(),
            })
        }
    }

    fn id(n: u32) -> String {
        format!("nct6687:platform/nct6687.2592:pwm{n}")
    }

    #[test]
    fn finds_start_and_stop_points_within_two_percent() {
        let fans = vec![
            SimFan::new(1, 1800.0, 18.0, 26.0),
            SimFan::new(2, 1200.0, 33.0, 41.0),
            SimFan::new(3, 2400.0, 7.0, 12.0),
            // A wide gap between stop and start: the slowest case.
            SimFan::new(4, 1500.0, 8.0, 20.0),
        ];
        let mut pc = Pc::new("cal-points", fans);
        for (n, stop, start) in [(1, 18, 26), (2, 33, 41), (3, 7, 12), (4, 8, 20)] {
            pc.calibrate(&[&id(n)]).unwrap();
            assert_eq!(pc.root.state(), "calibrating");
            let took = pc.until_done();
            assert!(took <= LIMIT, "fan {n} took {took} s");
            let c = pc
                .root
                .characteristic(&id(n))
                .cloned()
                .unwrap_or_else(|| panic!("fan {n}: {:?}", pc.root.status()["fans"]));
            let (s, a) = (i32::from(c.stop.unwrap()), i32::from(c.start.unwrap()));
            assert!((s - stop).abs() <= 2, "fan {n}: stop {s}, built in {stop}");
            assert!(
                (a - start).abs() <= 2,
                "fan {n}: start {a}, built in {start}"
            );
            let max = pc.rig.fan(&id(n)).max_rpm as i32;
            assert!(
                (c.max_rpm as i32 - max).abs() <= max / 50,
                "fan {n}: max {}",
                c.max_rpm
            );
            assert!(c.falling.len() >= 10 && !c.rising.is_empty());
        }
        assert!(pc.root.dir_has("calibration.json"));
    }

    #[test]
    fn pumps_never_go_below_their_floor() {
        let mut pump = SimFan::new(2, 3000.0, 20.0, 25.0);
        pump.pump = true;
        let mut pc = Pc::new("cal-pump", vec![pump]);
        pc.apply(json!({ "fans": { id(2): { "kind": "pump" } } }));
        pc.calibrate(&[&id(2)]).unwrap();
        let mut lowest = 255;
        while pc.root.state() == "calibrating" {
            pc.run(0.25);
            // The tick that ends it gives the pump back to the BIOS.
            if pc.root.state() == "calibrating" {
                lowest = lowest.min(pc.rig.fan(&id(2)).pwm);
            }
        }
        assert!(lowest >= 153, "pwm went down to {lowest}");
        let c = pc.root.characteristic(&id(2)).unwrap();
        assert_eq!((c.stop, c.start), (None, None));
    }

    // Edge case 23.
    #[test]
    fn a_fan_on_a_dc_header_is_reported_not_measured() {
        let mut dc = SimFan::new(1, 1500.0, 20.0, 25.0);
        dc.dc = true;
        let mut pc = Pc::new("cal-dc", vec![dc]);
        pc.calibrate(&[&id(1)]).unwrap();
        pc.until_done();
        assert!(pc.root.characteristic(&id(1)).is_none());
        assert_eq!(
            pc.root.status()["fans"][0]["calibration_failed"],
            json!("not_responding")
        );
    }

    // Edge case 16.
    #[test]
    fn an_emergency_ends_the_measurement_and_runs_everything_at_full_speed() {
        let fans = vec![
            SimFan::new(1, 1800.0, 18.0, 26.0),
            SimFan::new(2, 1500.0, 20.0, 30.0),
        ];
        let mut pc = Pc::new("cal-emergency", fans);
        pc.apply(json!({
            "profiles": [{ "id": "p", "name": "P", "controls": { id(2): { "mode": "fixed", "percent": 40 } } }],
            "profile": "p"
        }));
        pc.run(5.0);
        pc.calibrate(&[&id(1)]).unwrap();
        pc.run(20.0);
        pc.rig.with(|s| s.cpu = 97.0);
        pc.run(0.5);
        assert_eq!(pc.root.state(), "emergency");
        assert_eq!((pc.rig.fan(&id(1)).pwm, pc.rig.fan(&id(2)).pwm), (255, 255));
        assert_eq!(
            pc.root.status()["fans"][0]["calibration_failed"],
            json!("too_hot")
        );
        assert!(pc.root.status()["calibration"].is_null());
    }

    #[test]
    fn close_to_a_limit_it_stops_before_the_emergency() {
        let mut pc = Pc::new("cal-hot", vec![SimFan::new(1, 1800.0, 18.0, 26.0)]);
        pc.calibrate(&[&id(1)]).unwrap();
        pc.run(10.0);
        pc.rig.with(|s| s.cpu = 91.0);
        pc.run(0.5);
        assert_eq!(pc.root.state(), "control");
        assert_eq!(
            pc.root.status()["fans"][0]["calibration_failed"],
            json!("too_hot")
        );
    }

    #[test]
    fn abort_brings_back_the_old_values_at_once() {
        let mut pc = Pc::new("cal-abort", vec![SimFan::new(1, 1800.0, 18.0, 26.0)]);
        pc.apply(json!({
            "profiles": [{ "id": "p", "name": "P", "controls": { id(1): { "mode": "fixed", "percent": 40 } } }],
            "profile": "p",
            "fans": { id(1): { "tuning": { "min": 0, "up": 100, "down": 100, "start": 0 } } }
        }));
        pc.run(3.0);
        pc.calibrate(&[&id(1)]).unwrap();
        pc.run(3.0);
        assert_eq!(pc.rig.fan(&id(1)).pwm, 255, "measuring at full output");
        pc.root.request(Request::Abort {}).unwrap();
        pc.run(0.25);
        assert_eq!(pc.rig.fan(&id(1)).pwm, 102);
        assert_eq!(
            pc.root.status()["fans"][0]["calibration_failed"],
            json!("aborted")
        );
        assert!(pc.root.characteristic(&id(1)).is_none());
    }

    #[test]
    fn load_of_other_programs_repeats_and_then_gives_up() {
        let mut pc = Pc::new("cal-busy", vec![SimFan::new(1, 1800.0, 18.0, 26.0)]);
        pc.root.set_load_probe(Box::new(|| Some(0.9)));
        pc.calibrate(&[&id(1)]).unwrap();
        pc.until_done();
        assert_eq!(
            pc.root.status()["fans"][0]["calibration_failed"],
            json!("busy")
        );
    }

    #[test]
    fn calibrate_requests_are_checked() {
        let mut fan = SimFan::new(1, 1800.0, 18.0, 26.0);
        fan.cools = 1.0;
        let mut pc = Pc::new(
            "cal-requests",
            vec![fan, SimFan::new(2, 1500.0, 20.0, 30.0)],
        );
        assert_eq!(pc.calibrate(&[]).unwrap_err(), "unknown fan");
        assert_eq!(pc.calibrate(&["x:y:pwm1"]).unwrap_err(), "unknown fan");
        pc.calibrate(&[&id(1), &id(2)]).unwrap();
        assert_eq!(pc.calibrate(&[&id(1)]).unwrap_err(), "busy");
        assert_eq!(pc.root.status()["calibration"]["queue"], json!([id(2)]));
        // Both are measured one after the other.
        pc.until_done();
        assert!(
            pc.root.characteristic(&id(1)).is_some() && pc.root.characteristic(&id(2)).is_some()
        );
        pc.root.request(Request::Release {}).unwrap();
        assert_eq!(pc.calibrate(&[&id(1)]).unwrap_err(), "busy");
    }

    #[test]
    fn in_a_group_the_same_value_means_the_same_speed_level() {
        // Two fans whose speed follows the output differently. 80 % is a
        // level both reach above their stop points.
        let mut b = SimFan::new(2, 1000.0, 35.0, 42.0);
        b.base = 0.4;
        let fans = vec![SimFan::new(1, 2000.0, 15.0, 22.0), b];
        let mut pc = Pc::new("cal-group", fans);
        pc.calibrate(&[&id(1), &id(2)]).unwrap();
        pc.until_done();
        pc.apply(json!({
            "groups": [{ "id": "front", "name": "Front", "tuning": { "min": 0, "up": 100, "down": 100, "start": 0 } }],
            "fans": { id(1): { "group": "front" }, id(2): { "group": "front" } },
            "profiles": [{ "id": "p", "name": "P", "controls": { "group:front": { "mode": "fixed", "percent": 80 } } }],
            "profile": "p"
        }));
        pc.run(6.0);
        let (a, b) = (pc.rig.fan(&id(1)), pc.rig.fan(&id(2)));
        let (ra, rb) = (a.rpm / a.max_rpm, b.rpm / b.max_rpm);
        assert!(a.pwm != b.pwm, "different outputs: {} {}", a.pwm, b.pwm);
        assert!(
            (ra - 0.8).abs() < 0.05 && (rb - 0.8).abs() < 0.05,
            "speed levels {ra:.2} {rb:.2}"
        );
    }

    #[test]
    fn output_for_a_level_follows_the_table() {
        let c = Characteristic {
            measured: 0,
            max_rpm: 2000,
            stop: Some(20),
            start: Some(28),
            falling: vec![(100, 2000), (80, 1600), (50, 1000), (20, 400), (15, 0)],
            rising: vec![],
        };
        assert_eq!(c.output_for(0.0), 0.0);
        assert_eq!(c.output_for(50.0), 50.0);
        assert_eq!(c.output_for(65.0), 65.0);
        assert_eq!(c.output_for(5.0), 20.0, "never below the stop point");
        assert_eq!(c.output_for(100.0), 100.0);
        let _ = CPU;
    }
}
