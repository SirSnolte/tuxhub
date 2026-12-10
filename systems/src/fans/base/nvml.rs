//! NVIDIA cards with the proprietary driver: fans through NVML
//! (`libnvidia-ml.so.1`, loaded with `dlopen` only if it is there; no
//! package needed). Speeds are percent; NVML reports no rpm for every card.
//!
//! Not tested on real hardware (no NVIDIA card at hand).

use super::model::{Control, Device, Fan, Sensor};
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

type Handle = *mut c_void;
type Init = unsafe extern "C" fn() -> c_int;
type Count = unsafe extern "C" fn(*mut c_uint) -> c_int;
type ByIndex = unsafe extern "C" fn(c_uint, *mut Handle) -> c_int;
type Text = unsafe extern "C" fn(Handle, *mut c_char, c_uint) -> c_int;
type NumFans = unsafe extern "C" fn(Handle, *mut c_uint) -> c_int;
type GetFan = unsafe extern "C" fn(Handle, c_uint, *mut c_uint) -> c_int;
type SetFan = unsafe extern "C" fn(Handle, c_uint, c_uint) -> c_int;
type DefaultFan = unsafe extern "C" fn(Handle, c_uint) -> c_int;
type Temp = unsafe extern "C" fn(Handle, c_int, *mut c_uint) -> c_int;

pub struct Nvml {
    count: Count,
    by_index: ByIndex,
    uuid: Text,
    num_fans: NumFans,
    get_fan: GetFan,
    set_fan: SetFan,
    default_fan: DefaultFan,
    temp: Temp,
}

// SAFETY: NVML is thread safe; the table holds only function pointers.
unsafe impl Send for Nvml {}

/// One card: its NVML handle and a stable name (its UUID).
struct Card {
    handle: Handle,
    uuid: String,
}

impl Nvml {
    /// Loads the library; `None` without it or when it does not start.
    pub fn open() -> Option<Self> {
        // SAFETY: plain dlopen/dlsym; the symbols are checked for null and
        // have the documented signatures of NVML.
        unsafe {
            let lib = libc::dlopen(
                c"libnvidia-ml.so.1".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            );
            if lib.is_null() {
                return None;
            }
            let sym = |name: &CStr| {
                let p = libc::dlsym(lib, name.as_ptr());
                (!p.is_null()).then_some(p)
            };
            let init: Init = std::mem::transmute(sym(c"nvmlInit_v2")?);
            let nvml = Self {
                count: std::mem::transmute::<*mut c_void, Count>(sym(c"nvmlDeviceGetCount_v2")?),
                by_index: std::mem::transmute::<*mut c_void, ByIndex>(sym(
                    c"nvmlDeviceGetHandleByIndex_v2",
                )?),
                uuid: std::mem::transmute::<*mut c_void, Text>(sym(c"nvmlDeviceGetUUID")?),
                num_fans: std::mem::transmute::<*mut c_void, NumFans>(sym(
                    c"nvmlDeviceGetNumFans",
                )?),
                get_fan: std::mem::transmute::<*mut c_void, GetFan>(sym(
                    c"nvmlDeviceGetFanSpeed_v2",
                )?),
                set_fan: std::mem::transmute::<*mut c_void, SetFan>(sym(
                    c"nvmlDeviceSetFanSpeed_v2",
                )?),
                default_fan: std::mem::transmute::<*mut c_void, DefaultFan>(sym(
                    c"nvmlDeviceSetDefaultFanSpeed_v2",
                )?),
                temp: std::mem::transmute::<*mut c_void, Temp>(sym(c"nvmlDeviceGetTemperature")?),
            };
            (init() == 0).then_some(nvml)
        }
    }

    fn cards(&self) -> Vec<Card> {
        let mut n: c_uint = 0;
        // SAFETY: valid out pointers; buffers sized as given.
        unsafe {
            if (self.count)(&mut n) != 0 {
                return Vec::new();
            }
            (0..n)
                .filter_map(|i| {
                    let mut handle: Handle = std::ptr::null_mut();
                    if (self.by_index)(i, &mut handle) != 0 {
                        return None;
                    }
                    let mut buf = [0 as c_char; 96];
                    if (self.uuid)(handle, buf.as_mut_ptr(), buf.len() as c_uint) != 0 {
                        return None;
                    }
                    let uuid = CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned();
                    Some(Card {
                        handle,
                        uuid: safe_id(&uuid),
                    })
                })
                .collect()
        }
    }

    fn find(&self, id: &str) -> Option<(Handle, c_uint)> {
        let (uuid, fan) = parse_id(id)?;
        let card = self.cards().into_iter().find(|c| c.uuid == uuid)?;
        Some((card.handle, fan))
    }

    pub fn scan(&self) -> (Vec<Fan>, Vec<Sensor>) {
        let (mut fans, mut sensors) = (Vec::new(), Vec::new());
        for card in self.cards() {
            let mut n: c_uint = 0;
            // SAFETY: valid handle from NVML and out pointers.
            unsafe {
                let mut t: c_uint = 0;
                // 0: NVML_TEMPERATURE_GPU.
                if (self.temp)(card.handle, 0, &mut t) == 0 {
                    sensors.push(Sensor {
                        id: format!("nvidia:{}:temp1", card.uuid),
                        chip: "nvidia".into(),
                        device: Device::Gpu,
                        label: "GPU".into(),
                        celsius: Some(f64::from(t)),
                    });
                }
                if (self.num_fans)(card.handle, &mut n) != 0 {
                    continue;
                }
                for f in 0..n {
                    let mut speed: c_uint = 0;
                    let ok = (self.get_fan)(card.handle, f, &mut speed) == 0;
                    let percent = ok.then(|| speed.min(100) as u8);
                    fans.push(Fan {
                        id: format!("nvidia:{}:fan{}", card.uuid, f + 1),
                        chip: "nvidia".into(),
                        device: Device::Gpu,
                        header: format!("fan{}", f + 1),
                        rpm: None,
                        pwm: percent.map(|p| ((u32::from(p) * 255 + 50) / 100) as u8),
                        percent,
                        enable: None,
                        control: Control::Nvml,
                        read_only: false,
                        pump: false,
                        dir: Default::default(),
                        channel: f + 1,
                    });
                }
            }
        }
        (fans, sensors)
    }

    pub fn set(&self, id: &str, percent: u8) -> std::io::Result<()> {
        let (h, fan) = self
            .find(id)
            .ok_or_else(|| std::io::Error::other("no such card"))?;
        // SAFETY: valid handle and fan index from NVML.
        let r = unsafe { (self.set_fan)(h, fan, c_uint::from(percent.min(100))) };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("NVML error {r}")))
        }
    }

    /// Back to the card's own control.
    pub fn reset(&self, id: &str) -> std::io::Result<()> {
        let (h, fan) = self
            .find(id)
            .ok_or_else(|| std::io::Error::other("no such card"))?;
        // SAFETY: valid handle and fan index from NVML.
        let r = unsafe { (self.default_fan)(h, fan) };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("NVML error {r}")))
        }
    }
}

/// UUIDs look like `GPU-1b2c…`; only plain characters go into IDs.
fn safe_id(uuid: &str) -> String {
    uuid.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(64)
        .collect()
}

/// `nvidia:<uuid>:fan<n>` → (uuid, NVML fan index).
fn parse_id(id: &str) -> Option<(&str, c_uint)> {
    let rest = id.strip_prefix("nvidia:")?;
    let (uuid, fan) = rest.rsplit_once(':')?;
    let n: c_uint = fan.strip_prefix("fan")?.parse().ok()?;
    (n >= 1).then(|| (uuid, n - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_name_card_and_fan() {
        assert_eq!(
            parse_id("nvidia:GPU-1b2c-33:fan2"),
            Some(("GPU-1b2c-33", 1))
        );
        assert_eq!(parse_id("nvidia:GPU-1:fan0"), None);
        assert_eq!(parse_id("amdgpu:pci/0000:03:00.0:pwm1"), None);
        assert_eq!(safe_id("GPU-ab:cd/../x"), "GPU-abcdx");
    }

    #[test]
    fn without_the_library_there_is_nothing() {
        // On PCs without the NVIDIA driver (like the test machine) this is
        // simply `None`; with it, it must not crash.
        if let Some(n) = Nvml::open() {
            let _ = n.scan();
        }
    }
}
