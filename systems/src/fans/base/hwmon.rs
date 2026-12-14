//! Finds fans, pumps and temperature sensors in hwmon (`/sys/class/hwmon`)
//! and reads their values. Nothing here writes.
//!
//! Every fan and sensor gets an ID from driver name, device and channel,
//! for example `nct6687:platform/nct6687.2592:pwm3`. The `hwmonN` number is
//! left out on purpose: the kernel hands those out in load order, so they
//! change between boots.

pub use super::model::{Control, Device, Fan, Inventory, Sensor};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Highest channel number looked at (`pwm1`…, `fan1`…, `temp1`…).
const CHANNELS: u32 = 32;

fn read(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn read_num<T: std::str::FromStr>(path: &Path) -> Option<T> {
    read(path)?.parse().ok()
}

/// Root may write the file (the driver allows changing it).
fn writable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o200 != 0)
}

/// `platform/nct6687.2592`, `pci/0000:03:00.0`, or `virtual/<name>` for
/// chips without a device.
fn device_key(sys: &Path, dir: &Path, name: &str) -> String {
    let Ok(device) = std::fs::canonicalize(dir.join("device")) else {
        return format!("virtual/{name}");
    };
    let last = device
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let subsystem = std::fs::canonicalize(device.join("subsystem"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    match subsystem {
        Some(bus) => format!("{bus}/{last}"),
        None => {
            let devices = std::fs::canonicalize(sys.join("devices")).unwrap_or_default();
            device
                .strip_prefix(&devices)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(last)
        }
    }
}

fn device_of(name: &str, key: &str) -> Device {
    let n = name.to_ascii_lowercase();
    let has = |list: &[&str]| list.iter().any(|p| n.starts_with(p));
    if has(&[
        "coretemp",
        "k10temp",
        "k8temp",
        "zenpower",
        "cpu_thermal",
        "via_cputemp",
    ]) {
        Device::Cpu
    } else if has(&["amdgpu", "radeon", "nouveau", "i915", "xe", "nvidia"]) {
        Device::Gpu
    } else if has(&["nvme", "drivetemp"]) {
        Device::Drive
    } else if has(&["spd5118", "jc42", "ee1004"]) {
        Device::Memory
    } else if has(&[
        "kraken",
        "nzxt",
        "corsair",
        "aquacomputer",
        "d5next",
        "quadro",
        "octo",
        "highflow",
        "gigabyte_waterforce",
        "asus_rog_ryujin",
        "nzxtsmart",
    ]) || key.starts_with("usb/")
        || key.starts_with("hid/")
    {
        Device::Cooler
    } else if key.starts_with("platform/") || has(&["acpitz", "nct", "it87", "it8", "f71", "w83"]) {
        Device::Board
    } else {
        Device::Other
    }
}

/// All hwmon devices below `sys` (normally `/sys`), with the key of each.
fn chips(sys: &Path) -> Vec<(String, String, PathBuf)> {
    let mut out: Vec<(String, String, PathBuf)> = Vec::new();
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(sys.join("class/hwmon"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::canonicalize(e.path()).ok())
        .collect();
    // Same order on every boot, whatever the numbers are.
    let mut keyed: Vec<(String, String, PathBuf)> = dirs
        .drain(..)
        .filter_map(|dir| {
            let name = read(&dir.join("name"))?;
            let key = device_key(sys, &dir, &name);
            Some((name, key, dir))
        })
        .collect();
    keyed.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    for (name, key, dir) in keyed {
        // Two chips with the same driver on one device (rare): number them.
        let n = seen.entry(format!("{name}:{key}")).or_default();
        *n += 1;
        let key = if *n == 1 { key } else { format!("{key}#{n}") };
        out.push((name, key, dir));
    }
    out
}

/// Reads everything below `sys` (normally `/sys`).
pub fn scan(sys: &Path) -> Inventory {
    let mut inv = Inventory::default();
    for (name, key, dir) in chips(sys) {
        let device = device_of(&name, &key);
        let od = dir.join("device/gpu_od/fan_ctrl/fan_curve").exists();
        for n in 1..=CHANNELS {
            let pwm_path = dir.join(format!("pwm{n}"));
            let fan_path = dir.join(format!("fan{n}_input"));
            let has_pwm = pwm_path.exists();
            if !has_pwm && !fan_path.exists() {
                continue;
            }
            let label = read(&dir.join(format!("fan{n}_label")));
            let pwm: Option<u8> = has_pwm.then(|| read_num(&pwm_path)).flatten();
            let enable: Option<u8> = read_num(&dir.join(format!("pwm{n}_enable")));
            let control = if !has_pwm {
                Control::None
            } else if device == Device::Gpu && name == "amdgpu" && od {
                Control::AmdgpuOd
            } else if !writable(&pwm_path) {
                Control::None
            } else if dir.join(format!("pwm{n}_enable")).exists() {
                Control::Pwm
            } else {
                Control::PwmOnly
            };
            let channel = if has_pwm { "pwm" } else { "fan" };
            inv.fans.push(Fan {
                id: format!("{name}:{key}:{channel}{n}"),
                chip: name.clone(),
                device,
                pump: label
                    .as_deref()
                    .is_some_and(|l| l.to_ascii_lowercase().contains("pump")),
                header: label.unwrap_or_else(|| format!("{channel}{n}")),
                rpm: read_num(&fan_path),
                pwm,
                percent: pwm.map(|p| ((p as u32 * 100 + 127) / 255) as u8),
                enable,
                read_only: has_pwm && control == Control::None,
                control,
                dir: dir.clone(),
                channel: n,
            });
        }
        for n in 1..=CHANNELS {
            let input = dir.join(format!("temp{n}_input"));
            if !input.exists() {
                continue;
            }
            let celsius = read_num::<i64>(&input)
                .map(|m| m as f64 / 1000.0)
                .filter(|c| (-40.0..=200.0).contains(c));
            inv.sensors.push(Sensor {
                id: format!("{name}:{key}:temp{n}"),
                chip: name.clone(),
                device,
                label: read(&dir.join(format!("temp{n}_label")))
                    .unwrap_or_else(|| format!("temp{n}")),
                celsius,
            });
        }
    }
    inv
}

#[cfg(test)]
mod tests {
    use super::super::fake::{FakeSys, test_dir};
    use super::*;

    fn ids(inv: &Inventory) -> Vec<&str> {
        inv.fans.iter().map(|f| f.id.as_str()).collect()
    }

    #[test]
    fn board_fans_get_ids_from_driver_device_and_channel() {
        let dir = test_dir("board");
        let mut sys = FakeSys::new(&dir);
        sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")))
            .fan(1, 1200, 128, 5)
            .file("fan1_label", "CPU Fan")
            .fan(2, 800, 90, 1);
        let inv = scan(&dir);
        assert_eq!(
            ids(&inv),
            [
                "nct6687:platform/nct6687.2592:pwm1",
                "nct6687:platform/nct6687.2592:pwm2"
            ]
        );
        let f = &inv.fans[0];
        assert_eq!(f.header, "CPU Fan");
        assert_eq!(
            (f.rpm, f.pwm, f.percent, f.enable),
            (Some(1200), Some(128), Some(50), Some(5))
        );
        assert_eq!(f.control, Control::Pwm);
        assert_eq!(f.device, Device::Board);
        assert_eq!(inv.fans[1].header, "pwm2");
    }

    // Edge case 4: hwmon numbers change after a reboot, the IDs do not.
    #[test]
    fn ids_survive_new_hwmon_numbers() {
        let dir = test_dir("renumber");
        let mut sys = FakeSys::new(&dir);
        sys.chip_numbered(3, "nct6687", Some(("platform/nct6687.2592", "platform")))
            .fan(1, 900, 100, 1);
        sys.chip_numbered(
            5,
            "amdgpu",
            Some(("pci0000:00/0000:00:01.0/0000:03:00.0", "pci")),
        )
        .fan(1, 0, 0, 2);
        let before = ids(&scan(&dir))
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>();

        let mut sys = FakeSys::new(&dir);
        sys.chip_numbered(
            7,
            "amdgpu",
            Some(("pci0000:00/0000:00:01.0/0000:03:00.0", "pci")),
        )
        .fan(1, 0, 0, 2);
        sys.chip_numbered(1, "nct6687", Some(("platform/nct6687.2592", "platform")))
            .fan(1, 900, 100, 1);
        let after = scan(&dir);
        assert_eq!(ids(&after), before);
        assert!(after.fan("amdgpu:pci/0000:03:00.0:pwm1").is_some());
    }

    // Edge case 1: a fan without tach can be set, but has no speed.
    #[test]
    fn fan_without_tach_is_controllable_without_rpm() {
        let dir = test_dir("notach");
        let mut sys = FakeSys::new(&dir);
        sys.chip("it87", Some(("platform/it87.2608", "platform")))
            .file("pwm3", "77")
            .file("pwm3_enable", "2");
        let inv = scan(&dir);
        let f = inv.fan("it87:platform/it87.2608:pwm3").unwrap();
        assert_eq!(f.rpm, None);
        assert_eq!(f.control, Control::Pwm);
    }

    // Edge case 2: a tach without PWM output is only shown.
    #[test]
    fn tach_without_pwm_is_read_only() {
        let dir = test_dir("tachonly");
        let mut sys = FakeSys::new(&dir);
        sys.chip("nct6683", Some(("platform/nct6683.2592", "platform")))
            .file("fan4_input", "650")
            .file("fan4_label", "SYS Fan 2");
        let inv = scan(&dir);
        let f = inv.fan("nct6683:platform/nct6683.2592:fan4").unwrap();
        assert_eq!((f.rpm, f.pwm, f.control), (Some(650), None, Control::None));
        assert!(!f.read_only);
    }

    // Edge case 3: without `pwmN_enable` Systems can only set values.
    #[test]
    fn pwm_without_enable_is_pwm_only() {
        let dir = test_dir("noenable");
        let mut sys = FakeSys::new(&dir);
        sys.chip("dell_smm", Some(("platform/dell_smm_hwmon", "platform")))
            .file("fan1_input", "2400")
            .file("pwm1", "128");
        assert_eq!(scan(&dir).fans[0].control, Control::PwmOnly);
    }

    // The in-kernel nct6683 shows PWM on MSI boards but does not allow
    // writing it: the fan is shown, but marked as read-only.
    #[test]
    fn read_only_pwm_is_not_controllable() {
        let dir = test_dir("readonly");
        let mut sys = FakeSys::new(&dir);
        sys.chip("nct6683", Some(("platform/nct6683.2592", "platform")))
            .read_only("pwm1", "102")
            .file("fan1_input", "1100");
        let f = scan(&dir).fans.remove(0);
        assert_eq!(f.control, Control::None);
        assert!(f.read_only);
        assert_eq!(f.percent, Some(40));
    }

    #[test]
    fn amd_cards_need_overdrive_for_control() {
        let dir = test_dir("amdgpu");
        let mut sys = FakeSys::new(&dir);
        let gpu = sys.chip("amdgpu", Some(("pci0000:00/0000:03:00.0", "pci")));
        gpu.read_only("pwm1", "0")
            .file("pwm1_enable", "2")
            .file("fan1_input", "0");
        gpu.temp(2, 61000, Some("junction"));
        let f = scan(&dir).fans.remove(0);
        assert_eq!((f.device, f.control), (Device::Gpu, Control::None));

        gpu.device_file("gpu_od/fan_ctrl/fan_curve", "OD_FAN_CURVE:\n0: 0C 0%\n");
        let inv = scan(&dir);
        assert_eq!(inv.fans[0].control, Control::AmdgpuOd);
        assert_eq!(inv.sensors[0].label, "junction");
        assert_eq!(inv.sensors[0].celsius, Some(61.0));
    }

    // Edge case 6 (reading side): a sensor without value has none.
    #[test]
    fn sensor_without_value_has_none() {
        let dir = test_dir("nodata");
        let mut sys = FakeSys::new(&dir);
        sys.chip("coretemp", Some(("platform/coretemp.0", "platform")))
            .temp(1, 45000, Some("Package id 0"))
            .file("temp2_input", "")
            .file("temp3_input", "999999");
        let inv = scan(&dir);
        let values: Vec<_> = inv.sensors.iter().map(|s| s.celsius).collect();
        assert_eq!(values, [Some(45.0), None, None]);
        assert_eq!(inv.sensors[0].device, Device::Cpu);
    }

    // Edge case 5: the driver goes away while running.
    #[test]
    fn unloaded_driver_removes_its_fans() {
        let dir = test_dir("unload");
        let mut sys = FakeSys::new(&dir);
        let chip = sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")));
        chip.fan(1, 700, 80, 1);
        sys.chip("coretemp", Some(("platform/coretemp.0", "platform")))
            .temp(1, 40000, None);
        assert_eq!(scan(&dir).fans.len(), 1);
        sys.unload(&chip);
        let inv = scan(&dir);
        assert!(inv.fans.is_empty());
        assert_eq!(inv.sensors.len(), 1);
    }

    #[test]
    fn devices_are_recognized() {
        let cases = [
            ("coretemp", "platform/coretemp.0", Device::Cpu),
            ("k10temp", "pci/0000:00:18.3", Device::Cpu),
            ("amdgpu", "pci/0000:03:00.0", Device::Gpu),
            ("nvme", "nvme/nvme0", Device::Drive),
            ("spd5118", "i2c/0-0051", Device::Memory),
            ("kraken3", "hid/0003:1E71:2007.0004", Device::Cooler),
            ("nct6687", "platform/nct6687.2592", Device::Board),
            ("acpitz", "virtual/acpitz", Device::Board),
            ("hidpp_battery_0", "virtual/hidpp_battery_0", Device::Other),
        ];
        for (name, key, want) in cases {
            assert_eq!(device_of(name, key), want, "{name}");
        }
    }

    #[test]
    fn pumps_are_recognized_by_label() {
        let dir = test_dir("pump");
        let mut sys = FakeSys::new(&dir);
        sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")))
            .fan(2, 3000, 200, 1)
            .file("fan2_label", "Pump Fan");
        assert!(scan(&dir).fans[0].pump);
    }
}
