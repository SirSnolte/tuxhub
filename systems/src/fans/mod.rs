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

/// The part of the service of the user that answers the interface.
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

    pub fn get(&self) -> Value {
        let inv = inventory();
        json!({
            "sources": sources(&inv.sensors),
            "fans": inv.fans,
            "sensors": inv.sensors,
            "config": self.config,
        })
    }

    /// Checks and stores a new configuration from the interface.
    pub fn save(&mut self, params: &Value) -> Result<Value, (String, String)> {
        let raw = params
            .get("config")
            .ok_or_else(|| ("config".to_string(), "`config` is missing".to_string()))?;
        let config = Config::parse(&raw.to_string())?;
        let mut text = serde_json::to_string_pretty(&config).expect("serializable");
        text.push('\n');
        write_atomic(&self.file, text.as_bytes())
            .map_err(|e| ("config".to_string(), format!("could not save: {e}")))?;
        self.config = config;
        Ok(json!(self.config))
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
}
