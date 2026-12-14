//! Writing fan outputs. Only the root service uses this.
//!
//! Paths come only from the own hwmon scan (folder + fixed file name), never
//! from a request. Files are opened for writing without `create`, so a wrong
//! path can never make a new file.

use super::model::{Fan, Inventory};
use serde::{Deserialize, Serialize};
use std::io;

/// What a fan had before Systems took it over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Original {
    pub enable: Option<u8>,
    pub pwm: Option<u8>,
}

pub trait FanBackend {
    fn scan(&mut self) -> Inventory;
    /// Systems can set this fan with this backend.
    fn controls(&self, fan: &Fan) -> bool;
    fn snapshot(&self, fan: &Fan) -> Original;
    /// Switches the chip to manual control.
    fn take(&mut self, fan: &Fan) -> io::Result<()>;
    /// Sets the output, 0–255.
    fn write(&mut self, fan: &Fan, pwm: u8) -> io::Result<()>;
    /// Gives the fan back as it was. Without a mode to go back to, it runs
    /// at full speed (spec §12.3).
    fn restore(&mut self, fan: &Fan, original: &Original) -> io::Result<()>;
    /// Last resort: full speed.
    fn full(&mut self, fan: &Fan) -> io::Result<()>;
    /// AMD cards with Overdrive: their curve and ranges.
    fn od_read(&self, _fan: &Fan) -> Option<super::amdgpu::OdCurve> {
        None
    }
    /// Writes the commands one by one (`super::amdgpu::commands`).
    fn od_write(&mut self, _fan: &Fan, _commands: &[String]) -> io::Result<()> {
        Err(io::Error::other("no Overdrive"))
    }
}

/// Percent to the 0–255 of the chip.
pub fn to_pwm(percent: u8) -> u8 {
    ((u32::from(percent.min(100)) * 255 + 50) / 100) as u8
}

#[cfg(unix)]
pub use unix::{Hwmon, System};

#[cfg(unix)]
mod unix {
    use super::super::model::{Control, Fan, Inventory};
    use super::{FanBackend, Original};
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};

    fn put(path: &Path, value: u8) -> io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)?;
        f.write_all(format!("{value}\n").as_bytes())
    }

    fn get(path: &Path) -> Option<u8> {
        std::fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    /// Generic hwmon: `pwmN` and `pwmN_enable` (mainboards, AIOs, hubs, laptops).
    pub struct Hwmon {
        sys: PathBuf,
    }

    impl Hwmon {
        pub fn new(sys: &Path) -> Self {
            Self {
                sys: sys.to_path_buf(),
            }
        }

        fn pwm(fan: &Fan) -> PathBuf {
            fan.dir.join(format!("pwm{}", fan.channel))
        }

        fn od(fan: &Fan) -> PathBuf {
            fan.dir.join("device/gpu_od/fan_ctrl/fan_curve")
        }

        fn enable(fan: &Fan) -> PathBuf {
            fan.dir.join(format!("pwm{}_enable", fan.channel))
        }
    }

    impl FanBackend for Hwmon {
        fn scan(&mut self) -> Inventory {
            super::super::hwmon::scan(&self.sys)
        }

        fn controls(&self, fan: &Fan) -> bool {
            matches!(fan.control, Control::Pwm | Control::PwmOnly)
                && !fan.dir.as_os_str().is_empty()
        }

        fn snapshot(&self, fan: &Fan) -> Original {
            Original {
                enable: get(&Self::enable(fan)),
                pwm: get(&Self::pwm(fan)),
            }
        }

        fn take(&mut self, fan: &Fan) -> io::Result<()> {
            if fan.control == Control::Pwm {
                put(&Self::enable(fan), 1)?;
            }
            Ok(())
        }

        fn write(&mut self, fan: &Fan, pwm: u8) -> io::Result<()> {
            put(&Self::pwm(fan), pwm)
        }

        fn restore(&mut self, fan: &Fan, original: &Original) -> io::Result<()> {
            match original.enable {
                Some(mode) if fan.control == Control::Pwm => {
                    if let Some(p) = original.pwm {
                        // Some chips refuse a value in automatic mode; the mode
                        // below is what counts.
                        let _ = put(&Self::pwm(fan), p);
                    }
                    put(&Self::enable(fan), mode)
                }
                _ => self.full(fan),
            }
        }

        fn od_read(&self, fan: &Fan) -> Option<super::super::amdgpu::OdCurve> {
            let text = std::fs::read_to_string(Self::od(fan)).ok()?;
            super::super::amdgpu::parse(&text)
        }

        fn od_write(&mut self, fan: &Fan, commands: &[String]) -> io::Result<()> {
            let path = Self::od(fan);
            for c in commands {
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&path)?;
                f.write_all(format!("{c}\n").as_bytes())?;
            }
            Ok(())
        }

        fn full(&mut self, fan: &Fan) -> io::Result<()> {
            if fan.control == Control::Pwm && put(&Self::enable(fan), 1).is_err() {
                // `0` is full speed on hwmon chips.
                return put(&Self::enable(fan), 0);
            }
            put(&Self::pwm(fan), 255)
        }
    }

    /// Everything of this PC: hwmon and, if its library is there, NVML.
    pub struct System {
        hwmon: Hwmon,
        nvml: Option<super::super::nvml::Nvml>,
    }

    impl System {
        pub fn new(sys: &Path) -> Self {
            Self {
                hwmon: Hwmon::new(sys),
                // Only with the real /sys: tests never touch a real card.
                nvml: (sys == Path::new("/sys"))
                    .then(super::super::nvml::Nvml::open)
                    .flatten(),
            }
        }
    }

    impl FanBackend for System {
        fn scan(&mut self) -> Inventory {
            let mut inv = self.hwmon.scan();
            if let Some(n) = &self.nvml {
                let (fans, sensors) = n.scan();
                inv.fans.extend(fans);
                inv.sensors.extend(sensors);
            }
            inv
        }

        fn controls(&self, fan: &Fan) -> bool {
            match fan.control {
                Control::Nvml => self.nvml.is_some(),
                _ => self.hwmon.controls(fan),
            }
        }

        fn snapshot(&self, fan: &Fan) -> Original {
            match fan.control {
                Control::Nvml => Original {
                    enable: None,
                    pwm: None,
                },
                _ => self.hwmon.snapshot(fan),
            }
        }

        fn take(&mut self, fan: &Fan) -> io::Result<()> {
            match fan.control {
                Control::Nvml => Ok(()),
                _ => self.hwmon.take(fan),
            }
        }

        fn write(&mut self, fan: &Fan, pwm: u8) -> io::Result<()> {
            match (&self.nvml, fan.control) {
                (Some(n), Control::Nvml) => {
                    n.set(&fan.id, ((u32::from(pwm) * 100 + 127) / 255) as u8)
                }
                _ => self.hwmon.write(fan, pwm),
            }
        }

        fn restore(&mut self, fan: &Fan, original: &Original) -> io::Result<()> {
            match (&self.nvml, fan.control) {
                (Some(n), Control::Nvml) => n.reset(&fan.id),
                _ => self.hwmon.restore(fan, original),
            }
        }

        fn full(&mut self, fan: &Fan) -> io::Result<()> {
            match (&self.nvml, fan.control) {
                (Some(n), Control::Nvml) => n.set(&fan.id, 100),
                _ => self.hwmon.full(fan),
            }
        }

        fn od_read(&self, fan: &Fan) -> Option<super::super::amdgpu::OdCurve> {
            self.hwmon.od_read(fan)
        }

        fn od_write(&mut self, fan: &Fan, commands: &[String]) -> io::Result<()> {
            self.hwmon.od_write(fan, commands)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::fake::{FakeSys, test_dir};
    use super::super::model::Control;
    use super::*;
    use std::path::Path;

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name))
            .unwrap()
            .trim()
            .to_string()
    }

    #[test]
    fn percent_maps_to_the_chip_range() {
        assert_eq!(
            [0, 1, 50, 99, 100, 120].map(to_pwm),
            [0, 3, 128, 252, 255, 255]
        );
    }

    #[test]
    fn take_write_and_restore() {
        let dir = test_dir("backend");
        let mut sys = FakeSys::new(&dir);
        let chip = sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")));
        chip.fan(1, 900, 120, 5);
        let mut b = Hwmon::new(&dir);
        let fan = b.scan().fans.remove(0);
        let original = b.snapshot(&fan);
        assert_eq!(
            original,
            Original {
                enable: Some(5),
                pwm: Some(120)
            }
        );
        b.take(&fan).unwrap();
        b.write(&fan, 77).unwrap();
        assert_eq!(
            (read(&chip.dir, "pwm1_enable"), read(&chip.dir, "pwm1")),
            ("1".into(), "77".into())
        );
        b.restore(&fan, &original).unwrap();
        assert_eq!(
            (read(&chip.dir, "pwm1_enable"), read(&chip.dir, "pwm1")),
            ("5".into(), "120".into())
        );
    }

    // Edge case 3: without `pwmN_enable` giving back means full speed.
    #[test]
    fn without_enable_restore_is_full_speed() {
        let dir = test_dir("backend-noenable");
        let mut sys = FakeSys::new(&dir);
        let chip = sys.chip("dell_smm", Some(("platform/dell_smm_hwmon", "platform")));
        chip.file("pwm1", "100").file("fan1_input", "2000");
        let mut b = Hwmon::new(&dir);
        let fan = b.scan().fans.remove(0);
        assert_eq!(fan.control, Control::PwmOnly);
        let original = b.snapshot(&fan);
        b.take(&fan).unwrap();
        b.write(&fan, 50).unwrap();
        b.restore(&fan, &original).unwrap();
        assert_eq!(read(&chip.dir, "pwm1"), "255");
        assert!(
            !chip.dir.join("pwm1_enable").exists(),
            "never creates files"
        );
    }

    #[test]
    fn read_only_fans_are_not_controlled() {
        let dir = test_dir("backend-ro");
        let mut sys = FakeSys::new(&dir);
        sys.chip("nct6683", Some(("platform/nct6683.2592", "platform")))
            .read_only("pwm1", "100");
        let mut b = Hwmon::new(&dir);
        let fan = b.scan().fans.remove(0);
        assert!(!b.controls(&fan));
    }

    // Edge case 5: writing to a fan whose driver is gone fails, without
    // creating anything.
    #[test]
    fn writing_to_a_gone_fan_fails_cleanly() {
        let dir = test_dir("backend-gone");
        let mut sys = FakeSys::new(&dir);
        let chip = sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")));
        chip.fan(1, 900, 120, 5);
        let mut b = Hwmon::new(&dir);
        let fan = b.scan().fans.remove(0);
        sys.unload(&chip);
        assert!(b.write(&fan, 10).is_err());
        assert!(!chip.dir.exists());
    }

    // A shorter value replaces a longer one completely.
    #[test]
    fn values_replace_the_whole_file() {
        let dir = test_dir("backend-truncate");
        let mut sys = FakeSys::new(&dir);
        let chip = sys.chip("nct6687", Some(("platform/nct6687.2592", "platform")));
        chip.fan(1, 900, 120, 5);
        let mut b = Hwmon::new(&dir);
        let fan = b.scan().fans.remove(0);
        b.write(&fan, 5).unwrap();
        assert_eq!(
            std::fs::read_to_string(chip.dir.join("pwm1")).unwrap(),
            "5\n"
        );
    }
}
