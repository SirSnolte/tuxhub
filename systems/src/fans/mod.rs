//! Fans and pumps: finding them, showing them and (from the root service)
//! controlling them. Spec: `tuxhub-intern/specs/systems-fans.md`.
//!
//! The service of the user answers `systems.fans.*` from the interface.
//! Reading hwmon needs no rights, so this part works without the root
//! service.

pub mod config;
#[cfg(all(test, unix))]
pub(crate) mod fake;
#[cfg(unix)]
pub mod hwmon;
pub mod model;

use crate::config::write_atomic;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub use config::Config;

pub use model::{Device, Inventory, Sensor};

pub fn config_file(config: &Path) -> PathBuf {
    config.join("fans.json")
}

/// What the tiles at the top show: one sensor per role.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Source {
    pub role: &'static str,
    pub sensor: String,
    pub label: String,
    pub celsius: Option<f64>,
}

fn label_has(s: &Sensor, words: &[&str]) -> bool {
    let l = s.label.to_ascii_lowercase();
    words.iter().any(|w| l.contains(w))
}

/// Picks the sensor for CPU, graphics card (hotspot), water (only if there
/// is one) and mainboard.
pub fn sources(sensors: &[Sensor]) -> Vec<Source> {
    let pick = |role: &'static str, list: Vec<&Sensor>, prefer: &[&str]| {
        // The first word of `prefer` wins over the later ones.
        let s = prefer
            .iter()
            .find_map(|w| list.iter().find(|s| label_has(s, &[w])))
            .or_else(|| list.first())?;
        // `temp1` says nothing; the driver name says more.
        let plain = s
            .label
            .strip_prefix("temp")
            .is_some_and(|n| n.parse::<u32>().is_ok());
        Some(Source {
            role,
            sensor: s.id.clone(),
            label: if plain {
                s.id.split(':').next().unwrap_or_default().to_string()
            } else {
                s.label.clone()
            },
            celsius: s.celsius,
        })
    };
    let of = |d: Device| sensors.iter().filter(|s| s.device == d).collect::<Vec<_>>();
    let water: Vec<&Sensor> = sensors
        .iter()
        .filter(|s| {
            label_has(s, &["coolant", "water", "liquid"])
                || (s.device == Device::Cooler && !label_has(s, &["fan"]))
        })
        .collect();
    // ACPI zones are a last resort for the board: often a copy of the CPU.
    let mut board = of(Device::Board);
    board.sort_by_key(|s| s.id.starts_with("acpitz:"));
    [
        pick("cpu", of(Device::Cpu), &["package", "tctl", "tdie"]),
        pick("gpu", of(Device::Gpu), &["junction", "hotspot", "edge"]),
        pick("water", water, &["coolant", "water", "liquid"]),
        pick("board", board, &["system", "mainboard", "motherboard"]),
    ]
    .into_iter()
    .flatten()
    .collect()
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
    use fake::{FakeSys, test_dir};

    #[test]
    fn sources_pick_package_hotspot_water_and_board() {
        let dir = test_dir("sources");
        let mut sys = FakeSys::new(&dir);
        sys.chip("coretemp", Some(("platform/coretemp.0", "platform")))
            .temp(1, 48000, Some("Package id 0"))
            .temp(2, 44000, Some("Core 0"));
        sys.chip("amdgpu", Some(("pci0000:00/0000:03:00.0", "pci")))
            .temp(1, 50000, Some("edge"))
            .temp(2, 61000, Some("junction"));
        sys.chip("acpitz", None).temp(1, 27800, None);
        sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")))
            .temp(1, 36000, Some("System"));
        let inv = hwmon::scan(&dir);
        let got: Vec<_> = sources(&inv.sensors)
            .into_iter()
            .map(|s| (s.role, s.label, s.celsius))
            .collect();
        assert_eq!(
            got,
            [
                ("cpu", "Package id 0".to_string(), Some(48.0)),
                ("gpu", "junction".to_string(), Some(61.0)),
                ("board", "System".to_string(), Some(36.0)),
            ]
        );
    }

    #[test]
    fn water_shows_only_with_a_sensor() {
        let dir = test_dir("water");
        let mut sys = FakeSys::new(&dir);
        sys.chip("kraken3", Some(("usb1/1-3/1-3:1.0", "hid")))
            .temp(1, 31500, Some("Coolant temp"));
        let inv = hwmon::scan(&dir);
        let s = sources(&inv.sensors);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].role, s[0].celsius), ("water", Some(31.5)));
    }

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
