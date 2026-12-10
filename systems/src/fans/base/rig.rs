//! A simulated PC for tests (spec §14): fans with start and stop point,
//! inertia and a little noise, a fan on a DC header that ignores PWM, and
//! temperatures that rise with load and fall with air flow. It is a
//! `FanBackend`, so the root service runs on it unchanged; time only moves
//! when the test says so.

use super::backend::{FanBackend, Original};
use super::model::{Control, Device, Fan, Inventory, Sensor};
use std::io;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct SimFan {
    pub id: String,
    pub header: String,
    pub max_rpm: f64,
    /// Lowest output at which a running fan keeps turning.
    pub stop: f64,
    /// Lowest output at which a standing fan starts.
    pub start: f64,
    /// On a DC header: the speed does not follow PWM.
    pub dc: bool,
    pub pump: bool,
    /// The chip refuses writes.
    pub broken: bool,
    pub pwm: u8,
    pub enable: u8,
    pub rpm: f64,
    /// Share of the cooling this fan gives the processor (0–1).
    pub cools: f64,
    /// Share of the top speed just above the stop point.
    pub base: f64,
}

impl SimFan {
    pub fn new(n: u32, max_rpm: f64, stop: f64, start: f64) -> Self {
        Self {
            id: format!("nct6687:platform/nct6687.2592:pwm{n}"),
            header: format!("System Fan #{n}"),
            max_rpm,
            stop,
            start,
            dc: false,
            pump: false,
            broken: false,
            pwm: 128,
            enable: 5,
            rpm: max_rpm * 0.5,
            cools: 1.0,
            base: 0.15,
        }
    }

    fn percent(&self) -> f64 {
        f64::from(self.pwm) * 100.0 / 255.0
    }

    /// Speed it heads for at the current output.
    fn target(&self) -> f64 {
        if self.dc {
            return self.max_rpm * 0.6;
        }
        let p = self.percent();
        let running = self.rpm > 30.0;
        let on = if running {
            p >= self.stop
        } else {
            p >= self.start
        };
        if !on {
            return 0.0;
        }
        self.max_rpm * (self.base + (1.0 - self.base) * (p / 100.0).powf(0.9))
    }
}

#[derive(Debug)]
pub struct State {
    pub fans: Vec<SimFan>,
    /// °C of processor, graphics card and water.
    pub cpu: f64,
    pub gpu: f64,
    pub water: Option<f64>,
    /// 0–1: how hard processor and graphics card work.
    pub cpu_load: f64,
    pub gpu_load: f64,
    pub ambient: f64,
    pub time: f64,
    /// Fixed sensor values (a broken sensor gives `None`).
    pub cpu_sensor_broken: bool,
    seed: u64,
}

/// A handle to the simulated PC; clones share it.
#[derive(Clone)]
pub struct FakeRig(pub Arc<Mutex<State>>);

pub const CPU: &str = "coretemp:platform/coretemp.0:temp1";
pub const GPU: &str = "amdgpu:pci/0000:03:00.0:temp2";
pub const WATER: &str = "kraken3:hid/0003:1E71:2007.0001:temp1";

impl FakeRig {
    pub fn new(fans: Vec<SimFan>) -> Self {
        Self(Arc::new(Mutex::new(State {
            fans,
            cpu: 45.0,
            gpu: 50.0,
            water: None,
            cpu_load: 0.05,
            gpu_load: 0.02,
            ambient: 25.0,
            time: 0.0,
            cpu_sensor_broken: false,
            seed: 7,
        })))
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }

    pub fn fan(&self, id: &str) -> SimFan {
        self.with(|s| s.fans.iter().find(|f| f.id == id).cloned().unwrap())
    }

    /// Lets `dt` seconds pass.
    pub fn advance(&self, dt: f64) {
        self.with(|s| {
            s.time += dt;
            for f in &mut s.fans {
                // Fans with BIOS control (`enable` ≠ 1) keep their speed.
                let target = f.target();
                let k = 1.0 - (-dt / 0.6).exp();
                f.rpm += (target - f.rpm) * k;
                if f.rpm < 30.0 && target == 0.0 {
                    f.rpm = 0.0;
                }
            }
            // Air flow: the share of full speed, weighted by what each fan
            // cools.
            let flow: f64 = s
                .fans
                .iter()
                .map(|f| f.cools * f.rpm / f.max_rpm.max(1.0))
                .sum::<f64>()
                / s.fans.iter().map(|f| f.cools).sum::<f64>().max(0.1);
            // Watts in, watts out through air flow, a thermal mass of about
            // a minute: idle ≈ 33 °C, full load with full air ≈ 55 °C.
            let step = |t: f64, load: f64, ambient: f64| {
                let heat = 40.0 * load + 5.0;
                let cool = (0.3 + 1.2 * flow) * (t - ambient);
                t + (heat - cool) / 60.0 * dt
            };
            s.cpu = step(s.cpu, s.cpu_load, s.ambient);
            s.gpu = step(s.gpu, s.gpu_load, s.ambient);
            if let Some(w) = s.water {
                s.water = Some(w + (0.02 * (s.cpu - w) - 0.01 * flow * (w - s.ambient)) * dt);
            }
        });
    }

    /// A small, repeatable noise (±0.5 %).
    fn noise(s: &mut State) -> f64 {
        s.seed = s
            .seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((s.seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 0.01
    }
}

impl FanBackend for FakeRig {
    fn scan(&mut self) -> Inventory {
        self.with(|s| {
            let mut inv = Inventory::default();
            for i in 0..s.fans.len() {
                let n = Self::noise(s);
                let f = &s.fans[i];
                let rpm = if f.rpm < 1.0 {
                    0
                } else {
                    (f.rpm * (1.0 + n)).round() as u32
                };
                inv.fans.push(Fan {
                    id: f.id.clone(),
                    chip: "nct6687".into(),
                    device: Device::Board,
                    header: f.header.clone(),
                    rpm: Some(rpm),
                    pwm: Some(f.pwm),
                    percent: Some(((u32::from(f.pwm) * 100 + 127) / 255) as u8),
                    enable: Some(f.enable),
                    control: Control::Pwm,
                    read_only: false,
                    pump: f.pump,
                    dir: Default::default(),
                    channel: 0,
                });
            }
            let sensor = |id: &str, label: &str, device, value| Sensor {
                id: id.into(),
                chip: id.split(':').next().unwrap_or_default().into(),
                device,
                label: label.into(),
                celsius: value,
            };
            let jitter = Self::noise(s) * 20.0;
            let cpu = (!s.cpu_sensor_broken).then_some(s.cpu + jitter);
            inv.sensors
                .push(sensor(CPU, "Package id 0", Device::Cpu, cpu));
            inv.sensors
                .push(sensor(GPU, "junction", Device::Gpu, Some(s.gpu - jitter)));
            if let Some(w) = s.water {
                inv.sensors.push(sensor(
                    WATER,
                    "Coolant temp",
                    Device::Cooler,
                    Some(w + jitter / 10.0),
                ));
            }
            inv
        })
    }

    fn controls(&self, _fan: &Fan) -> bool {
        true
    }

    fn snapshot(&self, fan: &Fan) -> Original {
        let f = self.fan(&fan.id);
        Original {
            enable: Some(f.enable),
            pwm: Some(f.pwm),
        }
    }

    fn take(&mut self, fan: &Fan) -> io::Result<()> {
        self.set(&fan.id, |f| f.enable = 1)
    }

    fn write(&mut self, fan: &Fan, pwm: u8) -> io::Result<()> {
        self.set(&fan.id, |f| f.pwm = pwm)
    }

    fn restore(&mut self, fan: &Fan, original: &Original) -> io::Result<()> {
        self.set(&fan.id, |f| {
            f.enable = original.enable.unwrap_or(5);
            f.pwm = original.pwm.unwrap_or(255);
        })
    }

    fn full(&mut self, fan: &Fan) -> io::Result<()> {
        self.set(&fan.id, |f| f.pwm = 255)
    }
}

impl FakeRig {
    fn set(&self, id: &str, change: impl FnOnce(&mut SimFan)) -> io::Result<()> {
        self.with(|s| {
            let f = s
                .fans
                .iter_mut()
                .find(|f| f.id == id)
                .ok_or_else(|| io::Error::other("no such fan"))?;
            if f.broken {
                return Err(io::Error::other("write refused"));
            }
            change(f);
            Ok(())
        })
    }
}
