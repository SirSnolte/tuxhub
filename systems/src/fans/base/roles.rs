//! Which sensor stands for processor, graphics card (hotspot), water and
//! mainboard. The tiles of the interface show them; the emergency rule
//! watches the first three.

use super::model::{Device, Sensor};
use serde::Serialize;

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

const HOTTEST: &[&str] = &["junction", "hotspot", "edge"];

/// The hottest spot of every graphics card.
pub fn cards(sensors: &[Sensor]) -> Vec<String> {
    let chip = |s: &Sensor| {
        s.id.rsplit_once(':')
            .map_or(s.id.clone(), |(c, _)| c.into())
    };
    let mut cards = std::collections::BTreeMap::<String, Vec<&Sensor>>::new();
    for s in sensors.iter().filter(|s| s.device == Device::Gpu) {
        cards.entry(chip(s)).or_default().push(s);
    }
    let best = |list: &Vec<&Sensor>| {
        let named = HOTTEST
            .iter()
            .find_map(|w| list.iter().find(|s| label_has(s, &[w])));
        named.unwrap_or(&list[0]).id.clone()
    };
    cards.values().map(best).collect()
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
        pick("gpu", of(Device::Gpu), HOTTEST),
        pick("water", water, &["coolant", "water", "liquid"]),
        pick("board", board, &["system", "mainboard", "motherboard"]),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::fake::{FakeSys, test_dir};
    use super::super::hwmon;
    use super::*;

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
    fn every_graphics_card_is_watched() {
        let dir = test_dir("cards");
        let mut sys = FakeSys::new(&dir);
        for (n, name) in ["03", "0a"].iter().enumerate() {
            let at = format!("pci0000:00/0000:{name}:00.0");
            let card = sys.chip("amdgpu", Some((&at, "pci")));
            card.temp(1, 50000, Some("edge"));
            if n == 0 {
                card.temp(2, 61000, Some("junction"));
            }
        }
        let got = cards(&hwmon::scan(&dir).sensors);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(
            got[0].ends_with("temp2") && got[1].ends_with("temp1"),
            "{got:?}"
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
}
