//! Hardware on Linux, read without administrator rights: `/sys`, the udev
//! database (memory modules), `/usr/share/hwdata/pci.ids` (card names),
//! udisks2 (drive health) and `nvidia-smi` for NVIDIA cards.

use super::{Battery, Drive, Gpu, GpuValues, Item, Module, Partition, Spec};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use sysinfo::Disks;

fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_u64(path: impl AsRef<Path>) -> Option<u64> {
    read(path)?.parse().ok()
}

/// Firmware tables write placeholders instead of leaving fields empty.
fn meaningful(value: Option<String>) -> Option<String> {
    value.filter(|v| {
        let l = v.to_ascii_lowercase();
        !matches!(
            l.as_str(),
            "not specified" | "to be filled by o.e.m." | "default string" | "unknown" | "none"
        ) && !l.starts_with('<')
    })
}

// --------------------------------------------------------------- Board

pub fn board() -> Vec<Spec> {
    let dmi = Path::new("/sys/class/dmi/id");
    let mut out = Vec::new();
    let pairs = [
        ("board_vendor", "board_vendor"),
        ("board", "board_name"),
        ("bios", "bios_version"),
        ("bios_date", "bios_date"),
    ];
    for (key, file) in pairs {
        if let Some(v) = meaningful(read(dmi.join(file))) {
            out.push(Spec::new(key, v));
        }
    }
    out
}

// -------------------------------------------------------------- Memory

pub fn memory_modules() -> Vec<Module> {
    std::fs::read_to_string("/run/udev/data/+dmi:id")
        .map(|t| parse_udev_memory(&t))
        .unwrap_or_default()
}

/// Reads the memory modules from the `MEMORY_DEVICE_<n>_*` entries that
/// udev stores for the DMI tables. Empty slots have size 0.
pub(crate) fn parse_udev_memory(text: &str) -> Vec<Module> {
    let mut slots: BTreeMap<u32, BTreeMap<String, String>> = BTreeMap::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("E:MEMORY_DEVICE_") else {
            continue;
        };
        let Some((key, value)) = rest.split_once('=') else {
            continue;
        };
        let Some((n, field)) = key.split_once('_') else {
            continue;
        };
        if let Ok(n) = n.parse() {
            slots
                .entry(n)
                .or_default()
                .insert(field.to_string(), value.to_string());
        }
    }
    slots
        .into_values()
        .map(|f| {
            let get = |k: &str| meaningful(f.get(k).cloned());
            let present = f.get("PRESENT").map(String::as_str) != Some("0");
            Module {
                slot: get("LOCATOR").unwrap_or_else(|| "Slot".into()),
                size: if present {
                    get("SIZE").and_then(|s| s.parse().ok()).unwrap_or(0)
                } else {
                    0
                },
                kind: get("TYPE"),
                speed_mts: get("CONFIGURED_SPEED_MTS")
                    .or_else(|| get("SPEED_MTS"))
                    .and_then(|s| s.parse().ok()),
                vendor: get("MANUFACTURER"),
                part: get("PART_NUMBER"),
            }
        })
        .collect()
}

// ---------------------------------------------------------------- GPUs

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GpuKind {
    Amd,
    Intel,
    Nvidia,
    Other,
}

/// Where the live values of a card come from.
#[derive(Debug, Clone)]
pub struct GpuSource {
    kind: GpuKind,
    device: PathBuf,
    hwmon: Option<PathBuf>,
    /// Index for `nvidia-smi --id`.
    nvidia_index: Option<usize>,
}

fn pci_ids() -> Option<String> {
    ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
}

/// Vendor and device name from the `pci.ids` database.
pub(crate) fn pci_name(db: &str, vendor: u16, device: u16) -> (Option<String>, Option<String>) {
    let (v, d) = (format!("{vendor:04x}"), format!("{device:04x}"));
    let mut vendor_name = None;
    for line in db.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if !line.starts_with('\t') {
            if vendor_name.is_some() {
                break;
            }
            if let Some(name) = line.strip_prefix(&v).and_then(|r| r.strip_prefix("  ")) {
                vendor_name = Some(name.trim().to_string());
            }
        } else if vendor_name.is_some()
            && !line.starts_with("\t\t")
            && let Some(name) = line[1..]
                .strip_prefix(&d)
                .and_then(|r| r.strip_prefix("  "))
        {
            return (vendor_name, Some(name.trim().to_string()));
        }
    }
    (vendor_name, None)
}

/// The devices on the USB ports, without the ports of the PC itself.
pub fn usb() -> Vec<Item> {
    static NAMES: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let names = || {
        NAMES.get_or_init(|| {
            ["/usr/share/hwdata/usb.ids", "/usr/share/misc/usb.ids"]
                .iter()
                .find_map(|p| std::fs::read(p).ok())
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        })
    };
    let mut out = Vec::new();
    for port in usb_ports() {
        let dir = Path::new("/sys/bus/usb/devices").join(&port);
        let text = |f: &str| read(dir.join(f)).filter(|t| !t.is_empty());
        let (Some(vendor), Some(product)) =
            (hex_id(dir.join("idVendor")), hex_id(dir.join("idProduct")))
        else {
            continue;
        };
        let known = || pci_name(names(), vendor, product);
        let hub = text("bDeviceClass").as_deref() == Some("09");
        let id = format!("{vendor:04x}:{product:04x}");
        let name = text("product").or_else(|| known().1);
        let name = name.unwrap_or_else(|| if hub { "USB hub".into() } else { id.clone() });
        let mut item = Item::new(format!("usb-{port}"), "usb", name);
        if let Some(v) = text("manufacturer").or_else(|| known().0) {
            item.specs.push(Spec::new("vendor", v));
        }
        item.specs.push(Spec::new("usb_id", id));
        item.specs.push(Spec::new("port", port.clone()));
        if let Some(s) = text("speed").and_then(|s| s.parse::<f64>().ok()) {
            item.specs.push(Spec::with_unit("usb_speed", s, "Mbit/s"));
        }
        if let Some(v) = text("version") {
            item.specs.push(Spec::new("usb_version", v));
        }
        if let Some(p) = text("bMaxPower") {
            item.specs.push(Spec::new("power", p));
        }
        let parts = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        let drivers: std::collections::BTreeSet<String> = parts
            .filter(|e| e.file_name().to_string_lossy().contains(':'))
            .filter_map(|e| std::fs::read_link(e.path().join("driver")).ok())
            .filter_map(|d| Some(d.file_name()?.to_string_lossy().into_owned()))
            .collect();
        if !drivers.is_empty() {
            let drivers: Vec<String> = drivers.into_iter().collect();
            item.specs.push(Spec::new("driver", drivers.join(", ")));
        }
        out.push(item);
    }
    out
}

/// Ports with a device, such as `1-12.1`.
pub fn usb_ports() -> Vec<String> {
    let list = std::fs::read_dir("/sys/bus/usb/devices");
    let mut ports: Vec<String> = (list.into_iter().flatten().flatten())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(|c: char| c.is_ascii_digit()) && !n.contains(':'))
        .collect();
    ports.sort();
    ports
}

fn hex_id(path: PathBuf) -> Option<u16> {
    u16::from_str_radix(read(path)?.trim_start_matches("0x"), 16).ok()
}

pub fn gpus() -> Vec<Gpu> {
    let mut cards: Vec<PathBuf> = std::fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("card"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect();
    cards.sort();
    let db = pci_ids().unwrap_or_default();
    let mut nvidia = 0;
    cards
        .into_iter()
        .filter_map(|card| {
            let device = card.join("device");
            let vendor = hex_id(device.join("vendor"))?;
            let id = hex_id(device.join("device"))?;
            let driver = std::fs::read_link(device.join("driver"))
                .ok()
                .and_then(|p| p.file_name()?.to_str().map(str::to_string))
                .unwrap_or_default();
            let kind = match vendor {
                0x1002 => GpuKind::Amd,
                0x8086 => GpuKind::Intel,
                0x10de => GpuKind::Nvidia,
                _ => GpuKind::Other,
            };
            let (vendor_name, device_name) = pci_name(&db, vendor, id);
            let name = read(device.join("product_name"))
                .or(device_name)
                .unwrap_or_else(|| format!("GPU {vendor:04x}:{id:04x}"));
            let hwmon = std::fs::read_dir(device.join("hwmon"))
                .ok()
                .and_then(|mut d| d.next())
                .and_then(|e| e.ok())
                .map(|e| e.path());
            let nvidia_index = (kind == GpuKind::Nvidia).then(|| {
                nvidia += 1;
                nvidia - 1
            });
            let location = std::fs::canonicalize(&device)
                .ok()
                .and_then(|p| p.file_name()?.to_str().map(str::to_string))
                .unwrap_or_default();
            let source = GpuSource {
                kind,
                device: device.clone(),
                hwmon,
                nvidia_index,
            };
            let vram_total = read_u64(device.join("mem_info_vram_total"))
                .or_else(|| nvidia_smi(&source).and_then(|v| v.3));
            Some(Gpu {
                name,
                vendor: vendor_name.unwrap_or_else(|| format!("{vendor:04x}")),
                driver,
                vram_total,
                location,
                source,
            })
        })
        .collect()
}

/// `(usage %, temperature °C, VRAM used, VRAM total)` from `nvidia-smi`.
type SmiValues = (Option<f64>, Option<f64>, Option<f64>, Option<u64>);

fn nvidia_smi(s: &GpuSource) -> Option<SmiValues> {
    let index = s.nvidia_index?;
    let out = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=utilization.gpu,temperature.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
            &format!("--id={index}"),
        ])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let f: Vec<Option<f64>> = text
        .trim()
        .split(',')
        .map(|v| v.trim().parse().ok())
        .collect();
    let mib = |v: Option<f64>| v.map(|m| m * 1024.0 * 1024.0);
    Some((
        *f.first()?,
        *f.get(1)?,
        mib(*f.get(2)?),
        mib(*f.get(3)?).map(|v| v as u64),
    ))
}

pub fn gpu_values(g: &mut Gpu) -> GpuValues {
    let s = &g.source;
    let temp = || {
        s.hwmon
            .as_ref()
            .and_then(|h| read_u64(h.join("temp1_input")))
            .map(|m| m as f64 / 1000.0)
    };
    match s.kind {
        GpuKind::Nvidia => {
            nvidia_smi(s).map_or_else(GpuValues::default, |(u, t, v, _)| GpuValues {
                usage: u,
                temp: t,
                vram: v,
            })
        }
        _ => GpuValues {
            usage: read_u64(s.device.join("gpu_busy_percent")).map(|v| v as f64),
            temp: temp(),
            vram: read_u64(s.device.join("mem_info_vram_used")).map(|v| v as f64),
        },
    }
}

/// Metrics a card cannot report, with the reason.
pub fn gpu_unavailable(g: &Gpu) -> Vec<(&'static str, &'static str)> {
    let s = &g.source;
    let mut out = Vec::new();
    let nvidia = s.kind == GpuKind::Nvidia && nvidia_smi(s).is_some();
    if !nvidia && !s.device.join("gpu_busy_percent").exists() {
        out.push(("usage", "driver"));
    }
    if !nvidia
        && !s
            .hwmon
            .as_ref()
            .is_some_and(|h| h.join("temp1_input").exists())
    {
        out.push(("temp", "driver"));
    }
    if !nvidia && !s.device.join("mem_info_vram_used").exists() {
        out.push(("vram", "driver"));
    }
    out
}

// -------------------------------------------------------------- Drives

/// Kernel block devices that are not drives.
fn is_virtual_block(name: &str) -> bool {
    ["loop", "ram", "zram", "dm-", "md", "sr", "fd", "nbd"]
        .iter()
        .any(|p| name.starts_with(p))
}

/// Devices that hold the file system of `name`: itself and the device
/// mapper devices on top of it (encryption, LVM).
fn stacked(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    let mut i = 0;
    while i < out.len() {
        let holders = Path::new("/sys/class/block").join(&out[i]).join("holders");
        for e in std::fs::read_dir(holders).into_iter().flatten().flatten() {
            if let Some(n) = e.file_name().to_str()
                && !out.iter().any(|o| o == n)
            {
                out.push(n.to_string());
            }
        }
        i += 1;
    }
    out
}

/// Kernel name of a device path such as `/dev/mapper/luks-…`.
fn kernel_name(device: &Path) -> Option<String> {
    std::fs::canonicalize(device)
        .ok()?
        .file_name()?
        .to_str()
        .map(str::to_string)
}

fn labels() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir("/dev/disk/by-label")
        .into_iter()
        .flatten()
        .flatten()
    {
        if let (Some(name), Some(label)) = (kernel_name(&e.path()), e.file_name().to_str()) {
            // udev escapes spaces and slashes as \x20 and \x2f.
            out.insert(name, label.replace("\\x20", " ").replace("\\x2f", "/"));
        }
    }
    out
}

/// The file systems of a partition: `(file system, mount point)`, the
/// shortest mount point when there are several (Btrfs subvolumes).
fn mount_of(name: &str, disks: Option<&Disks>) -> Option<(String, String)> {
    let names = stacked(name);
    disks?
        .iter()
        .filter(|d| kernel_name(Path::new(d.name())).is_some_and(|k| names.contains(&k)))
        .map(|d| {
            (
                d.file_system().to_string_lossy().into_owned(),
                d.mount_point().to_string_lossy().into_owned(),
            )
        })
        .min_by_key(|(_, m)| m.len())
}

pub fn drives(disks: Option<&Disks>) -> Vec<Drive> {
    let labels = labels();
    let mut out = Vec::new();
    let mut names: Vec<String> = std::fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| !is_virtual_block(n))
        .collect();
    names.sort();
    for name in names {
        let sys = Path::new("/sys/block").join(&name);
        let size = read_u64(sys.join("size")).unwrap_or(0) * 512;
        if size == 0 {
            continue;
        }
        let path = std::fs::canonicalize(&sys).unwrap_or_default();
        let usb = path.to_string_lossy().contains("/usb");
        let bus = if name.starts_with("nvme") {
            "nvme"
        } else if usb {
            "usb"
        } else if name.starts_with("mmcblk") {
            "mmc"
        } else {
            "sata"
        };
        let mut parts: Vec<String> = std::fs::read_dir(&sys)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().join("partition").exists())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .collect();
        parts.sort_by_key(|p| {
            p.trim_start_matches(&name)
                .trim_start_matches('p')
                .parse::<u32>()
                .unwrap_or(0)
        });
        // A file system on the whole drive counts as its only partition.
        if parts.is_empty() && mount_of(&name, disks).is_some() {
            parts.push(name.clone());
        }
        let partitions = parts
            .iter()
            .map(|p| {
                let mount = mount_of(p, disks);
                Partition {
                    id: p.clone(),
                    device: format!("/dev/{p}"),
                    label: labels.get(p).cloned(),
                    fs: mount.as_ref().map(|(fs, _)| fs.clone()),
                    size: read_u64(Path::new("/sys/class/block").join(p).join("size")).unwrap_or(0)
                        * 512,
                    mount: mount.map(|(_, m)| m),
                }
            })
            .collect();
        let rotational = read(sys.join("queue/rotational"));
        out.push(Drive {
            id: name.clone(),
            model: read(sys.join("device/model"))
                .map(|m| m.split_whitespace().collect::<Vec<_>>().join(" ")),
            kind: match rotational.as_deref() {
                Some("0") => "ssd",
                Some("1") => "hdd",
                _ => "unknown",
            },
            size,
            removable: usb || read(sys.join("removable")).as_deref() == Some("1"),
            bus: Some(bus.into()),
            partitions,
            io: None,
        });
    }
    out
}

/// Bytes read and written since boot, from `/sys/block/<drive>/stat`.
pub fn drive_io(d: &Drive, _disks: Option<&Disks>) -> Option<(u64, u64)> {
    parse_block_stat(&read(Path::new("/sys/block").join(&d.id).join("stat"))?)
}

pub(crate) fn parse_block_stat(text: &str) -> Option<(u64, u64)> {
    let f: Vec<u64> = text
        .split_whitespace()
        .filter_map(|v| v.parse().ok())
        .collect();
    Some((*f.get(2)? * 512, *f.get(6)? * 512))
}

/// Health from udisks2: ATA drives report a failing SMART status, NVMe
/// drives critical warnings.
pub fn drive_health(drives: &[Drive]) -> Vec<(String, bool)> {
    zbus::block_on(udisks_health(drives)).unwrap_or_default()
}

async fn udisks_health(drives: &[Drive]) -> zbus::Result<Vec<(String, bool)>> {
    use std::collections::HashMap;
    use zbus::{OwnedObjectPath, OwnedVariant as OwnedValue};
    type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;
    let conn = zbus::Connection::system().await?;
    let reply = conn
        .call_method(
            Some("org.freedesktop.UDisks2"),
            "/org/freedesktop/UDisks2",
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )
        .await?;
    let objects: Objects = reply.body().deserialize()?;
    let mut out = Vec::new();
    for ifaces in objects.values() {
        let Some(block) = ifaces.get("org.freedesktop.UDisks2.Block") else {
            continue;
        };
        let device: Vec<u8> = block
            .get("Device")
            .and_then(|v| Vec::<u8>::try_from(v.try_clone().ok()?).ok())
            .unwrap_or_default();
        let device = String::from_utf8_lossy(&device)
            .trim_end_matches('\0')
            .to_string();
        let Some(d) = drives.iter().find(|d| device == format!("/dev/{}", d.id)) else {
            continue;
        };
        let Some(drive_path) = block
            .get("Drive")
            .and_then(|v| OwnedObjectPath::try_from(v.try_clone().ok()?).ok())
        else {
            continue;
        };
        let Some(drive) = objects.get(&drive_path) else {
            continue;
        };
        if let Some(ata) = drive.get("org.freedesktop.UDisks2.Drive.Ata") {
            let supported = ata
                .get("SmartSupported")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            let failing = ata
                .get("SmartFailing")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            if supported {
                out.push((d.id.clone(), !failing));
            }
        } else if let Some(nvme) = drive.get("org.freedesktop.UDisks2.NVMe.Controller") {
            let warnings = nvme
                .get("SmartCriticalWarning")
                .and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok());
            if let Some(w) = warnings {
                out.push((d.id.clone(), w.is_empty()));
            }
        }
    }
    Ok(out)
}

// ------------------------------------------------------------- Network

/// Adapters with a device behind them; virtual ones (bridges, containers,
/// VPN tunnels, loopback) are left out.
pub fn is_physical_adapter(name: &str) -> bool {
    Path::new("/sys/class/net")
        .join(name)
        .join("device")
        .exists()
}

pub fn is_wireless(name: &str) -> bool {
    let dir = Path::new("/sys/class/net").join(name);
    dir.join("wireless").exists() || dir.join("phy80211").exists()
}

// ------------------------------------------------------ Fans, battery

pub fn fans() -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for h in std::fs::read_dir("/sys/class/hwmon")
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = h.path();
        let chip = read(dir.join("name")).unwrap_or_default();
        for n in 1..=16 {
            let Some(rpm) = read_u64(dir.join(format!("fan{n}_input"))) else {
                continue;
            };
            let label = read(dir.join(format!("fan{n}_label")))
                .unwrap_or_else(|| format!("{chip} fan {n}"));
            out.push((label, rpm as f64));
        }
    }
    out
}

pub fn battery() -> Option<Battery> {
    for e in std::fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let dir = e.path();
        // Batteries of mice and keyboards have the scope "Device".
        if read(dir.join("type")).as_deref() != Some("Battery")
            || read(dir.join("scope")).as_deref() == Some("Device")
        {
            continue;
        }
        let level = read_u64(dir.join("capacity"))?;
        return Some(Battery {
            level: level as f64,
            charging: read(dir.join("status")).as_deref() == Some("Charging"),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_modules_come_from_the_udev_database() {
        let text = "E:MEMORY_ARRAY_NUM_DEVICES=2\n\
            E:MEMORY_DEVICE_0_PRESENT=0\n\
            E:MEMORY_DEVICE_0_LOCATOR=DIMMA1\n\
            E:MEMORY_DEVICE_0_MANUFACTURER=Not Specified\n\
            E:MEMORY_DEVICE_1_SIZE=17179869184\n\
            E:MEMORY_DEVICE_1_LOCATOR=DIMMA2\n\
            E:MEMORY_DEVICE_1_TYPE=DDR5\n\
            E:MEMORY_DEVICE_1_SPEED_MTS=6000\n\
            E:MEMORY_DEVICE_1_CONFIGURED_SPEED_MTS=5600\n\
            E:MEMORY_DEVICE_1_MANUFACTURER=G Skill Intl\n\
            E:MEMORY_DEVICE_1_PART_NUMBER=F5-5600J3636C16G\n";
        let m = parse_udev_memory(text);
        assert_eq!(m.len(), 2);
        assert_eq!(
            (m[0].slot.as_str(), m[0].size, m[0].vendor.as_deref()),
            ("DIMMA1", 0, None)
        );
        assert_eq!(m[1].size, 16 << 30);
        assert_eq!(m[1].speed_mts, Some(5600));
        assert_eq!(m[1].kind.as_deref(), Some("DDR5"));
    }

    #[test]
    fn card_names_come_from_pci_ids() {
        let db = "# comment\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\
            \t7550  Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]\n\
            \t\t1002 0001  Some subsystem\n\
            10de  NVIDIA Corporation\n\
            \t7550  Not this one\n";
        assert_eq!(
            pci_name(db, 0x1002, 0x7550),
            (
                Some("Advanced Micro Devices, Inc. [AMD/ATI]".into()),
                Some("Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]".into())
            )
        );
        assert_eq!(pci_name(db, 0x1002, 0x1234).1, None);
        assert_eq!(pci_name(db, 0x8086, 0x1234), (None, None));
    }

    #[test]
    fn block_statistics_give_bytes() {
        let stat = "  1000  0  2000  0  3000  0  4000  0  0  0  0";
        assert_eq!(parse_block_stat(stat), Some((2000 * 512, 4000 * 512)));
        assert_eq!(parse_block_stat("1 2"), None);
    }

    #[test]
    fn placeholders_are_no_values() {
        assert_eq!(meaningful(Some("Not Specified".into())), None);
        assert_eq!(meaningful(Some("<OUT OF SPEC>".into())), None);
        assert_eq!(meaningful(Some("MSI".into())).as_deref(), Some("MSI"));
    }
}
