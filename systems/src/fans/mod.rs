//! Fans and pumps: finding them, showing them and (from the root service)
//! controlling them. Spec: `tuxhub-intern/specs/systems-fans.md`.
//!
//! The service of the user answers `systems.fans.*` from the interface.
//! Reading hwmon needs no rights, so this part works without the root
//! service.

pub mod base;

#[cfg(unix)]
pub use base::hwmon;
pub use base::roles::{Source, sources};
pub use base::{config, model};

use crate::config::write_atomic;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub use config::Config;

pub use model::{Device, Inventory, Sensor};

pub fn config_file(config: &Path) -> PathBuf {
    config.join("fans.json")
}

/// Root of sysfs. Debug builds (tests, development) may point it at a fake
/// tree with `TUXHUB_SYSTEMS_SYS_ROOT`; release builds always use `/sys`.
#[cfg(unix)]
pub fn sys_root() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(root) = std::env::var_os("TUXHUB_SYSTEMS_SYS_ROOT") {
        return PathBuf::from(root);
    }
    PathBuf::from("/sys")
}

/// Reads all fans and sensors of this PC.
pub fn inventory() -> Inventory {
    #[cfg(unix)]
    {
        hwmon::scan(&sys_root())
    }
    #[cfg(windows)]
    {
        Inventory::default()
    }
}

/// Socket of the root fan service. Debug builds may move it (tests).
#[cfg(unix)]
pub fn socket() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("TUXHUB_SYSTEMS_FANS_SOCKET") {
        return PathBuf::from(p);
    }
    PathBuf::from("/run/tuxhub-systems-fans/socket")
}

/// Why the root service could not answer.
#[derive(Debug, PartialEq)]
pub enum Unreachable {
    /// Not installed or not running.
    Missing,
    /// It answered with an error.
    Refused(String),
}

/// One request to the root service, answered within a few seconds.
#[cfg(unix)]
pub fn call(request: &Value) -> Result<Value, Unreachable> {
    use std::io::{BufRead, BufReader, Write};
    let stream =
        std::os::unix::net::UnixStream::connect(socket()).map_err(|_| Unreachable::Missing)?;
    let timeout = Some(std::time::Duration::from_secs(3));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    (&stream)
        .write_all(format!("{request}\n").as_bytes())
        .map_err(|_| Unreachable::Missing)?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|_| Unreachable::Missing)?;
    let answer: Value = serde_json::from_str(&line).map_err(|_| Unreachable::Missing)?;
    match answer.get("error") {
        Some(e) => Err(Unreachable::Refused(
            e.as_str().unwrap_or("error").to_string(),
        )),
        None => Ok(answer["result"].clone()),
    }
}

#[cfg(windows)]
pub fn call(_request: &Value) -> Result<Value, Unreachable> {
    Err(Unreachable::Missing)
}

fn failure(message: impl Into<String>) -> (String, String) {
    ("fans".to_string(), message.into())
}

/// The part of the service of the user that answers the interface. The
/// root service controls; this part shows, keeps the copy for the backup
/// and passes changes on.
pub struct Fans {
    file: PathBuf,
    pub config: Config,
}

impl Fans {
    /// Loads `{config}/fans.json`. A broken file is kept aside and the
    /// defaults are used, so a bad file never stops the service.
    pub fn load(config_dir: &Path) -> Self {
        let file = config_file(config_dir);
        let config = match std::fs::read_to_string(&file) {
            Ok(text) => Config::parse(&text).unwrap_or_else(|(field, message)| {
                eprintln!("fans.json is invalid ({field}: {message}); using defaults");
                let _ = std::fs::rename(&file, file.with_extension("json.invalid"));
                Config::default()
            }),
            Err(_) => Config::default(),
        };
        Self { file, config }
    }

    fn store(&mut self, config: Config) -> Result<(), (String, String)> {
        let mut text = serde_json::to_string_pretty(&config).expect("serializable");
        text.push('\n');
        write_atomic(&self.file, text.as_bytes())
            .map_err(|e| ("config".to_string(), format!("could not save: {e}")))?;
        self.config = config;
        Ok(())
    }

    /// The configuration of the root service counts (another user may have
    /// changed it). Only when it still has the defaults, the own copy goes
    /// there (first start, restored backup).
    fn sync(&mut self, status: &mut Value) {
        let Ok(theirs) = serde_json::from_value::<Config>(status["config"].clone()) else {
            return;
        };
        if theirs == self.config {
            return;
        }
        if theirs == Config::default() {
            if call(&json!({ "command": "fans.apply", "config": self.config })).is_ok() {
                status["config"] = json!(self.config);
            }
        } else if theirs.validate().is_ok() {
            let _ = self.store(theirs);
        }
    }

    pub fn get(&mut self) -> Value {
        match call(&json!({ "command": "fans.status" })) {
            Ok(mut status) => {
                self.sync(&mut status);
                status["service"] = json!("running");
                status
            }
            Err(why) => {
                let inv = inventory();
                let fans: Vec<Value> = inv
                    .fans
                    .iter()
                    .map(|f| {
                        let mut v = json!(f);
                        v["controllable"] = json!(matches!(
                            f.control,
                            model::Control::Pwm | model::Control::PwmOnly
                        ));
                        v
                    })
                    .collect();
                json!({
                    "service": if why == Unreachable::Missing { "missing" } else { "refused" },
                    "state": "none",
                    "sources": sources(&inv.sensors),
                    "fans": fans,
                    "sensors": inv.sensors,
                    "warnings": [],
                    "messages": [],
                    "config": self.config,
                })
            }
        }
    }

    /// Checks and stores a new configuration from the interface; the root
    /// service checks it again and must accept it first.
    pub fn save(&mut self, params: &Value) -> Result<Value, (String, String)> {
        let raw = params
            .get("config")
            .ok_or_else(|| ("config".to_string(), "`config` is missing".to_string()))?;
        let config = Config::parse(&raw.to_string())?;
        match call(&json!({ "command": "fans.apply", "config": config })) {
            Ok(_) | Err(Unreachable::Missing) => {}
            Err(Unreachable::Refused(e)) => return Err(("config".to_string(), e)),
        }
        self.store(config)?;
        Ok(json!(self.config))
    }

    /// Sends the own copy to the root service (after a restored backup).
    pub fn push(&self) -> Result<(), String> {
        match call(&json!({ "command": "fans.apply", "config": self.config })) {
            Ok(_) | Err(Unreachable::Missing) => Ok(()),
            Err(Unreachable::Refused(e)) => Err(e),
        }
    }

    /// `systems.fans.profile|hold|release|take|calibrate|abort|identify` go
    /// to the root service as
    /// they are; only known fields pass.
    pub fn command(&mut self, method: &str, params: &Value) -> Result<Value, (String, String)> {
        let request = match method {
            "systems.fans.profile" => json!({ "command": "fans.profile", "name": params["name"] }),
            "systems.fans.hold" => json!({
                "command": "fans.hold",
                "fan": params["fan"],
                "percent": params["percent"],
                "seconds": params["seconds"],
            }),
            "systems.fans.release" => json!({ "command": "fans.release" }),
            "systems.fans.calibrate" => {
                json!({ "command": "fans.calibrate", "fans": params["fans"] })
            }
            "systems.fans.abort" => json!({ "command": "fans.abort" }),
            // "Find": only this fan turns up for 5 s (spec §5).
            "systems.fans.identify" => json!({
                "command": "fans.hold",
                "fan": params["fan"],
                "percent": 100,
                "seconds": 5,
            }),
            "systems.fans.take" => json!({ "command": "fans.take" }),
            other => return Err(failure(format!("unknown method {other:?}"))),
        };
        let result = call(&request).map_err(|e| match e {
            Unreachable::Missing => failure("fan control is not set up"),
            Unreachable::Refused(m) => failure(m),
        })?;
        if method == "systems.fans.profile"
            && let Some(name) = params["name"].as_str()
        {
            let mut next = self.config.clone();
            next.profile = name.to_string();
            self.store(next)?;
        }
        Ok(result)
    }
}

/// A fan profile that "While … keep …" automations hold, and the one that
/// was active before, to go back to when the condition ends (spec §7).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProfileHold {
    held: Option<(String, String)>,
}

impl ProfileHold {
    /// What to switch to now, if anything. `wanted`: the profile the
    /// automations ask for; `current`: the active one.
    pub fn step(&mut self, wanted: Option<&str>, current: &str) -> Option<String> {
        match (wanted, self.held.take()) {
            (Some(w), None) => {
                self.held = Some((w.to_string(), current.to_string()));
                (w != current).then(|| w.to_string())
            }
            (Some(w), Some((held, before))) => {
                self.held = Some((w.to_string(), before));
                (w != held).then(|| w.to_string())
            }
            // Someone chose another profile meanwhile: that one stays.
            (None, Some((held, before))) => (current == held && before != held).then_some(before),
            (None, None) => None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use base::fake::test_dir;

    #[test]
    fn saving_checks_and_writes_the_file() {
        let dir = test_dir("save");
        let mut fans = Fans::load(&dir);
        let bad = json!({ "config": { "groups": [{ "id": "a", "name": "" }] } });
        assert!(fans.save(&bad).is_err());
        assert!(!config_file(&dir).exists());
        let good = json!({ "config": { "groups": [{ "id": "front", "name": "Front" }] } });
        fans.save(&good).unwrap();
        assert_eq!(Fans::load(&dir).config.groups[0].name, "Front");
    }

    #[test]
    fn a_broken_file_is_kept_aside() {
        let dir = test_dir("broken");
        std::fs::write(config_file(&dir), "{ nope").unwrap();
        let fans = Fans::load(&dir);
        assert_eq!(fans.config, Config::default());
        assert!(dir.join("fans.json.invalid").exists());
    }

    #[test]
    fn a_held_profile_goes_back_to_the_one_before() {
        let mut h = ProfileHold::default();
        assert_eq!(h.step(None, "balanced"), None);
        assert_eq!(h.step(Some("game"), "balanced"), Some("game".into()));
        assert_eq!(
            h.step(Some("game"), "game"),
            None,
            "nothing new while it holds"
        );
        assert_eq!(h.step(None, "game"), Some("balanced".into()));
        assert_eq!(h.step(None, "balanced"), None);
    }

    #[test]
    fn a_change_of_hold_keeps_the_first_profile_to_go_back_to() {
        let mut h = ProfileHold::default();
        h.step(Some("game"), "quiet");
        assert_eq!(h.step(Some("full"), "game"), Some("full".into()));
        assert_eq!(h.step(None, "full"), Some("quiet".into()));
    }

    #[test]
    fn a_choice_of_the_user_during_the_hold_stays() {
        let mut h = ProfileHold::default();
        h.step(Some("game"), "balanced");
        // The user picks "quiet" by hand while the game runs.
        assert_eq!(h.step(None, "quiet"), None);
        // Already active: nothing to switch.
        let mut h = ProfileHold::default();
        assert_eq!(h.step(Some("game"), "game"), None);
        assert_eq!(h.step(None, "game"), None);
    }
}
