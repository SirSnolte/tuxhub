//! What Systems knows about fans and sensors, on every platform.

use serde::Serialize;

/// What a chip is part of; the interface sorts and names by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    Cpu,
    Gpu,
    Board,
    Cooler,
    Drive,
    Memory,
    Other,
}

/// How Systems could set a fan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    /// `pwmN` and `pwmN_enable` can be written.
    Pwm,
    /// `pwmN` can be written, `pwmN_enable` is missing: Systems can set a
    /// value but not hand back to the chip's own control.
    PwmOnly,
    /// AMD cards with Overdrive: a 5-point curve in `gpu_od/fan_ctrl`.
    AmdgpuOd,
    /// NVIDIA cards with the proprietary driver, through NVML.
    Nvml,
    /// Windows: through LibreHardwareMonitor.
    Lhm,
    /// Only readable.
    None,
}

#[derive(Debug, Clone, Serialize)]
pub struct Fan {
    pub id: String,
    pub chip: String,
    pub device: Device,
    /// `fanN_label` or `pwmN` of the driver, for example `CPU_FAN`.
    pub header: String,
    pub rpm: Option<u32>,
    /// 0–255 as the chip has it.
    pub pwm: Option<u8>,
    pub percent: Option<u8>,
    /// `pwmN_enable`: 0 full speed, 1 manual, 2+ automatic of the chip.
    pub enable: Option<u8>,
    pub control: Control,
    /// The driver shows the PWM value but does not allow writing it.
    pub read_only: bool,
    /// The label says it is a pump.
    pub pump: bool,
    /// hwmon folder and channel number; only the root service writes there,
    /// and never sends them out.
    #[serde(skip)]
    pub dir: std::path::PathBuf,
    #[serde(skip)]
    pub channel: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sensor {
    pub id: String,
    pub chip: String,
    pub device: Device,
    pub label: String,
    /// Missing if the driver had no value (`-ENODATA`, read error).
    pub celsius: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Inventory {
    pub fans: Vec<Fan>,
    pub sensors: Vec<Sensor>,
}

impl Inventory {
    pub fn fan(&self, id: &str) -> Option<&Fan> {
        self.fans.iter().find(|f| f.id == id)
    }
}
