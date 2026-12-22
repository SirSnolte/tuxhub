//! The form of an automation in `automations.json`. Everything is checked
//! strictly: unknown types, fields and values are refused.
//!
//! ```json
//! {"id": "backup-saves", "name": "Back up saves", "enabled": true,
//!  "when": {"triggers": [{"type": "program", "program": "game", "event": "exited"}],
//!           "conditions": [{"type": "time", "from": "18:00", "to": "23:00"}],
//!           "actions": [{"type": "run_file", "file": "backup.sh"}]}}
//! ```

use crate::config::{Document, valid_id};
use crate::live::{Failure, on_field};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_LIST: usize = 32;
const MAX_DEPTH: usize = 4;
const MAX_TEXT: usize = 1000;
pub const MAX_AUTOMATIONS: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Automation {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Id of the ready-made property it was created from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    /// Program or hardware page that shows it: `prog:<id>` or `hw:<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    /// When something happens, then do something.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    /// While the conditions hold, keep a state; it is undone afterwards.
    #[serde(default, rename = "while", skip_serializing_if = "Option::is_none")]
    pub hold: Option<While>,
}

impl Automation {
    /// Whether it depends on what the service measures, so that measuring
    /// rarely would delay it.
    pub fn awaits(&self) -> bool {
        let measured = |t: &Trigger| {
            !matches!(
                t,
                Trigger::Schedule { .. } | Trigger::Login {} | Trigger::Manual {}
            )
        };
        self.enabled
            && (self.hold.is_some()
                || (self.when.as_ref()).is_some_and(|w| w.triggers.iter().any(measured)))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct While {
    /// All of them must hold; none means always.
    #[serde(default)]
    pub conditions: Vec<Condition>,
    pub keep: Vec<Keep>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    BelowNormal,
    AboveNormal,
    High,
}

/// Network access of a program, the strictest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetMode {
    Block,
    /// Only the home network.
    Lan,
    /// Everything; the amount of data is counted.
    Count,
}

/// Power profiles that can be held for a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    PowerSaver,
    Performance,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Keep {
    RamLimit {
        program: String,
        bytes: u64,
    },
    /// Share of the whole processor in percent.
    CpuLimit {
        program: String,
        percent: u32,
    },
    CpuCores {
        program: String,
        cores: Vec<u16>,
    },
    Priority {
        program: String,
        level: Priority,
    },
    Network {
        program: String,
        mode: NetMode,
    },
    /// The program is closed as soon as it starts.
    BlockStart {
        program: String,
    },
    /// Only the first instance stays.
    SingleInstance {
        program: String,
    },
    /// Closes the program after some minutes per day or per run.
    TimeLimit {
        program: String,
        minutes: u32,
        #[serde(default)]
        per_run: bool,
    },
    PowerProfile {
        profile: Profile,
    },
    KeepAwake {},
    DoNotDisturb {},
    /// Switches a tuxhub tool on.
    Tool {
        tool: String,
    },
    /// Keeps what the program prints, when it starts through Systems.
    CaptureOutput {
        program: String,
    },
    /// Shows the program on the overview.
    Pin {
        program: String,
    },
    /// Measures the latency to a host.
    Ping {
        host: String,
    },
    /// Holds a fan profile; the one before comes back afterwards.
    FanProfile {
        name: String,
    },
}

/// What happens when an automation fires while it still runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// The new run is skipped.
    #[default]
    Single,
    /// The old run is cancelled.
    Restart,
    /// The new run waits for the old one.
    Queued,
    Parallel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct When {
    /// Any of them starts the automation.
    pub triggers: Vec<Trigger>,
    /// All of them must hold.
    #[serde(default)]
    pub conditions: Vec<Condition>,
    /// Run one after the other.
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramEvent {
    /// Before a start through the menu, tuxhub or Systems.
    BeforeStart,
    Started,
    Exited,
    Crashed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    Program {
        program: String,
        event: ProgramEvent,
    },
    /// Local time `HH:MM` on the given weekdays (0 is Sunday; none: every day).
    Schedule {
        time: String,
        #[serde(default)]
        days: Vec<u8>,
    },
    /// A value is above or below a limit for some seconds.
    Threshold {
        subject: String,
        metric: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        above: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<f64>,
        #[serde(default)]
        for_s: u32,
    },
    /// No input for some minutes.
    Idle { minutes: u32 },
    /// A program was not in the foreground and hardly worked for some
    /// minutes.
    Background {
        program: String,
        minutes: u32,
        /// More load than this (percent of the processor) is work.
        #[serde(default = "default_load")]
        max_cpu: f64,
    },
    /// A tuxhub tool is switched on or off.
    Tool { tool: String, on: bool },
    /// The PC gets or loses its network.
    Network { connected: bool },
    /// A program connects to an address it did not use in this run.
    Connection { program: String },
    /// The service starts, usually at login.
    Login {},
    /// Only by hand: button or command line.
    Manual {},
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    ProgramRunning {
        program: String,
    },
    /// Local time window; it may cross midnight (`22:00` to `06:00`).
    Time {
        from: String,
        to: String,
    },
    Weekday {
        days: Vec<u8>,
    },
    /// The PC runs on battery.
    Battery {},
    /// The PC has a network.
    Online {},
    Value {
        subject: String,
        metric: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        above: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<f64>,
    },
    Any {
        of: Vec<Condition>,
    },
    /// None of them holds.
    Not {
        of: Vec<Condition>,
    },
}

fn default_load() -> f64 {
    1.0
}

fn default_timeout() -> u32 {
    300
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Runs a file that was dropped into this automation.
    RunFile {
        file: String,
        #[serde(default = "default_timeout")]
        timeout_s: u32,
        /// Before a start: the program only starts if this succeeds.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        required: bool,
    },
    Notify {
        title: String,
        #[serde(default)]
        text: String,
    },
    StartProgram {
        program: String,
    },
    StopProgram {
        program: String,
    },
    Wait {
        seconds: u32,
    },
    /// Writes a line into the history.
    Log {
        text: String,
    },
    /// Switches the fans to a profile.
    FanProfile {
        name: String,
    },
}

/// Minutes after midnight of `HH:MM`.
pub fn minutes(time: &str) -> Option<u32> {
    let (h, m) = time.split_once(':')?;
    let two = |s: &str| {
        (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u32>().ok())?
    };
    let (h, m) = (two(h)?, two(m)?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn check(ok: bool, field: &str, message: &str) -> Result<(), Failure> {
    if ok {
        Ok(())
    } else {
        Err(on_field(field, message))
    }
}

fn days_ok(days: &[u8]) -> bool {
    days.len() <= 7 && days.iter().all(|d| *d < 7)
}

fn limits_ok(subject: &str, metric: &str, above: Option<f64>, below: Option<f64>) -> bool {
    !subject.is_empty() && subject.len() <= 128 && !metric.is_empty() && metric.len() <= 32
        // Exactly one limit; JSON has no NaN.
        && above.is_some() != below.is_some()
}

impl Condition {
    fn validate(&self, depth: usize) -> Result<(), Failure> {
        let f = "conditions";
        match self {
            Condition::ProgramRunning { program } => {
                check(valid_id(program), f, "unknown program id")
            }
            Condition::Time { from, to } => check(
                minutes(from).is_some() && minutes(to).is_some() && from != to,
                f,
                "times must be different HH:MM",
            ),
            Condition::Weekday { days } => {
                check(!days.is_empty() && days_ok(days), f, "weekdays are 0 to 6")
            }
            Condition::Value {
                subject,
                metric,
                above,
                below,
            } => check(
                limits_ok(subject, metric, *above, *below),
                f,
                "a value needs one limit",
            ),
            Condition::Battery {} | Condition::Online {} => Ok(()),
            Condition::Any { of } | Condition::Not { of } => {
                check(
                    !of.is_empty() && of.len() <= MAX_LIST && depth < MAX_DEPTH,
                    f,
                    "a group is empty or nested too deeply",
                )?;
                of.iter().try_for_each(|c| c.validate(depth + 1))
            }
        }
    }
}

impl When {
    fn validate(&self) -> Result<(), Failure> {
        let w = self;
        check(
            (1..=MAX_LIST).contains(&w.triggers.len()),
            "triggers",
            "1 to 32 triggers are needed",
        )?;
        check(
            w.conditions.len() <= MAX_LIST,
            "conditions",
            "at most 32 conditions",
        )?;
        check(
            (1..=MAX_LIST).contains(&w.actions.len()),
            "actions",
            "1 to 32 actions are needed",
        )?;
        for t in &w.triggers {
            let f = "triggers";
            match t {
                Trigger::Program { program, .. } => {
                    check(valid_id(program), f, "unknown program id")?
                }
                Trigger::Schedule { time, days } => check(
                    minutes(time).is_some() && days_ok(days),
                    f,
                    "the time must be HH:MM, weekdays 0 to 6",
                )?,
                Trigger::Threshold {
                    subject,
                    metric,
                    above,
                    below,
                    for_s,
                } => check(
                    limits_ok(subject, metric, *above, *below) && *for_s <= 86_400,
                    f,
                    "a threshold needs one limit and at most one day",
                )?,
                Trigger::Idle { minutes } => {
                    check((1..=1440).contains(minutes), f, "1 to 1440 minutes")?
                }
                Trigger::Background {
                    program,
                    minutes,
                    max_cpu,
                } => check(
                    valid_id(program)
                        && (1..=1440).contains(minutes)
                        && (0.0..=100.0).contains(max_cpu),
                    f,
                    "a program, 1 to 1440 minutes and 0 to 100 percent are needed",
                )?,
                Trigger::Tool { tool, .. } => check(valid_id(tool), f, "unknown tool id")?,
                Trigger::Connection { program } => {
                    check(valid_id(program), f, "unknown program id")?
                }
                Trigger::Network { .. } | Trigger::Login {} | Trigger::Manual {} => {}
            }
        }
        w.conditions.iter().try_for_each(|c| c.validate(0))?;
        for a in &w.actions {
            let f = "actions";
            match a {
                Action::RunFile {
                    file, timeout_s, ..
                } => check(
                    crate::backup::valid_file_name(file) && (1..=86_400).contains(timeout_s),
                    f,
                    "invalid file name or time limit",
                )?,
                Action::Notify { title, text } => check(
                    !title.trim().is_empty() && title.len() <= 200 && text.len() <= MAX_TEXT,
                    f,
                    "a message needs a title",
                )?,
                Action::StartProgram { program } | Action::StopProgram { program } => {
                    check(valid_id(program), f, "unknown program id")?
                }
                Action::Wait { seconds } => check(*seconds <= 86_400, f, "wait at most one day")?,
                Action::Log { text } => check(
                    !text.trim().is_empty() && text.len() <= MAX_TEXT,
                    f,
                    "the text is empty or too long",
                )?,
                Action::FanProfile { name } => check(
                    crate::fans::config::valid_id(name),
                    f,
                    "unknown fan profile",
                )?,
            }
        }
        Ok(())
    }
}

/// A host name or address, safe as an argument.
pub fn valid_host(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok()
        || (host.len() <= 253
            && host.split('.').all(|l| {
                (1..=63).contains(&l.len())
                    && !l.starts_with('-')
                    && !l.ends_with('-')
                    && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
}

impl Keep {
    /// The program it is about.
    pub fn program(&self) -> Option<&str> {
        match self {
            Keep::RamLimit { program, .. }
            | Keep::CpuLimit { program, .. }
            | Keep::CpuCores { program, .. }
            | Keep::Priority { program, .. }
            | Keep::Network { program, .. }
            | Keep::BlockStart { program }
            | Keep::SingleInstance { program }
            | Keep::TimeLimit { program, .. }
            | Keep::CaptureOutput { program }
            | Keep::Pin { program } => Some(program),
            _ => None,
        }
    }
}

impl While {
    fn validate(&self) -> Result<(), Failure> {
        check(
            self.conditions.len() <= MAX_LIST,
            "conditions",
            "at most 32 conditions",
        )?;
        self.conditions.iter().try_for_each(|c| c.validate(0))?;
        check(
            (1..=MAX_LIST).contains(&self.keep.len()),
            "keep",
            "1 to 32 states are needed",
        )?;
        for k in &self.keep {
            check(
                k.program().is_none_or(valid_id),
                "keep",
                "unknown program id",
            )?;
            let (ok, why) = match k {
                Keep::RamLimit { bytes, .. } => {
                    ((64 << 20..=1 << 50).contains(bytes), "at least 64 MiB")
                }
                Keep::CpuLimit { percent, .. } => ((1..=100).contains(percent), "1 to 100 percent"),
                Keep::CpuCores { cores, .. } => (
                    (1..=1024).contains(&cores.len()) && cores.iter().all(|c| *c < 1024),
                    "choose at least one core",
                ),
                Keep::TimeLimit { minutes, .. } => {
                    ((1..=1440).contains(minutes), "1 to 1440 minutes")
                }
                Keep::Tool { tool } => (valid_id(tool), "unknown tool id"),
                Keep::Ping { host } => (valid_host(host), "invalid host name"),
                Keep::FanProfile { name } => {
                    (crate::fans::config::valid_id(name), "unknown fan profile")
                }
                _ => (true, ""),
            };
            check(ok, "keep", why)?;
        }
        Ok(())
    }
}

impl Automation {
    pub fn validate(&self) -> Result<(), Failure> {
        check(valid_id(&self.id), "id", "invalid id")?;
        check(
            !self.name.trim().is_empty() && self.name.len() <= 128,
            "name",
            "the name must have 1 to 128 characters",
        )?;
        for (field, v) in [("property", &self.property), ("subject", &self.subject)] {
            check(
                v.as_ref().is_none_or(|v| !v.is_empty() && v.len() <= 128),
                field,
                "too long or empty",
            )?;
        }
        match (&self.when, &self.hold) {
            (Some(w), None) => w.validate(),
            (None, Some(h)) => h.validate(),
            _ => Err(on_field("when", "either `when` or `while` is needed")),
        }
    }

    /// Reads one automation strictly. The error names the part at fault.
    pub fn parse(value: &Value) -> Result<Self, Failure> {
        fn part<T: serde::de::DeserializeOwned>(of: &Value, key: &str) -> Result<(), Failure> {
            match of.get(key) {
                None => Ok(()),
                Some(v) => serde_json::from_value::<Vec<T>>(v.clone())
                    .map(|_| ())
                    .map_err(|e| on_field(key, e.to_string())),
            }
        }
        if let Some(hold) = value.get("while") {
            part::<Condition>(hold, "conditions")?;
            part::<Keep>(hold, "keep")?;
        }
        if let Some(when) = value.get("when") {
            // The list with an unknown type gives a useful `field`.
            part::<Trigger>(when, "triggers")?;
            part::<Condition>(when, "conditions")?;
            part::<Action>(when, "actions")?;
        }
        let a: Self =
            serde_json::from_value(value.clone()).map_err(|e| Failure::from(e.to_string()))?;
        a.validate()?;
        Ok(a)
    }
}

/// The automations of a document, and the reason for each entry that is
/// not valid (edge case 24: the rest keeps running).
pub fn from_document(doc: &Document) -> (Vec<Automation>, Vec<(String, String)>) {
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for item in &doc.items {
        match Automation::parse(&Value::Object(item.clone())) {
            Ok(a) => good.push(a),
            Err(e) => bad.push((
                item["id"].as_str().unwrap_or_default().to_string(),
                e.message,
            )),
        }
    }
    (good, bad)
}
