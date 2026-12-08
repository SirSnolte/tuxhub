//! Hardware on Windows, read without administrator rights: the SMBIOS
//! tables (mainboard, memory modules), the registry (graphics cards),
//! performance counters (graphics load and memory) and the power status.
//!
//! Not available yet (shown as such, never as 0): temperatures, drive
//! models and health, fans.

use super::{Battery, Drive, Gpu, GpuValues, Item, Module, Partition, Spec, slug, smbios};
use std::sync::Mutex;
use sysinfo::{DiskKind, Disks};

fn firmware_table() -> Vec<u8> {
    use windows_sys::Win32::System::SystemInformation::{GetSystemFirmwareTable, RSMB};
    // SAFETY: the first call asks for the size; the second fills a buffer of
    // exactly that size.
    unsafe {
        let size = GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0);
        if size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize];
        let got = GetSystemFirmwareTable(RSMB, 0, buf.as_mut_ptr(), size);
        buf.truncate(got as usize);
        // The raw data starts after an 8-byte header (version and length).
        buf.get(8..).map(<[u8]>::to_vec).unwrap_or_default()
    }
}

pub fn board() -> Vec<Spec> {
    smbios::board(&firmware_table())
        .into_iter()
        .map(|(k, v)| Spec::new(k, v))
        .collect()
}

pub fn memory_modules() -> Vec<Module> {
    smbios::memory(&firmware_table())
}

// ---------------------------------------------------------------- GPUs

/// Graphics cards are told apart by their position in the registry;
/// performance counters are only assigned when there is a single card.
#[derive(Debug, Clone)]
pub struct GpuSource {
    single: bool,
}

const DISPLAY_CLASS: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

/// The connected USB devices, without the ports of the PC itself.
pub fn usb() -> Vec<Item> {
    let mut out = Vec::new();
    for port in usb_ports() {
        let key = format!(r"SYSTEM\CurrentControlSet\Enum\{port}");
        let Ok(k) = windows_registry::LOCAL_MACHINE.open(key) else {
            continue;
        };
        // "@usb.inf,%name%;USB Input Device" holds the name at its end.
        let text = |n: &str| {
            let t = k.get_string(n).ok()?;
            Some(t.rsplit(';').next()?.to_string()).filter(|t| !t.is_empty())
        };
        let name = text("FriendlyName").or_else(|| text("DeviceDesc"));
        let place = port.trim_start_matches(r"USB\");
        let name = name.unwrap_or_else(|| place.to_string());
        let mut item = Item::new(format!("usb-{}", place.replace('\\', "-")), "usb", name);
        for (spec, value) in [
            ("vendor", text("Mfg")),
            ("location", text("LocationInformation")),
            ("driver", text("Service")),
        ] {
            item.specs.extend(value.map(|v| Spec::new(spec, v)));
        }
        out.push(item);
    }
    out
}

/// Instance ids of the devices that are connected now.
pub fn usb_ports() -> Vec<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation as dev;
    let mut out = Vec::new();
    let Ok(usb) = windows_registry::LOCAL_MACHINE.open(r"SYSTEM\CurrentControlSet\Enum\USB") else {
        return out;
    };
    for model in usb.keys().into_iter().flatten() {
        // Parts of a device and the ports themselves.
        if model.contains("&MI_") || !model.starts_with("VID_") {
            continue;
        }
        let Ok(k) = usb.open(&model) else { continue };
        for instance in k.keys().into_iter().flatten() {
            let id = format!(r"USB\{model}\{instance}");
            let wide: Vec<u16> = id.encode_utf16().chain([0]).collect();
            let mut node = 0;
            // SAFETY: `wide` is NUL-terminated and `node` outlives the call.
            let found = unsafe {
                dev::CM_Locate_DevNodeW(&mut node, wide.as_ptr(), dev::CM_LOCATE_DEVNODE_NORMAL)
            };
            if found == dev::CR_SUCCESS {
                out.push(id);
            }
        }
    }
    out
}

pub fn gpus() -> Vec<Gpu> {
    let Ok(class) = windows_registry::LOCAL_MACHINE.open(DISPLAY_CLASS) else {
        return Vec::new();
    };
    let mut out: Vec<Gpu> = Vec::new();
    for name in class.keys().into_iter().flatten() {
        let Ok(key) = class.open(&name) else { continue };
        let Ok(desc) = key.get_string("DriverDesc") else {
            continue;
        };
        // Software renderers are no cards.
        if desc.starts_with("Microsoft Basic") || out.iter().any(|g| g.name == desc) {
            continue;
        }
        let vram = key
            .get_u64("HardwareInformation.qwMemorySize")
            .ok()
            .or_else(|| {
                key.get_u32("HardwareInformation.MemorySize")
                    .ok()
                    .map(u64::from)
            })
            .filter(|v| *v > 0);
        out.push(Gpu {
            name: desc,
            vendor: key.get_string("ProviderName").unwrap_or_default(),
            driver: key.get_string("DriverVersion").unwrap_or_default(),
            vram_total: vram,
            location: name,
            source: GpuSource { single: false },
        });
    }
    let single = out.len() == 1;
    for g in &mut out {
        g.source.single = single;
    }
    out
}

/// Performance counters for the graphics load, kept open between samples
/// (load is a rate of two readings).
struct Pdh {
    query: isize,
    engine: isize,
    memory: isize,
}

static PDH: Mutex<Option<Pdh>> = Mutex::new(None);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

impl Pdh {
    fn open() -> Option<Self> {
        use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhOpenQueryW};
        // SAFETY: handles are written by PDH and closed in Drop.
        unsafe {
            let mut query = std::ptr::null_mut();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let (mut engine, mut memory) = (std::ptr::null_mut(), std::ptr::null_mut());
            let e = wide(r"\GPU Engine(*)\Utilization Percentage");
            let m = wide(r"\GPU Adapter Memory(*)\Dedicated Usage");
            PdhAddEnglishCounterW(query, e.as_ptr(), 0, &mut engine);
            PdhAddEnglishCounterW(query, m.as_ptr(), 0, &mut memory);
            Some(Self {
                query: query as isize,
                engine: engine as isize,
                memory: memory as isize,
            })
        }
    }

    /// `(instance name, value)` of every instance of a counter.
    fn values(counter: isize) -> Vec<(String, f64)> {
        use windows_sys::Win32::System::Performance::{
            PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
            PdhGetFormattedCounterArrayW,
        };
        if counter == 0 {
            return Vec::new();
        }
        // SAFETY: the first call asks for the size; the buffer is u64-aligned
        // and large enough for the items and their names, which are copied out.
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            let status = PdhGetFormattedCounterArrayW(
                counter as _,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            );
            if status != PDH_MORE_DATA || size == 0 {
                return Vec::new();
            }
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(
                counter as _,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                items,
            ) != 0
            {
                return Vec::new();
            }
            (0..count as usize)
                .map(|i| {
                    let item = &*items.add(i);
                    let len = (0..).take_while(|&j| *item.szName.add(j) != 0).count();
                    let name =
                        String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                    (name, item.FmtValue.Anonymous.doubleValue)
                })
                .collect()
        }
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        // SAFETY: the query was opened by PdhOpenQueryW.
        unsafe { windows_sys::Win32::System::Performance::PdhCloseQuery(self.query as _) };
    }
}

/// Load of the busiest engine type (3D, video, copy …), as the task manager
/// shows it.
pub(crate) fn busiest_engine(instances: &[(String, f64)]) -> Option<f64> {
    let mut per_type: std::collections::BTreeMap<&str, f64> = Default::default();
    for (name, v) in instances {
        let kind = name.rsplit("engtype_").next().unwrap_or("");
        *per_type.entry(kind).or_default() += v;
    }
    per_type
        .values()
        .copied()
        .reduce(f64::max)
        .map(|v| v.min(100.0))
}

pub fn gpu_values(g: &mut Gpu) -> GpuValues {
    use windows_sys::Win32::System::Performance::PdhCollectQueryData;
    if !g.source.single {
        return GpuValues::default();
    }
    let mut pdh = PDH.lock().unwrap();
    if pdh.is_none() {
        *pdh = Pdh::open();
    }
    let Some(p) = pdh.as_ref() else {
        return GpuValues::default();
    };
    // SAFETY: the query handle is valid while `p` lives.
    if unsafe { PdhCollectQueryData(p.query as _) } != 0 {
        return GpuValues::default();
    }
    let memory: Vec<(String, f64)> = Pdh::values(p.memory);
    GpuValues {
        usage: busiest_engine(&Pdh::values(p.engine)),
        temp: None,
        vram: (!memory.is_empty()).then(|| memory.iter().map(|(_, v)| v).sum()),
    }
}

pub fn gpu_unavailable(g: &Gpu) -> Vec<(&'static str, &'static str)> {
    let mut out = vec![("temp", "windows")];
    if !g.source.single {
        out.push(("usage", "windows"));
        out.push(("vram", "windows"));
    }
    out
}

// -------------------------------------------------------------- Drives

/// Each volume (`C:`) is listed as a drive with one partition; models and
/// health follow in a later version.
pub fn drives(disks: Option<&Disks>) -> Vec<Drive> {
    let Some(disks) = disks else {
        return Vec::new();
    };
    let mut out: Vec<Drive> = Vec::new();
    for d in disks.iter() {
        let mount = d.mount_point().to_string_lossy().into_owned();
        let letter = mount.trim_end_matches('\\').to_string();
        let id = slug(&letter);
        if out.iter().any(|o| o.id == id) {
            continue;
        }
        let label = d.name().to_string_lossy().into_owned();
        out.push(Drive {
            id: id.clone(),
            model: None,
            kind: match d.kind() {
                DiskKind::SSD => "ssd",
                DiskKind::HDD => "hdd",
                _ => "unknown",
            },
            size: d.total_space(),
            removable: d.is_removable(),
            bus: None,
            partitions: vec![Partition {
                id,
                device: letter,
                label: (!label.is_empty()).then_some(label),
                fs: Some(d.file_system().to_string_lossy().into_owned()),
                size: d.total_space(),
                mount: Some(mount),
            }],
            io: None,
        });
    }
    out
}

pub fn drive_io(d: &Drive, disks: Option<&Disks>) -> Option<(u64, u64)> {
    let mount = d.partitions.first()?.mount.as_ref()?;
    let disk = disks?
        .iter()
        .find(|x| x.mount_point().to_string_lossy() == mount.as_str())?;
    let u = disk.usage();
    (u.total_read_bytes > 0 || u.total_written_bytes > 0)
        .then_some((u.total_read_bytes, u.total_written_bytes))
}

pub fn drive_health(_drives: &[Drive]) -> Vec<(String, bool)> {
    Vec::new()
}

// ------------------------------------------------------------- Network

/// Virtual adapters of hypervisors, VPNs and the loopback are left out.
pub fn is_physical_adapter(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ![
        "loopback",
        "vethernet",
        "virtualbox",
        "vmware",
        "hyper-v",
        "tap-",
        "wireguard",
        "bluetooth",
        "isatap",
        "teredo",
        "pseudo",
    ]
    .iter()
    .any(|v| n.contains(v))
}

pub fn is_wireless(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("wi-fi") || n.contains("wlan") || n.contains("wireless")
}

// ------------------------------------------------------ Fans, battery

pub fn fans() -> Vec<(String, f64)> {
    Vec::new()
}

pub fn battery() -> Option<Battery> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // SAFETY: the structure is written by the call.
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return None;
    }
    // 128: no battery, 255: unknown.
    if s.BatteryFlag & 128 != 0 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
        return None;
    }
    Some(Battery {
        level: f64::from(s.BatteryLifePercent),
        charging: s.BatteryFlag & 8 != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_busiest_engine_type_counts() {
        let v = [
            (
                "pid_1_luid_0x0_0x1_phys_0_eng_0_engtype_3D".to_string(),
                30.0,
            ),
            (
                "pid_2_luid_0x0_0x1_phys_0_eng_0_engtype_3D".to_string(),
                25.0,
            ),
            (
                "pid_2_luid_0x0_0x1_phys_0_eng_3_engtype_VideoDecode".to_string(),
                40.0,
            ),
        ];
        assert_eq!(busiest_engine(&v), Some(55.0));
        assert_eq!(busiest_engine(&[]), None);
    }

    #[test]
    fn virtual_adapters_are_left_out() {
        assert!(is_physical_adapter("Ethernet"));
        assert!(!is_physical_adapter("vEthernet (WSL)"));
        assert!(is_wireless("WLAN"));
    }
}
