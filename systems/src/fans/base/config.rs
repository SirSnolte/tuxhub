//! Configuration of fan control: names, kind (fan or pump), groups, curves,
//! profiles, fine tuning and the safety limits.
//!
//! The service of the user keeps a copy in `{config}/fans.json` (part of
//! the tuxhub backup); the root service keeps the one that counts in
//! `/var/lib/tuxhub-systems-fans/config.json`. Everything coming from
//! outside goes through `parse`, which refuses unknown fields and every
//! value outside its range (spec §10).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_GROUPS: usize = 32;
pub const MAX_FANS: usize = 256;
pub const MAX_CURVES: usize = 64;
pub const MAX_PROFILES: usize = 16;
pub const MAX_ID: usize = 160;
pub const MAX_POINTS: usize = 16;
pub const MAX_MIX: usize = 8;
/// "Follow" may point at a fan that follows another one, up to this depth.
pub const MAX_FOLLOW_CHAIN: usize = 4;

/// Key of a group in `Profile::controls`; fans use their own ID.
pub fn group_key(id: &str) -> String {
    format!("group:{id}")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Fan,
    Pump,
}

/// Fine tuning of one fan or group, applied after the curve (spec §8.1.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Tuning {
    /// Never below, except when switching off is allowed.
    pub min: u8,
    pub max: u8,
    /// Short push to get a standing fan going (2 s).
    pub start: u8,
    /// Below this the fan switches off (if allowed).
    pub stop_below: u8,
    /// Added to the curve, −100…100.
    pub offset: i8,
    /// Percent per second, faster and slower.
    pub up: u8,
    pub down: u8,
    pub allow_off: bool,
    pub offset_above_start: bool,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            min: 20,
            max: 100,
            start: 30,
            stop_below: 0,
            offset: 0,
            up: 10,
            down: 5,
            allow_off: false,
            offset_above_start: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FanEntry {
    /// Own name; without one the interface shows the header label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Cools the processor: switching it off fully needs a confirmation.
    pub cpu: bool,
    /// The user confirmed that this processor fan may stop.
    pub off_confirmed: bool,
    pub tuning: Tuning,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tuning: Tuning,
}

/// Where a curve gets its temperature: one sensor or the highest of some.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Source {
    One(String),
    Max { max: Vec<String> },
}

impl Source {
    pub fn sensors(&self) -> Vec<&str> {
        match self {
            Source::One(s) => vec![s.as_str()],
            Source::Max { max } => max.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MixFn {
    Max,
    Min,
    Avg,
    Sum,
}

/// How a curve turns temperatures into a fan output (spec §5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CurveKind {
    Graph {
        source: Source,
        /// `[°C, %]`, rising temperature.
        points: Vec<(f64, u8)>,
        #[serde(default = "default_hysteresis")]
        hysteresis: f64,
        #[serde(default)]
        response: f64,
        #[serde(default)]
        smoothing: f64,
        #[serde(default = "yes")]
        hysteresis_down_only: bool,
    },
    Linear {
        source: Source,
        from: (f64, u8),
        to: (f64, u8),
        #[serde(default = "default_hysteresis")]
        hysteresis: f64,
        #[serde(default)]
        response: f64,
        #[serde(default)]
        smoothing: f64,
    },
    Flat {
        percent: u8,
    },
    Trigger {
        source: Source,
        idle: u8,
        load: u8,
        /// Load from this temperature on …
        on: f64,
        /// … idle again below this one.
        off: f64,
        #[serde(default)]
        response: f64,
    },
    Mix {
        #[serde(rename = "fn")]
        func: MixFn,
        curves: Vec<String>,
    },
    Follow {
        fan: String,
        #[serde(default)]
        offset: i8,
    },
}

fn default_hysteresis() -> f64 {
    2.0
}

fn yes() -> bool {
    true
}

/// Unknown fields are refused by `CurveKind` (with `flatten`, the outer
/// struct cannot do it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub kind: CurveKind,
}

/// Who sets a fan or group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Curve {
        curve: String,
    },
    Fixed {
        percent: u8,
    },
    /// Left to the BIOS or the card.
    Bios,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// Fan ID or `group:<id>` → control.
    #[serde(default)]
    pub controls: BTreeMap<String, Control>,
    /// For every fan without an entry; none means BIOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub others: Option<Control>,
}

/// The profiles Systems comes with (spec §5). "Full speed" sets every fan
/// it can to 100 %; the others start empty and get their curves from the
/// user or from "Optimize automatically".
pub fn default_profiles() -> Vec<Profile> {
    let profile = |id: &str, name: &str, others: Option<Control>| Profile {
        id: id.into(),
        name: name.into(),
        controls: BTreeMap::new(),
        others,
    };
    vec![
        profile("quiet", "Quiet", None),
        profile("balanced", "Balanced", None),
        profile("game", "Game", None),
        profile("full", "Full speed", Some(Control::Fixed { percent: 100 })),
    ]
}

/// Limits of the safety rules (spec §8.4). The rules themselves cannot be
/// switched off; the root service enforces the ranges again.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Safety {
    pub cpu: f64,
    pub gpu: f64,
    pub water: f64,
    pub pump_floor: u8,
}

pub const CPU_RANGE: (f64, f64) = (80.0, 100.0);
pub const GPU_RANGE: (f64, f64) = (85.0, 105.0);
pub const WATER_RANGE: (f64, f64) = (35.0, 55.0);
pub const PUMP_RANGE: (u8, u8) = (40, 100);

impl Default for Safety {
    fn default() -> Self {
        Self {
            cpu: 95.0,
            gpu: 100.0,
            water: 45.0,
            pump_floor: 60,
        }
    }
}

impl Safety {
    /// The limits pulled into their ranges, whatever the file says.
    pub fn clamped(&self) -> Self {
        let c =
            |v: f64, (lo, hi): (f64, f64), d: f64| if v.is_finite() { v.clamp(lo, hi) } else { d };
        let d = Self::default();
        Self {
            cpu: c(self.cpu, CPU_RANGE, d.cpu),
            gpu: c(self.gpu, GPU_RANGE, d.gpu),
            water: c(self.water, WATER_RANGE, d.water),
            pump_floor: self.pump_floor.clamp(PUMP_RANGE.0, PUMP_RANGE.1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub fans: BTreeMap<String, FanEntry>,
    pub groups: Vec<Group>,
    pub curves: Vec<Curve>,
    pub profiles: Vec<Profile>,
    /// ID of the active profile.
    pub profile: String,
    pub safety: Safety,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            fans: BTreeMap::new(),
            groups: Vec::new(),
            curves: Vec::new(),
            profiles: default_profiles(),
            profile: "balanced".into(),
            safety: Safety::default(),
        }
    }
}

/// Which field is wrong, and why.
pub type Invalid = (String, String);

fn invalid(field: impl Into<String>, message: impl Into<String>) -> Invalid {
    (field.into(), message.into())
}

pub fn valid_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=64).contains(&n) && !name.chars().any(char::is_control) && !name.trim().is_empty()
}

/// IDs come from Systems itself (`nct6687:platform/nct6687.2592:pwm3`,
/// group IDs). Only plain characters are allowed.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:/#".contains(&b))
}

fn percent(field: &str, v: u8) -> Result<(), Invalid> {
    if v > 100 {
        return Err(invalid(field, "0–100 %"));
    }
    Ok(())
}

fn within(field: &str, v: f64, lo: f64, hi: f64, unit: &str) -> Result<(), Invalid> {
    if !v.is_finite() || v < lo || v > hi {
        return Err(invalid(field, format!("{lo}–{hi} {unit}")));
    }
    Ok(())
}

fn temperature(field: &str, v: f64) -> Result<(), Invalid> {
    within(field, v, 0.0, 125.0, "°C")
}

fn check_tuning(field: &str, t: &Tuning) -> Result<(), Invalid> {
    for (name, v) in [
        ("min", t.min),
        ("max", t.max),
        ("start", t.start),
        ("stop_below", t.stop_below),
    ] {
        percent(&format!("{field}.{name}"), v)?;
    }
    if t.min > t.max {
        return Err(invalid(format!("{field}.min"), "higher than the maximum"));
    }
    if !(-100..=100).contains(&t.offset) {
        return Err(invalid(format!("{field}.offset"), "−100–100 %"));
    }
    for (name, v) in [("up", t.up), ("down", t.down)] {
        if !(1..=100).contains(&v) {
            return Err(invalid(format!("{field}.{name}"), "1–100 %/s"));
        }
    }
    Ok(())
}

fn check_source(field: &str, s: &Source) -> Result<(), Invalid> {
    let list = s.sensors();
    if list.is_empty() || list.len() > MAX_MIX || list.iter().any(|id| !valid_id(id)) {
        return Err(invalid(format!("{field}.source"), "1–8 sensors"));
    }
    Ok(())
}

fn check_timing(
    field: &str,
    hysteresis: f64,
    response: f64,
    smoothing: f64,
) -> Result<(), Invalid> {
    within(&format!("{field}.hysteresis"), hysteresis, 0.0, 20.0, "°C")?;
    within(&format!("{field}.response"), response, 0.0, 60.0, "s")?;
    within(&format!("{field}.smoothing"), smoothing, 0.0, 60.0, "s")
}

impl Config {
    /// Parses and checks a configuration from outside (interface, backup,
    /// file).
    pub fn parse(text: &str) -> Result<Self, Invalid> {
        if text.len() > MAX_BYTES {
            return Err(invalid("config", "larger than 256 KiB"));
        }
        let config: Self =
            serde_json::from_str(text).map_err(|e| invalid("config", e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn curve(&self, id: &str) -> Option<&Curve> {
        self.curves.iter().find(|c| c.id == id)
    }

    pub fn active(&self) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == self.profile)
    }

    /// The fan whose output a fan in "Follow" mode copies, if any.
    fn follows<'a>(&'a self, profile: &'a Profile, fan: &str) -> Option<&'a str> {
        let key = match self.fans.get(fan).and_then(|f| f.group.as_ref()) {
            Some(g) => group_key(g),
            None => fan.to_string(),
        };
        let Some(Control::Curve { curve }) = profile.controls.get(&key) else {
            return None;
        };
        match &self.curve(curve)?.kind {
            CurveKind::Follow { fan, .. } => Some(fan),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), Invalid> {
        if self.groups.len() > MAX_GROUPS {
            return Err(invalid("groups", "at most 32 groups"));
        }
        if self.fans.len() > MAX_FANS {
            return Err(invalid("fans", "at most 256 fans"));
        }
        if self.curves.len() > MAX_CURVES {
            return Err(invalid("curves", "at most 64 curves"));
        }
        if self.profiles.is_empty() || self.profiles.len() > MAX_PROFILES {
            return Err(invalid("profiles", "1–16 profiles"));
        }
        let s = &self.safety;
        within("safety.cpu", s.cpu, CPU_RANGE.0, CPU_RANGE.1, "°C")?;
        within("safety.gpu", s.gpu, GPU_RANGE.0, GPU_RANGE.1, "°C")?;
        within("safety.water", s.water, WATER_RANGE.0, WATER_RANGE.1, "°C")?;
        if !(PUMP_RANGE.0..=PUMP_RANGE.1).contains(&s.pump_floor) {
            return Err(invalid("safety.pump_floor", "40–100 %"));
        }

        let mut groups = BTreeSet::new();
        for (i, g) in self.groups.iter().enumerate() {
            if !valid_id(&g.id) {
                return Err(invalid(format!("groups.{i}.id"), "invalid ID"));
            }
            if !valid_name(&g.name) {
                return Err(invalid(
                    format!("groups.{i}.name"),
                    "1–64 characters, no control characters",
                ));
            }
            if !groups.insert(g.id.as_str()) {
                return Err(invalid(format!("groups.{i}.id"), "used twice"));
            }
            check_tuning(&format!("groups.{i}.tuning"), &g.tuning)?;
        }
        for (id, f) in &self.fans {
            if !valid_id(id) {
                return Err(invalid("fans", format!("invalid fan ID {id:?}")));
            }
            if let Some(name) = &f.name
                && !valid_name(name)
            {
                return Err(invalid(
                    format!("fans.{id}.name"),
                    "1–64 characters, no control characters",
                ));
            }
            if let Some(g) = &f.group
                && !groups.contains(g.as_str())
            {
                return Err(invalid(format!("fans.{id}.group"), "unknown group"));
            }
            check_tuning(&format!("fans.{id}.tuning"), &f.tuning)?;
        }

        let mut curves = BTreeSet::new();
        for (i, c) in self.curves.iter().enumerate() {
            let field = format!("curves.{i}");
            if !valid_id(&c.id) || !curves.insert(c.id.as_str()) {
                return Err(invalid(format!("{field}.id"), "invalid or used twice"));
            }
            if !valid_name(&c.name) {
                return Err(invalid(
                    format!("{field}.name"),
                    "1–64 characters, no control characters",
                ));
            }
            match &c.kind {
                CurveKind::Graph {
                    source,
                    points,
                    hysteresis,
                    response,
                    smoothing,
                    ..
                } => {
                    check_source(&field, source)?;
                    if !(2..=MAX_POINTS).contains(&points.len()) {
                        return Err(invalid(format!("{field}.points"), "2–16 points"));
                    }
                    for (n, (t, p)) in points.iter().enumerate() {
                        temperature(&format!("{field}.points.{n}"), *t)?;
                        percent(&format!("{field}.points.{n}"), *p)?;
                    }
                    if points.windows(2).any(|w| w[1].0 <= w[0].0) {
                        return Err(invalid(
                            format!("{field}.points"),
                            "temperatures must rise from point to point",
                        ));
                    }
                    check_timing(&field, *hysteresis, *response, *smoothing)?;
                }
                CurveKind::Linear {
                    source,
                    from,
                    to,
                    hysteresis,
                    response,
                    smoothing,
                } => {
                    check_source(&field, source)?;
                    for (name, (t, p)) in [("from", from), ("to", to)] {
                        temperature(&format!("{field}.{name}"), *t)?;
                        percent(&format!("{field}.{name}"), *p)?;
                    }
                    if to.0 <= from.0 {
                        return Err(invalid(
                            format!("{field}.to"),
                            "must be warmer than the start",
                        ));
                    }
                    check_timing(&field, *hysteresis, *response, *smoothing)?;
                }
                CurveKind::Flat { percent: p } => percent(&format!("{field}.percent"), *p)?,
                CurveKind::Trigger {
                    source,
                    idle,
                    load,
                    on,
                    off,
                    response,
                } => {
                    check_source(&field, source)?;
                    percent(&format!("{field}.idle"), *idle)?;
                    percent(&format!("{field}.load"), *load)?;
                    temperature(&format!("{field}.on"), *on)?;
                    temperature(&format!("{field}.off"), *off)?;
                    if off >= on {
                        return Err(invalid(
                            format!("{field}.off"),
                            "must be below the load temperature",
                        ));
                    }
                    within(&format!("{field}.response"), *response, 0.0, 60.0, "s")?;
                }
                CurveKind::Mix { curves: parts, .. } => {
                    if !(2..=MAX_MIX).contains(&parts.len()) {
                        return Err(invalid(format!("{field}.curves"), "2–8 curves"));
                    }
                }
                CurveKind::Follow { fan, offset } => {
                    if !valid_id(fan) {
                        return Err(invalid(format!("{field}.fan"), "invalid fan ID"));
                    }
                    if !(-100..=100).contains(offset) {
                        return Err(invalid(format!("{field}.offset"), "−100–100 %"));
                    }
                }
            }
        }
        // Mix parts must exist and must not lead back to themselves.
        let mut checked = BTreeSet::new();
        for (i, c) in self.curves.iter().enumerate() {
            if let CurveKind::Mix { curves: parts, .. } = &c.kind {
                for p in parts {
                    if !curves.contains(p.as_str()) {
                        return Err(invalid(
                            format!("curves.{i}.curves"),
                            format!("unknown curve {p:?}"),
                        ));
                    }
                }
            }
            if self.mix_cycle(&c.id, &mut Vec::new(), &mut checked) {
                return Err(invalid(
                    format!("curves.{i}.curves"),
                    "the mix leads back to itself",
                ));
            }
        }

        let mut profiles = BTreeSet::new();
        for (i, p) in self.profiles.iter().enumerate() {
            let field = format!("profiles.{i}");
            if !valid_id(&p.id) || !profiles.insert(p.id.as_str()) {
                return Err(invalid(format!("{field}.id"), "invalid or used twice"));
            }
            if !valid_name(&p.name) {
                return Err(invalid(
                    format!("{field}.name"),
                    "1–64 characters, no control characters",
                ));
            }
            for (key, control) in &p.controls {
                let ok = match key.strip_prefix("group:") {
                    Some(g) => groups.contains(g),
                    None => valid_id(key),
                };
                if !ok {
                    return Err(invalid(
                        format!("{field}.controls"),
                        format!("unknown target {key:?}"),
                    ));
                }
                match control {
                    Control::Curve { curve } => {
                        let Some(c) = self.curve(curve) else {
                            return Err(invalid(
                                format!("{field}.controls.{key}"),
                                "unknown curve",
                            ));
                        };
                        if let CurveKind::Follow { fan, .. } = &c.kind
                            && fan == key
                        {
                            return Err(invalid(
                                format!("{field}.controls.{key}"),
                                "a fan cannot follow itself",
                            ));
                        }
                    }
                    Control::Fixed { percent: v } => {
                        percent(&format!("{field}.controls.{key}"), *v)?
                    }
                    Control::Bios => {}
                }
            }
            match &p.others {
                Some(Control::Curve { curve }) => match self.curve(curve).map(|c| &c.kind) {
                    None => return Err(invalid(format!("{field}.others"), "unknown curve")),
                    Some(CurveKind::Follow { .. }) => {
                        return Err(invalid(
                            format!("{field}.others"),
                            "every fan cannot follow one",
                        ));
                    }
                    Some(_) => {}
                },
                Some(Control::Fixed { percent: v }) => percent(&format!("{field}.others"), *v)?,
                Some(Control::Bios) | None => {}
            }
            // "Follow" chains: at most 4 steps and never in a circle.
            for fan in self.fans.keys().chain(p.controls.keys()) {
                let mut seen = vec![fan.as_str()];
                let mut at = fan.as_str();
                while let Some(next) = self.follows(p, at) {
                    if seen.contains(&next) {
                        return Err(invalid(
                            format!("{field}.controls"),
                            "fans follow each other in a circle",
                        ));
                    }
                    seen.push(next);
                    if seen.len() > MAX_FOLLOW_CHAIN + 1 {
                        return Err(invalid(
                            format!("{field}.controls"),
                            "more than 4 fans follow one another",
                        ));
                    }
                    at = next;
                }
            }
        }
        if !profiles.contains(self.profile.as_str()) {
            return Err(invalid("profile", "unknown profile"));
        }
        Ok(())
    }

    /// `checked`: curves known to lead to no cycle, so each is looked at once.
    fn mix_cycle<'a>(
        &'a self,
        id: &'a str,
        path: &mut Vec<&'a str>,
        checked: &mut BTreeSet<&'a str>,
    ) -> bool {
        if checked.contains(id) {
            return false;
        }
        if path.contains(&id) {
            return true;
        }
        let Some(CurveKind::Mix { curves, .. }) = self.curve(id).map(|c| &c.kind) else {
            return false;
        };
        path.push(id);
        let found = curves.iter().any(|c| self.mix_cycle(c, path, checked));
        path.pop();
        if !found {
            checked.insert(id);
        }
        found
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    const FAN: &str = "nct6687:platform/nct6687.2592:pwm1";
    const FAN2: &str = "nct6687:platform/nct6687.2592:pwm2";
    const CPU: &str = "coretemp:platform/coretemp.0:temp1";

    fn parse(v: serde_json::Value) -> Result<Config, Invalid> {
        Config::parse(&v.to_string())
    }

    fn base() -> serde_json::Value {
        json!({
            "fans": { FAN: { "name": "Front 1", "kind": "pump", "group": "front", "cpu": true } },
            "groups": [{ "id": "front", "name": "Front" }],
            "curves": [
                { "id": "cpu", "name": "CPU", "type": "graph", "source": CPU,
                  "points": [[30, 20], [60, 50], [80, 100]] },
                { "id": "quiet", "name": "Quiet", "type": "flat", "percent": 30 }
            ],
            "profiles": [{ "id": "balanced", "name": "Balanced",
                           "controls": { "group:front": { "mode": "curve", "curve": "cpu" },
                                         FAN2: { "mode": "fixed", "percent": 40 } } }],
            "profile": "balanced"
        })
    }

    fn with(
        mut v: serde_json::Value,
        path: &[&str],
        value: serde_json::Value,
    ) -> serde_json::Value {
        let mut at = &mut v;
        for (i, p) in path.iter().enumerate() {
            if i + 1 == path.len() {
                at[*p] = value;
                break;
            }
            at = match p.parse::<usize>() {
                Ok(n) => &mut at[n],
                Err(_) => &mut at[*p],
            };
        }
        v
    }

    #[test]
    fn a_full_configuration_round_trips() {
        let c = parse(base()).unwrap();
        assert_eq!(c.fans[FAN].kind, Kind::Pump);
        assert_eq!(c.fans[FAN].tuning, Tuning::default());
        let again = Config::parse(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(again, c);
    }

    #[test]
    fn empty_object_is_the_default() {
        let c = Config::parse("{}").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.active().unwrap().id, "balanced");
        let ids: Vec<_> = c.profiles.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["quiet", "balanced", "game", "full"]);
        assert_eq!(c.profiles[3].others, Some(Control::Fixed { percent: 100 }));
    }

    #[test]
    fn others_must_be_valid() {
        let v = with(
            base(),
            &["profiles", "0", "others"],
            json!({ "mode": "curve", "curve": "nope" }),
        );
        assert!(parse(v).is_err());
        let v = with(
            base(),
            &["profiles", "0", "others"],
            json!({ "mode": "fixed", "percent": 101 }),
        );
        assert!(parse(v).is_err());
        let v = with(
            base(),
            &["profiles", "0", "others"],
            json!({ "mode": "curve", "curve": "quiet" }),
        );
        assert!(parse(v).is_ok());
    }

    // Edge case 21: unknown field, too large, not a number.
    #[test]
    fn unknown_fields_size_and_nan_are_refused() {
        assert!(Config::parse(r#"{"fans":{},"extra":1}"#).is_err());
        assert!(Config::parse(&format!(r#"{{"fans":{{"{FAN}":{{"speed":1}}}}}}"#)).is_err());
        assert!(parse(with(base(), &["curves", "0", "colour"], json!("red"))).is_err());
        assert!(
            parse(with(
                base(),
                &["profiles", "0", "controls", FAN2, "extra"],
                json!(1)
            ))
            .is_err()
        );
        let big = format!(r#"{{"groups":[],"x":"{}"}}"#, "a".repeat(300 * 1024));
        assert_eq!(Config::parse(&big).unwrap_err().1, "larger than 256 KiB");
        assert!(Config::parse(r#"{"groups":NaN}"#).is_err());
        assert!(Config::parse(r#"{"safety":{"cpu":NaN}}"#).is_err());
    }

    #[test]
    fn names_are_checked() {
        for bad in ["", "   ", "a\nb", &"x".repeat(65)] {
            assert!(
                parse(with(base(), &["groups", "0", "name"], json!(bad))).is_err(),
                "{bad:?}"
            );
        }
        assert!(valid_name(&"ä".repeat(64)));
    }

    #[test]
    fn groups_must_exist_and_be_unique() {
        let mut c = Config::default();
        c.fans.insert(
            FAN.into(),
            FanEntry {
                group: Some("top".into()),
                ..FanEntry::default()
            },
        );
        assert_eq!(c.validate().unwrap_err().1, "unknown group");
        c.groups.push(Group {
            id: "top".into(),
            name: "Top".into(),
            tuning: Tuning::default(),
        });
        assert!(c.validate().is_ok());
        c.groups.push(Group {
            id: "top".into(),
            name: "Top 2".into(),
            tuning: Tuning::default(),
        });
        assert_eq!(c.validate().unwrap_err().1, "used twice");
    }

    #[test]
    fn ids_are_plain() {
        assert!(valid_id(FAN));
        assert!(valid_id("amdgpu:pci/0000:03:00.0:pwm1"));
        for bad in ["", "a b", "x\0", "ü", &"a".repeat(161)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn counts_are_limited() {
        let groups: Vec<_> = (0..33)
            .map(|i| json!({ "id": format!("g{i}"), "name": "G" }))
            .collect();
        assert!(parse(json!({ "groups": groups })).is_err());
        let curves: Vec<_> = (0..65)
            .map(|i| json!({ "id": format!("c{i}"), "name": "C", "type": "flat", "percent": 1 }))
            .collect();
        assert!(parse(json!({ "curves": curves })).is_err());
        let profiles: Vec<_> = (0..17)
            .map(|i| json!({ "id": format!("p{i}"), "name": "P" }))
            .collect();
        assert!(parse(json!({ "profiles": profiles, "profile": "p0" })).is_err());
    }

    #[test]
    fn ranges_are_checked() {
        let bad = [
            (vec!["fans", FAN, "tuning", "min"], json!(101)),
            (vec!["fans", FAN, "tuning", "up"], json!(0)),
            (vec!["fans", FAN, "tuning", "offset"], json!(-101)),
            (vec!["curves", "0", "hysteresis"], json!(21)),
            (vec!["curves", "0", "response"], json!(61)),
            (vec!["curves", "0", "smoothing"], json!(-1)),
            (vec!["curves", "0", "points"], json!([[30, 20], [130, 100]])),
            (vec!["curves", "0", "points"], json!([[30, 20]])),
            (vec!["curves", "1", "percent"], json!(101)),
            (
                vec!["profiles", "0", "controls", FAN2, "percent"],
                json!(150),
            ),
            (vec!["safety", "cpu"], json!(101)),
            (vec!["safety", "pump_floor"], json!(30)),
        ];
        for (path, value) in bad {
            assert!(
                parse(with(base(), &path, value.clone())).is_err(),
                "{path:?} = {value}"
            );
        }
        let points: Vec<_> = (0..17).map(|i| json!([i * 5, 50])).collect();
        assert!(parse(with(base(), &["curves", "0", "points"], json!(points))).is_err());
        // Fractions of a percent are not whole numbers.
        assert!(parse(with(base(), &["curves", "1", "percent"], json!(30.5))).is_err());
    }

    // Edge case 9.
    #[test]
    fn graph_points_with_the_same_temperature_are_refused() {
        let v = with(
            base(),
            &["curves", "0", "points"],
            json!([[30, 20], [60, 50], [60, 70]]),
        );
        assert_eq!(
            parse(v).unwrap_err().1,
            "temperatures must rise from point to point"
        );
    }

    // Edge case 7.
    #[test]
    fn a_mix_cycle_is_refused() {
        let v = with(
            base(),
            &["curves"],
            json!([
                { "id": "a", "name": "A", "type": "mix", "fn": "max", "curves": ["b", "q"] },
                { "id": "b", "name": "B", "type": "mix", "fn": "min", "curves": ["a", "q"] },
                { "id": "q", "name": "Q", "type": "flat", "percent": 30 },
                { "id": "cpu", "name": "CPU", "type": "flat", "percent": 30 }
            ]),
        );
        assert_eq!(parse(v).unwrap_err().1, "the mix leads back to itself");
    }

    /// 60 mixes, each of the eight-fold next one: 8^60 ways to the last.
    pub(crate) fn nested_mixes() -> serde_json::Value {
        let mut curves = vec![json!({ "id": "cpu", "name": "C", "type": "flat", "percent": 30 })];
        for i in 0..60 {
            let next = if i == 59 {
                "cpu".to_string()
            } else {
                format!("m{}", i + 1)
            };
            curves.push(
                json!({ "id": format!("m{i}"), "name": "M", "type": "mix", "fn": "max",
                                "curves": vec![next; 8] }),
            );
        }
        json!({ "curves": curves, "profile": "p", "profiles": [{ "id": "p", "name": "P",
                "controls": { FAN: { "mode": "curve", "curve": "m0" } } }] })
    }

    #[test]
    fn deeply_nested_mixes_are_checked_quickly() {
        let start = std::time::Instant::now();
        parse(nested_mixes()).unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }

    fn follow_chain(n: usize) -> serde_json::Value {
        // fan0 follows fan1 follows … fan<n>.
        let fan = |i: usize| format!("nct6687:platform/nct6687.2592:pwm{}", i + 1);
        let mut curves = vec![json!({ "id": "cpu", "name": "CPU", "type": "flat", "percent": 30 })];
        let mut controls = serde_json::Map::new();
        for i in 0..n {
            curves.push(
                json!({ "id": format!("f{i}"), "name": "F", "type": "follow", "fan": fan(i + 1) }),
            );
            controls.insert(fan(i), json!({ "mode": "curve", "curve": format!("f{i}") }));
        }
        json!({ "curves": curves, "profiles": [{ "id": "p", "name": "P", "controls": controls }], "profile": "p" })
    }

    // Edge case 8.
    #[test]
    fn follow_chains_are_limited() {
        assert!(parse(follow_chain(4)).is_ok());
        assert_eq!(
            parse(follow_chain(5)).unwrap_err().1,
            "more than 4 fans follow one another"
        );
        let own = json!({
            "curves": [{ "id": "me", "name": "Me", "type": "follow", "fan": FAN }],
            "profiles": [{ "id": "p", "name": "P", "controls": { FAN: { "mode": "curve", "curve": "me" } } }],
            "profile": "p"
        });
        assert_eq!(parse(own).unwrap_err().1, "a fan cannot follow itself");
        let circle = json!({
            "curves": [{ "id": "a", "name": "A", "type": "follow", "fan": FAN2 },
                       { "id": "b", "name": "B", "type": "follow", "fan": FAN }],
            "profiles": [{ "id": "p", "name": "P", "controls": {
                FAN: { "mode": "curve", "curve": "a" }, FAN2: { "mode": "curve", "curve": "b" } } }],
            "profile": "p"
        });
        assert_eq!(
            parse(circle).unwrap_err().1,
            "fans follow each other in a circle"
        );
    }

    #[test]
    fn references_must_exist() {
        assert!(parse(with(base(), &["profile"], json!("nope"))).is_err());
        assert!(
            parse(with(
                base(),
                &["profiles", "0", "controls", FAN2, "curve"],
                json!("x")
            ))
            .is_err()
        );
        let v = with(
            base(),
            &["profiles", "0", "controls"],
            json!({ "group:nope": { "mode": "bios" } }),
        );
        assert!(parse(v).is_err());
    }

    #[test]
    fn several_sensors_give_the_highest() {
        let v = with(
            base(),
            &["curves", "0", "source"],
            json!({ "max": [CPU, "amdgpu:pci/0000:03:00.0:temp2"] }),
        );
        let c = parse(v).unwrap();
        let CurveKind::Graph { source, .. } = &c.curves[0].kind else {
            panic!()
        };
        assert_eq!(source.sensors().len(), 2);
    }

    #[test]
    fn safety_is_pulled_into_its_ranges() {
        let s = Safety {
            cpu: 120.0,
            gpu: f64::NAN,
            water: 10.0,
            pump_floor: 0,
        }
        .clamped();
        assert_eq!(
            (s.cpu, s.gpu, s.water, s.pump_floor),
            (100.0, 100.0, 35.0, 40)
        );
    }
}
