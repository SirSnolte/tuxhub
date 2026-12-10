//! The root service of fan control (`tuxhub-systems-helper fans`), without
//! socket and clock: requests in, one tick every 250 ms, files in its state
//! folder (`/var/lib/tuxhub-systems-fans`):
//!
//! ```text
//! config.json     the configuration that counts (spec §6)
//! original.json   state of every fan before Systems first took it over
//! state.json      {"released": bool}: stays released after a reboot
//! ```

use super::backend::{FanBackend, Original, to_pwm};
use super::calibrate::{Characteristic, Failure, Run, Step};
use super::config::Config;
use super::engine::{Engine, FanInput, Input, Output, Roles};
use super::model::{Fan, Inventory};
use super::roles::sources;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

pub const PROTOCOL: u32 = 1;
/// Largest request, and largest configuration.
pub const MAX_REQUEST: usize = 256 * 1024;
/// Writes in a row that may fail before a fan goes back to the BIOS.
pub const WRITE_FAILURES: u32 = 3;
/// Messages kept for `fans.status`.
const MESSAGES: usize = 20;

/// Everything the root service can do (spec §7).
#[derive(Debug, Deserialize)]
#[serde(tag = "command", deny_unknown_fields)]
pub enum Request {
    #[serde(rename = "fans.status")]
    Status {},
    #[serde(rename = "fans.apply")]
    Apply { config: Value },
    #[serde(rename = "fans.profile")]
    Profile { name: String },
    #[serde(rename = "fans.hold")]
    Hold {
        fan: String,
        percent: u8,
        seconds: u32,
    },
    #[serde(rename = "fans.release")]
    Release {},
    #[serde(rename = "fans.take")]
    Take {},
    #[serde(rename = "fans.calibrate")]
    Calibrate { fans: Vec<String> },
    #[serde(rename = "fans.abort")]
    Abort {},
}

/// At most this many fans in one measuring run.
pub const MAX_CALIBRATE: usize = 32;
/// Measuring stops this many °C below an emergency limit.
pub const CALIBRATE_MARGIN: f64 = 5.0;
/// Load of other programs (0–1) that spoils a measurement.
pub const BUSY: f64 = 0.5;

/// Processor load (0–1) since the last call, from `/proc/stat`.
pub type LoadProbe = Box<dyn FnMut() -> Option<f64> + Send>;

pub fn proc_load() -> LoadProbe {
    let mut last: Option<(u64, u64)> = None;
    Box::new(move || {
        let text = std::fs::read_to_string("/proc/stat").ok()?;
        let cpu: Vec<u64> = text
            .lines()
            .next()?
            .split_whitespace()
            .skip(1)
            .filter_map(|v| v.parse().ok())
            .collect();
        let idle = cpu.get(3)? + cpu.get(4).unwrap_or(&0);
        let total: u64 = cpu.iter().sum();
        let before = last.replace((idle, total));
        let (i0, t0) = before?;
        let dt = total.saturating_sub(t0);
        (dt > 0).then(|| 1.0 - idle.saturating_sub(i0) as f64 / dt as f64)
    })
}

struct Calibrating {
    queue: std::collections::VecDeque<String>,
    run: Run,
    retries: u8,
    /// Outputs of the other fans when it started: they stay or go up.
    others: BTreeMap<String, u8>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    released: bool,
}

pub fn write_atomic(path: &Path, content: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid path"))?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

fn save_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    text.push('\n');
    write_atomic(path, text.as_bytes())
}

/// Reads `original.json`. `Err`: the file exists but is broken.
fn load_originals(dir: &Path) -> Result<BTreeMap<String, Original>, ()> {
    match std::fs::read_to_string(dir.join("original.json")) {
        Ok(text) => serde_json::from_str(&text).map_err(|_| ()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(_) => Err(()),
    }
}

/// Gives every fan back (`fans-restore`, runs after every end of the
/// service, also after a crash or SIGKILL). Fans without a usable original
/// state run at full speed (spec §8.2, §12.18). Returns what happened.
pub fn restore_all<B: FanBackend>(backend: &mut B, dir: &Path) -> Vec<String> {
    let mut report = Vec::new();
    let inventory = backend.scan();
    match load_originals(dir) {
        Ok(originals) => {
            for (id, original) in &originals {
                let Some(fan) = inventory.fan(id) else {
                    continue;
                };
                if !backend.controls(fan) {
                    continue;
                }
                if backend.restore(fan, original).is_err() && backend.full(fan).is_err() {
                    report.push(format!("could not give back {id}"));
                }
            }
        }
        Err(()) => {
            report.push("original.json is broken: all fans at full speed".into());
            let fans: Vec<&Fan> = inventory
                .fans
                .iter()
                .filter(|f| backend.controls(f))
                .collect();
            for fan in fans {
                if backend.full(fan).is_err() {
                    report.push(format!("could not set {} to full speed", fan.id));
                }
            }
        }
    }
    report
}

pub struct Root<B: FanBackend> {
    backend: B,
    dir: PathBuf,
    pub config: Config,
    engine: Engine,
    released: bool,
    /// Fan → (percent, until).
    holds: BTreeMap<String, (u8, f64)>,
    /// Fans Systems sets right now.
    taken: BTreeSet<String>,
    originals: BTreeMap<String, Original>,
    /// `original.json` could not be read: never take over.
    originals_broken: bool,
    failures: BTreeMap<String, u32>,
    /// Given back after write errors, until the next `fans.take`.
    given_up: BTreeSet<String>,
    written: BTreeMap<String, u8>,
    inventory: Inventory,
    output: Output,
    messages: Vec<String>,
    now: f64,
    calibrating: Option<Calibrating>,
    characteristics: BTreeMap<String, Characteristic>,
    /// Why the last measurement of a fan gave no result.
    calibration_failures: BTreeMap<String, Failure>,
    load: LoadProbe,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl<B: FanBackend> Root<B> {
    pub fn new(backend: B, dir: &Path) -> Self {
        let mut messages = Vec::new();
        // Without a valid configuration nothing is taken over (spec §8.2).
        let config = match std::fs::read_to_string(dir.join("config.json")) {
            Ok(text) => Config::parse(&text).unwrap_or_else(|(f, m)| {
                messages.push(format!(
                    "config.json is invalid ({f}: {m}); nothing is controlled"
                ));
                Config::default()
            }),
            Err(_) => Config::default(),
        };
        let saved: Saved = std::fs::read_to_string(dir.join("state.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let (originals, originals_broken) = match load_originals(dir) {
            Ok(o) => (o, false),
            Err(()) => {
                messages.push("original.json is broken; nothing is controlled".into());
                (BTreeMap::new(), true)
            }
        };
        Self {
            backend,
            dir: dir.to_path_buf(),
            config,
            engine: Engine::default(),
            released: saved.released,
            holds: BTreeMap::new(),
            taken: BTreeSet::new(),
            originals,
            originals_broken,
            failures: BTreeMap::new(),
            given_up: BTreeSet::new(),
            written: BTreeMap::new(),
            inventory: Inventory::default(),
            output: Output::default(),
            messages,
            now: 0.0,
            calibrating: None,
            characteristics: std::fs::read_to_string(dir.join("calibration.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default(),
            calibration_failures: BTreeMap::new(),
            load: proc_load(),
        }
    }

    /// Replaces the load probe (tests, the optimizer's own load).
    pub fn set_load_probe(&mut self, probe: LoadProbe) {
        self.load = probe;
    }

    #[cfg(test)]
    pub fn dir_has(&self, name: &str) -> bool {
        self.dir.join(name).exists()
    }

    pub fn characteristic(&self, fan: &str) -> Option<&Characteristic> {
        self.characteristics.get(fan)
    }

    fn end_run(&mut self, fan: String, result: Result<Characteristic, Failure>) {
        // Back to its control at once, not along the ramp.
        self.engine.jump(&fan);
        match result {
            Ok(c) => {
                self.calibration_failures.remove(&fan);
                self.characteristics.insert(fan, c);
                if let Err(e) = save_json(&self.dir.join("calibration.json"), &self.characteristics)
                {
                    self.message(format!("could not save the measurement: {e}"));
                }
            }
            Err(f) => {
                self.calibration_failures.insert(fan, f);
            }
        }
    }

    /// Moves the measurement on; returns the output for the fan under test.
    fn calibrate_step(
        &mut self,
        roles: &Roles,
        sensors: &BTreeMap<String, Option<f64>>,
    ) -> Option<(String, u8)> {
        let mut cal = self.calibrating.take()?;
        let limits = self.config.safety.clamped();
        let hot = [
            (&roles.cpu, limits.cpu),
            (&roles.gpu, limits.gpu),
            (&roles.water, limits.water),
        ]
        .iter()
        .any(|(id, limit)| {
            id.as_ref()
                .and_then(|id| sensors.get(id).copied().flatten())
                .is_some_and(|t| t >= limit - CALIBRATE_MARGIN)
        });
        // Edge case 16: an emergency (or getting close) ends it at once.
        if hot || self.engine.emergency() {
            let fans = std::iter::once(cal.run.fan.clone()).chain(cal.queue.drain(..));
            for fan in fans.collect::<Vec<_>>() {
                self.end_run(fan, Err(Failure::TooHot));
            }
            return None;
        }
        if (self.load)().is_some_and(|l| l > BUSY) {
            if cal.retries >= 2 {
                let fan = cal.run.fan.clone();
                self.end_run(fan, Err(Failure::Busy));
                return self.next_run(cal);
            }
            cal.retries += 1;
            cal.run = Run::new(&cal.run.fan, self.pump_floor(&cal.run.fan), self.now);
        }
        let rpm = self.inventory.fan(&cal.run.fan).and_then(|f| f.rpm);
        match cal.run.step(self.now, rpm, unix_now()) {
            Step::Continue => {
                let out = (cal.run.fan.clone(), cal.run.percent);
                self.calibrating = Some(cal);
                Some(out)
            }
            Step::Done(c) => {
                let fan = cal.run.fan.clone();
                self.end_run(fan, Ok(c));
                self.next_run(cal)
            }
            Step::Failed(f) => {
                let fan = cal.run.fan.clone();
                self.end_run(fan, Err(f));
                self.next_run(cal)
            }
        }
    }

    fn next_run(&mut self, mut cal: Calibrating) -> Option<(String, u8)> {
        let fan = cal.queue.pop_front()?;
        cal.run = Run::new(&fan, self.pump_floor(&fan), self.now);
        cal.retries = 0;
        let out = (fan, cal.run.percent);
        self.calibrating = Some(cal);
        Some(out)
    }

    fn pump_floor(&self, fan: &str) -> Option<u8> {
        let pump = match self.config.fans.get(fan) {
            Some(e) => e.kind == super::config::Kind::Pump,
            None => self.inventory.fan(fan).is_some_and(|f| f.pump),
        };
        pump.then(|| self.config.safety.clamped().pump_floor)
    }

    fn message(&mut self, text: String) {
        eprintln!("{text}");
        self.messages.push(text);
        if self.messages.len() > MESSAGES {
            self.messages.remove(0);
        }
    }

    fn controllable(&self, fan: &Fan) -> bool {
        self.backend.controls(fan)
            && !self.released
            && !self.originals_broken
            && !self.given_up.contains(&fan.id)
    }

    /// Gives one fan back to BIOS or card.
    fn give_back(&mut self, fan: &Fan) {
        self.taken.remove(&fan.id);
        self.written.remove(&fan.id);
        let result = match self.originals.get(&fan.id) {
            Some(o) => self.backend.restore(fan, o),
            None => self.backend.full(fan),
        };
        if result.is_err() && self.backend.full(fan).is_err() {
            self.message(format!("could not give back {}", fan.id));
        }
    }

    fn give_back_all(&mut self) {
        let fans: Vec<Fan> = self
            .inventory
            .fans
            .iter()
            .filter(|f| self.taken.contains(&f.id))
            .cloned()
            .collect();
        for fan in &fans {
            self.give_back(fan);
        }
        self.taken.clear();
    }

    /// Takes a fan over; first stores how it was.
    fn take_over(&mut self, fan: &Fan) -> io::Result<()> {
        if !self.originals.contains_key(&fan.id) {
            self.originals
                .insert(fan.id.clone(), self.backend.snapshot(fan));
            save_json(&self.dir.join("original.json"), &self.originals)?;
        }
        self.backend.take(fan)?;
        self.taken.insert(fan.id.clone());
        Ok(())
    }

    /// One pass of the control loop (spec §8.1).
    pub fn tick(&mut self, now: f64) {
        self.now = now;
        self.holds.retain(|_, (_, until)| *until > now);
        self.inventory = self.backend.scan();
        // Edge case 5: a fan that is gone is forgotten without writing.
        let present: BTreeSet<String> = self.inventory.fans.iter().map(|f| f.id.clone()).collect();
        self.taken.retain(|id| present.contains(id));
        self.written.retain(|id, _| present.contains(id));

        let sensors: BTreeMap<String, Option<f64>> = self
            .inventory
            .sensors
            .iter()
            .map(|s| (s.id.clone(), s.celsius))
            .collect();
        let roles = {
            let src = sources(&self.inventory.sensors);
            let role = |r: &str| src.iter().find(|s| s.role == r).map(|s| s.sensor.clone());
            Roles {
                cpu: role("cpu"),
                gpu: role("gpu"),
                water: role("water"),
            }
        };
        let fans: Vec<FanInput> = self
            .inventory
            .fans
            .iter()
            .map(|f| FanInput {
                id: f.id.clone(),
                controllable: self.controllable(f),
                tach: f.rpm.is_some(),
                rpm: f.rpm,
                current: f.percent,
            })
            .collect();
        let mut holds: BTreeMap<String, u8> = self
            .holds
            .iter()
            .map(|(k, (p, _))| (k.clone(), *p))
            .collect();
        // The fan under test gets what the measurement asks for.
        let testing = self.calibrate_step(&roles, &sensors);
        if let Some((fan, percent)) = &testing {
            holds.insert(fan.clone(), *percent);
        }
        let input = Input {
            now,
            sensors: &sensors,
            fans: &fans,
            roles: &roles,
            holds: &holds,
        };
        self.output = self.engine.tick(&self.config, &input);
        // While measuring, the other fans keep their output or more.
        if let Some(cal) = &self.calibrating {
            for o in &mut self.output.fans {
                if Some(&o.id) != testing.as_ref().map(|(f, _)| f)
                    && let (Some(p), Some(min)) = (o.percent, cal.others.get(&o.id))
                {
                    o.percent = Some(p.max(*min));
                }
            }
        }

        let decisions: Vec<(Fan, Option<u8>)> = self
            .output
            .fans
            .iter()
            .filter_map(|o| Some((self.inventory.fan(&o.id)?.clone(), o.percent)))
            .collect();
        for (fan, percent) in decisions {
            let Some(percent) = percent else {
                if self.taken.contains(&fan.id) {
                    self.give_back(&fan);
                }
                continue;
            };
            // In a group every fan turns the same value into the same
            // speed level, through its own characteristic (spec §5).
            let in_group = self
                .config
                .fans
                .get(&fan.id)
                .is_some_and(|e| e.group.is_some());
            let measuring = testing.as_ref().is_some_and(|(f, _)| f == &fan.id);
            let percent = match self.characteristics.get(&fan.id) {
                Some(c) if in_group && !measuring && percent < 100 => {
                    c.output_for(f64::from(percent)).round().clamp(0.0, 100.0) as u8
                }
                _ => percent,
            };
            let pwm = to_pwm(percent);
            // Only changed values are written (spec §8.1.6).
            if self.taken.contains(&fan.id) && self.written.get(&fan.id) == Some(&pwm) {
                continue;
            }
            let result = if self.taken.contains(&fan.id) {
                Ok(())
            } else {
                self.take_over(&fan)
            }
            .and_then(|()| self.backend.write(&fan, pwm));
            match result {
                Ok(()) => {
                    self.failures.remove(&fan.id);
                    self.written.insert(fan.id.clone(), pwm);
                }
                Err(e) => {
                    let n = self.failures.entry(fan.id.clone()).or_default();
                    *n += 1;
                    if *n >= WRITE_FAILURES {
                        self.failures.remove(&fan.id);
                        self.given_up.insert(fan.id.clone());
                        self.give_back(&fan);
                        self.message(format!(
                            "{}: writing failed 3 times ({e}); given back",
                            fan.id
                        ));
                    }
                }
            }
        }
    }

    pub fn state(&self) -> &'static str {
        if self.released {
            "released"
        } else if self.output.emergency {
            "emergency"
        } else if self.calibrating.is_some() {
            "calibrating"
        } else {
            "control"
        }
    }

    pub fn status(&self) -> Value {
        let fans: Vec<Value> = self
            .inventory
            .fans
            .iter()
            .map(|f| {
                let out = self.output.fans.iter().find(|o| o.id == f.id);
                let mut v = json!(f);
                v["controllable"] = json!(self.backend.controls(f));
                v["taken"] = json!(self.taken.contains(&f.id));
                v["output"] = json!(out.and_then(|o| o.percent));
                v["reason"] = json!(out.map(|o| o.reason));
                v["given_up"] = json!(self.given_up.contains(&f.id));
                v["characteristic"] = json!(self.characteristics.get(&f.id));
                v["calibration_failed"] = json!(self.calibration_failures.get(&f.id));
                v
            })
            .collect();
        json!({
            "protocol": PROTOCOL,
            "version": env!("CARGO_PKG_VERSION"),
            "backends": ["hwmon"],
            "state": self.state(),
            "profile": self.config.profile,
            "fans": fans,
            "sensors": self.inventory.sensors,
            "sources": sources(&self.inventory.sensors),
            "warnings": self.output.warnings,
            "messages": self.messages,
            "setup": std::fs::read_to_string(self.dir.join("setup.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok()),
            "calibration": self.calibrating.as_ref().map(|c| json!({
                "fan": c.run.fan,
                "phase": c.run.phase,
                "percent": c.run.percent,
                "progress": c.run.progress(self.now),
                "queue": c.queue,
            })),
            "config": self.config,
        })
    }

    /// References of a new configuration must exist: sensors now, fans now
    /// or in the configuration that runs (a driver can be away for a while).
    fn check_references(&self, config: &Config) -> Result<(), String> {
        let sensors: BTreeSet<&str> = self
            .inventory
            .sensors
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        let mut fans: BTreeSet<&str> = self.inventory.fans.iter().map(|f| f.id.as_str()).collect();
        fans.extend(self.config.fans.keys().map(String::as_str));
        for p in &self.config.profiles {
            fans.extend(p.controls.keys().map(String::as_str));
        }
        for c in &config.curves {
            use super::config::CurveKind as K;
            let used: Vec<&str> = match &c.kind {
                K::Graph { source, .. } | K::Linear { source, .. } | K::Trigger { source, .. } => {
                    source.sensors()
                }
                _ => Vec::new(),
            };
            if let Some(s) = used.iter().find(|s| !sensors.contains(*s)) {
                return Err(format!(
                    "invalid config: curves.{}: unknown sensor {s:?}",
                    c.id
                ));
            }
            if let K::Follow { fan, .. } = &c.kind
                && !fans.contains(fan.as_str())
            {
                return Err(format!("invalid config: curves.{}: unknown fan", c.id));
            }
        }
        for p in &config.profiles {
            for key in p.controls.keys().filter(|k| !k.starts_with("group:")) {
                if !fans.contains(key.as_str()) {
                    return Err(format!(
                        "invalid config: profiles.{}: unknown fan {key:?}",
                        p.id
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn request(&mut self, request: Request) -> Result<Value, String> {
        match request {
            Request::Status {} => Ok(self.status()),
            Request::Apply { config } => {
                let text = config.to_string();
                let config =
                    Config::parse(&text).map_err(|(f, m)| format!("invalid config: {f}: {m}"))?;
                self.check_references(&config)?;
                save_json(&self.dir.join("config.json"), &config).map_err(|e| e.to_string())?;
                self.config = config;
                Ok(json!(true))
            }
            Request::Profile { name } => {
                if !self.config.profiles.iter().any(|p| p.id == name) {
                    return Err("unknown profile".into());
                }
                self.config.profile = name;
                save_json(&self.dir.join("config.json"), &self.config)
                    .map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
            Request::Hold {
                fan,
                percent,
                seconds,
            } => {
                let known = self
                    .inventory
                    .fan(&fan)
                    .is_some_and(|f| self.controllable(f));
                if percent > 100 || !(1..=600).contains(&seconds) || !known {
                    return Err("invalid".into());
                }
                self.holds
                    .insert(fan, (percent, self.now + f64::from(seconds)));
                Ok(json!(true))
            }
            Request::Release {} => {
                if let Some(mut cal) = self.calibrating.take() {
                    let fans = std::iter::once(cal.run.fan.clone()).chain(cal.queue.drain(..));
                    for fan in fans.collect::<Vec<_>>() {
                        self.end_run(fan, Err(Failure::Aborted));
                    }
                }
                self.released = true;
                self.holds.clear();
                self.give_back_all();
                save_json(&self.dir.join("state.json"), &Saved { released: true })
                    .map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
            Request::Calibrate { fans } => {
                if self.calibrating.is_some() {
                    return Err("busy".into());
                }
                if self.state() != "control" {
                    return Err("busy".into());
                }
                let ok = |id: &String| {
                    self.inventory
                        .fan(id)
                        .is_some_and(|f| self.controllable(f) && f.rpm.is_some())
                };
                if fans.is_empty() || fans.len() > MAX_CALIBRATE || !fans.iter().all(ok) {
                    return Err("unknown fan".into());
                }
                let others = self
                    .output
                    .fans
                    .iter()
                    .filter_map(|o| Some((o.id.clone(), o.percent?)))
                    .collect();
                let mut queue: std::collections::VecDeque<String> = fans.into_iter().collect();
                let first = queue.pop_front().expect("not empty");
                self.calibrating = Some(Calibrating {
                    run: Run::new(&first, self.pump_floor(&first), self.now),
                    queue,
                    retries: 0,
                    others,
                });
                // A fresh load reading: the first one only sets the start.
                let _ = (self.load)();
                Ok(json!(true))
            }
            Request::Abort {} => {
                if let Some(mut cal) = self.calibrating.take() {
                    let fans = std::iter::once(cal.run.fan.clone()).chain(cal.queue.drain(..));
                    for fan in fans.collect::<Vec<_>>() {
                        self.end_run(fan, Err(Failure::Aborted));
                    }
                }
                Ok(json!(true))
            }
            Request::Take {} => {
                self.released = false;
                self.given_up.clear();
                save_json(&self.dir.join("state.json"), &Saved { released: false })
                    .map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
        }
    }

    /// Normal end: everything back to BIOS and card.
    pub fn shutdown(&mut self) {
        self.inventory = self.backend.scan();
        self.give_back_all();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::backend::Hwmon;
    use super::super::fake::{Chip, FakeSys, test_dir};
    use super::*;

    const FAN1: &str = "nct6687:platform/nct6687.2592:pwm1";
    const CPU: &str = "coretemp:platform/coretemp.0:temp1";

    struct Pc {
        sys: FakeSys,
        board: Chip,
        cpu: Chip,
        state: PathBuf,
    }

    fn pc(name: &str) -> Pc {
        let dir = test_dir(name);
        let mut sys = FakeSys::new(&dir.join("sys"));
        let board = sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")));
        board.fan(1, 900, 120, 5).fan(2, 700, 90, 5);
        let cpu = sys.chip("coretemp", Some(("platform/coretemp.0", "platform")));
        cpu.temp(1, 50000, Some("Package id 0"));
        Pc {
            sys,
            board,
            cpu,
            state: dir.join("state"),
        }
    }

    impl Pc {
        fn root(&self) -> Root<Hwmon> {
            Root::new(Hwmon::new(&self.sys.root), &self.state)
        }

        fn get(&self, name: &str) -> String {
            std::fs::read_to_string(self.board.dir.join(name))
                .unwrap()
                .trim()
                .to_string()
        }
    }

    fn apply(root: &mut Root<Hwmon>, config: Value) -> Result<Value, String> {
        root.request(Request::Apply { config })
    }

    fn fixed(percent: u8) -> Value {
        json!({ "profiles": [{ "id": "p", "name": "P", "controls": { FAN1: { "mode": "fixed", "percent": percent } } }],
                "profile": "p",
                "fans": { FAN1: { "tuning": { "min": 0, "up": 100, "down": 100, "start": 0 } } } })
    }

    fn ticks(root: &mut Root<Hwmon>, from: f64, n: usize) -> f64 {
        let mut t = from;
        for _ in 0..n {
            root.tick(t);
            t += 0.25;
        }
        t
    }

    #[test]
    fn without_configuration_nothing_is_taken() {
        let p = pc("root-none");
        let mut root = p.root();
        ticks(&mut root, 0.0, 4);
        assert_eq!(
            (p.get("pwm1_enable"), p.get("pwm1")),
            ("5".into(), "120".into())
        );
        assert!(!p.state.join("original.json").exists());
        assert_eq!(root.state(), "control");
    }

    #[test]
    fn a_fixed_value_takes_over_and_bios_gives_back() {
        let p = pc("root-fixed");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        let t = ticks(&mut root, 0.25, 4);
        assert_eq!(
            (p.get("pwm1_enable"), p.get("pwm1")),
            ("1".into(), "102".into())
        );
        assert_eq!(
            p.get("pwm2_enable"),
            "5",
            "the other fan stays with the BIOS"
        );
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(p.state.join("original.json")).unwrap())
                .unwrap();
        assert_eq!(saved[FAN1], json!({ "enable": 5, "pwm": 120 }));
        // Back to BIOS: the original comes back.
        apply(&mut root, json!({})).unwrap();
        ticks(&mut root, t, 1);
        assert_eq!(
            (p.get("pwm1_enable"), p.get("pwm1")),
            ("5".into(), "120".into())
        );
    }

    #[test]
    fn release_gives_everything_back_and_survives_a_restart() {
        let p = pc("root-release");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        ticks(&mut root, 0.25, 4);
        root.request(Request::Release {}).unwrap();
        assert_eq!(
            (p.get("pwm1_enable"), p.get("pwm1")),
            ("5".into(), "120".into())
        );
        ticks(&mut root, 2.0, 4);
        assert_eq!(p.get("pwm1_enable"), "5");
        assert_eq!(root.state(), "released");
        // After a reboot it stays released …
        let mut again = p.root();
        ticks(&mut again, 0.0, 4);
        assert_eq!(
            (p.get("pwm1_enable"), again.state()),
            ("5".into(), "released")
        );
        // … until it is taken again.
        again.request(Request::Take {}).unwrap();
        ticks(&mut again, 1.0, 2);
        assert_eq!(p.get("pwm1"), "102");
    }

    #[test]
    fn only_changed_values_are_written() {
        let p = pc("root-changed");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        ticks(&mut root, 0.25, 2);
        // Someone else writes; Systems does not fight a value it already set …
        std::fs::write(p.board.dir.join("pwm1"), "7\n").unwrap();
        ticks(&mut root, 1.0, 2);
        assert_eq!(p.get("pwm1"), "7");
        // … but writes again when its own value changes.
        apply(&mut root, fixed(60)).unwrap();
        ticks(&mut root, 2.0, 2);
        assert_eq!(p.get("pwm1"), "153");
    }

    #[test]
    fn three_failed_writes_give_the_fan_back() {
        let p = pc("root-failures");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        ticks(&mut root, 0.25, 2);
        // Writing breaks: pwm1 becomes a folder.
        std::fs::remove_file(p.board.dir.join("pwm1")).unwrap();
        std::fs::create_dir(p.board.dir.join("pwm1")).unwrap();
        apply(&mut root, fixed(70)).unwrap();
        ticks(&mut root, 1.0, 3);
        assert_eq!(p.get("pwm1_enable"), "5", "back to the BIOS");
        let status = root.status();
        assert!(
            status["messages"][0]
                .as_str()
                .unwrap()
                .contains("writing failed 3 times")
        );
        assert_eq!(status["fans"][0]["given_up"], json!(true));
    }

    // Edge case 5.
    #[test]
    fn a_driver_that_goes_away_is_not_written() {
        let p = pc("root-gone");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        ticks(&mut root, 0.25, 2);
        p.sys.unload(&p.board);
        ticks(&mut root, 1.0, 8);
        assert!(!p.board.dir.exists());
        assert_eq!(root.status()["fans"], json!([]));
        assert!(root.status()["messages"].as_array().unwrap().is_empty());
    }

    #[test]
    fn invalid_configurations_keep_the_old_one() {
        let p = pc("root-invalid");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        let err = apply(&mut root, json!({ "fans": {}, "extra": 1 })).unwrap_err();
        assert!(err.starts_with("invalid config: config"), "{err}");
        let err = apply(&mut root, json!({ "curves": [{ "id": "c", "name": "C", "type": "graph", "source": "x:y:temp1", "points": [[30, 20], [60, 80]] }] })).unwrap_err();
        assert!(err.contains("unknown sensor"), "{err}");
        let err = apply(&mut root, json!({ "profiles": [{ "id": "p", "name": "P", "controls": { "it87:platform/x:pwm9": { "mode": "bios" } } }], "profile": "p" })).unwrap_err();
        assert!(err.contains("unknown fan"), "{err}");
        assert_eq!(root.config.profile, "p");
        let on_disk =
            Config::parse(&std::fs::read_to_string(p.state.join("config.json")).unwrap()).unwrap();
        assert_eq!(on_disk, root.config);
    }

    #[test]
    fn a_curve_follows_the_temperature() {
        let p = pc("root-curve");
        let mut root = p.root();
        root.tick(0.0);
        apply(
            &mut root,
            json!({
                "curves": [{ "id": "cpu", "name": "CPU", "type": "graph", "source": CPU, "points": [[40, 20], [80, 100]], "hysteresis": 0 }],
                "profiles": [{ "id": "p", "name": "P", "controls": { FAN1: { "mode": "curve", "curve": "cpu" } } }],
                "profile": "p",
                "fans": { FAN1: { "tuning": { "min": 0, "up": 100, "down": 100, "start": 0 } } }
            }),
        )
        .unwrap();
        ticks(&mut root, 0.25, 4);
        assert_eq!(p.get("pwm1"), to_pwm(40).to_string());
        p.cpu.temp(1, 70000, Some("Package id 0"));
        ticks(&mut root, 1.25, 4);
        assert_eq!(p.get("pwm1"), to_pwm(80).to_string());
    }

    #[test]
    fn profile_and_hold_requests() {
        let p = pc("root-profile");
        let mut root = p.root();
        root.tick(0.0);
        let mut config = fixed(40);
        config["profiles"].as_array_mut().unwrap().push(json!({ "id": "quiet", "name": "Q", "controls": { FAN1: { "mode": "fixed", "percent": 20 } } }));
        apply(&mut root, config).unwrap();
        assert_eq!(
            root.request(Request::Profile { name: "x".into() })
                .unwrap_err(),
            "unknown profile"
        );
        root.request(Request::Profile {
            name: "quiet".into(),
        })
        .unwrap();
        ticks(&mut root, 0.25, 4);
        assert_eq!(p.get("pwm1"), to_pwm(20).to_string());
        for bad in [
            (FAN1, 101, 5),
            (FAN1, 50, 0),
            (FAN1, 50, 601),
            ("x:y:pwm1", 50, 5),
        ] {
            let r = root.request(Request::Hold {
                fan: bad.0.into(),
                percent: bad.1,
                seconds: bad.2,
            });
            assert_eq!(r.unwrap_err(), "invalid", "{bad:?}");
        }
        root.request(Request::Hold {
            fan: FAN1.into(),
            percent: 100,
            seconds: 5,
        })
        .unwrap();
        let t = ticks(&mut root, 1.25, 2);
        assert_eq!(p.get("pwm1"), "255");
        ticks(&mut root, t + 5.0, 2);
        assert_eq!(
            p.get("pwm1"),
            to_pwm(20).to_string(),
            "after the hold back to the profile"
        );
        // The profile is stored.
        assert_eq!(p.root().config.profile, "quiet");
    }

    #[test]
    fn fans_restore_brings_back_the_originals() {
        let p = pc("root-restore");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        ticks(&mut root, 0.25, 2);
        drop(root); // as if killed: nothing given back yet
        assert_eq!(p.get("pwm1_enable"), "1");
        let report = restore_all(&mut Hwmon::new(&p.sys.root), &p.state);
        assert!(report.is_empty(), "{report:?}");
        assert_eq!(
            (p.get("pwm1_enable"), p.get("pwm1")),
            ("5".into(), "120".into())
        );
    }

    // Edge case 18.
    #[test]
    fn a_broken_original_file_means_full_speed_and_no_control() {
        let p = pc("root-broken");
        std::fs::create_dir_all(&p.state).unwrap();
        std::fs::write(p.state.join("original.json"), "{ broken").unwrap();
        let report = restore_all(&mut Hwmon::new(&p.sys.root), &p.state);
        assert_eq!(report, ["original.json is broken: all fans at full speed"]);
        assert_eq!(
            (p.get("pwm1_enable"), p.get("pwm1")),
            ("1".into(), "255".into())
        );
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        ticks(&mut root, 0.25, 4);
        assert_eq!(p.get("pwm1"), "255", "nothing is controlled");
        assert!(
            root.status()["messages"][0]
                .as_str()
                .unwrap()
                .contains("original.json is broken")
        );
    }

    #[test]
    fn shutdown_gives_back() {
        let p = pc("root-shutdown");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        ticks(&mut root, 0.25, 2);
        root.shutdown();
        assert_eq!(
            (p.get("pwm1_enable"), p.get("pwm1")),
            ("5".into(), "120".into())
        );
    }

    #[test]
    fn emergency_shows_in_the_state() {
        let p = pc("root-emergency");
        let mut root = p.root();
        root.tick(0.0);
        apply(&mut root, fixed(40)).unwrap();
        p.cpu.temp(1, 97000, Some("Package id 0"));
        ticks(&mut root, 0.25, 2);
        assert_eq!((root.state(), p.get("pwm1")), ("emergency", "255".into()));
        // Spec §8.4: an emergency sets every fan Systems can set, also those
        // otherwise left to the BIOS.
        assert_eq!(p.get("pwm2"), "255");
    }
}
