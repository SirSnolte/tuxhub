//! A fake `/sys` for tests: hwmon devices with fans, PWM outputs and
//! temperature sensors, laid out like the kernel does it.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

pub struct FakeSys {
    pub root: PathBuf,
    next: u32,
}

/// One hwmon device under construction.
pub struct Chip {
    pub dir: PathBuf,
    pub device: Option<PathBuf>,
}

impl FakeSys {
    pub fn new(root: &Path) -> Self {
        let _ = std::fs::remove_dir_all(root);
        std::fs::create_dir_all(root.join("class/hwmon")).unwrap();
        Self {
            root: root.to_path_buf(),
            next: 0,
        }
    }

    /// Adds `hwmon<N>` for `name`. `device` is the path below `devices/`
    /// (for example `platform/nct6687.2592`), `subsystem` its bus.
    pub fn chip(&mut self, name: &str, device: Option<(&str, &str)>) -> Chip {
        self.chip_numbered(self.next, name, device)
    }

    /// Like `chip`, with a fixed `hwmon<n>` number (they change on reboot).
    pub fn chip_numbered(&mut self, n: u32, name: &str, device: Option<(&str, &str)>) -> Chip {
        self.next = self.next.max(n + 1);
        let link = self.root.join(format!("class/hwmon/hwmon{n}"));
        let (dir, dev) = match device {
            Some((path, subsystem)) => {
                let dev = self.root.join("devices").join(path);
                let dir = dev.join(format!("hwmon/hwmon{n}"));
                std::fs::create_dir_all(&dir).unwrap();
                let bus = self.root.join("bus").join(subsystem);
                std::fs::create_dir_all(&bus).unwrap();
                let _ = std::fs::remove_file(dev.join("subsystem"));
                symlink(&bus, dev.join("subsystem")).unwrap();
                symlink(&dev, dir.join("device")).unwrap();
                (dir, Some(dev))
            }
            None => {
                let dir = self.root.join(format!("devices/virtual/hwmon/hwmon{n}"));
                std::fs::create_dir_all(&dir).unwrap();
                (dir, None)
            }
        };
        symlink(&dir, &link).unwrap();
        let chip = Chip { dir, device: dev };
        chip.file("name", name);
        chip
    }

    /// Removes every hwmon device (the driver was unloaded).
    pub fn unload(&self, chip: &Chip) {
        for e in std::fs::read_dir(self.root.join("class/hwmon"))
            .unwrap()
            .flatten()
        {
            if std::fs::canonicalize(e.path()).ok() == std::fs::canonicalize(&chip.dir).ok() {
                std::fs::remove_file(e.path()).unwrap();
            }
        }
        std::fs::remove_dir_all(&chip.dir).unwrap();
    }
}

impl Chip {
    /// A file the kernel lets root write (mode 0644).
    pub fn file(&self, name: &str, value: &str) -> &Self {
        let path = self.dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, format!("{value}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        self
    }

    /// A file only readable (mode 0444), as drivers show values they
    /// cannot change.
    pub fn read_only(&self, name: &str, value: &str) -> &Self {
        self.file(name, value);
        std::fs::set_permissions(self.dir.join(name), std::fs::Permissions::from_mode(0o444))
            .unwrap();
        self
    }

    /// A file below the device (for example `gpu_od/fan_ctrl/fan_curve`).
    pub fn device_file(&self, name: &str, value: &str) -> &Self {
        let path = self.device.as_ref().expect("chip has a device").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, value).unwrap();
        self
    }

    /// A fan header with tach and PWM output.
    pub fn fan(&self, n: u32, rpm: u32, pwm: u8, enable: u8) -> &Self {
        self.file(&format!("fan{n}_input"), &rpm.to_string())
            .file(&format!("pwm{n}"), &pwm.to_string())
            .file(&format!("pwm{n}_enable"), &enable.to_string())
    }

    pub fn temp(&self, n: u32, millicelsius: i64, label: Option<&str>) -> &Self {
        self.file(&format!("temp{n}_input"), &millicelsius.to_string());
        if let Some(l) = label {
            self.file(&format!("temp{n}_label"), l);
        }
        self
    }
}

/// A fresh, empty folder for one test.
pub fn test_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("tuxhub-systems-fans-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
