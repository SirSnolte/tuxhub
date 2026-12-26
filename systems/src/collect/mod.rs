//! Hardware: the specs of the PC and its live values.
//!
//! `Collector::sample` measures everything once (called every sample
//! interval); `Collector::items` lists the hardware with its specs. What a
//! system cannot measure is listed in `na` with the reason, so interfaces
//! show "not available" and never a false 0.
//!
//! Subjects and metrics (units in brackets):
//!
//! | subject | metrics |
//! |---|---|
//! | `cpu` | `usage` (%), `temp` (°C), `freq` (MHz) |
//! | `gpu:<n>` | `usage` (%), `temp` (°C), `vram` (bytes used) |
//! | `ram` | `used`, `swap` (bytes) |
//! | `drive:<id>` | `read`, `write` (bytes/s) |
//! | `part:<id>` | `free` (bytes) |
//! | `net:<name>` | `rx`, `tx` (bytes/s) |
//! | `battery` | `level` (%) |
//! | `prog:<id>` | `cpu`, `gpu` (%), `ram`, `data` (bytes), `read`, `write`, `rx`, `tx`, `net` (bytes/s) |

pub mod apps;
pub mod conns;
#[cfg(unix)]
mod linux;
#[cfg(unix)]
use linux as os;
pub mod procs;
mod smbios;
#[cfg(unix)]
pub mod traffic;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use sysinfo::{Components, Disks, Networks, System};

/// Values of one subject; `None` when a value could not be measured now.
pub type Metrics = BTreeMap<&'static str, Option<f64>>;

/// One measurement of everything.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Milliseconds since the Unix epoch.
    pub ts_ms: i64,
    pub subjects: BTreeMap<String, Metrics>,
}

impl Snapshot {
    pub fn get(&self, subject: &str, metric: &str) -> Option<f64> {
        self.subjects.get(subject)?.get(metric).copied().flatten()
    }

    /// The values of the given subjects (all for `None`) as JSON.
    pub fn to_json(&self, only: Option<&[String]>) -> Value {
        let values: serde_json::Map<String, Value> = self
            .subjects
            .iter()
            .filter(|(s, _)| only.is_none_or(|o| o.iter().any(|x| x == *s)))
            .map(|(s, m)| (s.clone(), json!(m)))
            .collect();
        json!({ "ts": self.ts_ms, "values": values })
    }
}

/// A line of a specs table. `value` is a string or number, `null` when the
/// value is not available, with the reason in `na`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Spec {
    pub key: &'static str,
    pub value: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub na: Option<&'static str>,
}

impl Spec {
    pub fn new(key: &'static str, value: impl Into<Value>) -> Self {
        Self {
            key,
            value: value.into(),
            unit: None,
            na: None,
        }
    }

    pub fn bytes(key: &'static str, value: u64) -> Self {
        Self {
            unit: Some("bytes"),
            ..Self::new(key, value)
        }
    }

    pub fn with_unit(key: &'static str, value: impl Into<Value>, unit: &'static str) -> Self {
        Self {
            unit: Some(unit),
            ..Self::new(key, value)
        }
    }

    /// A value this system cannot read, for the given reason
    /// (`windows`: not available on Windows yet; `driver`: the driver does
    /// not report it; `helper`: needs the Systems helper).
    pub fn na(key: &'static str, reason: &'static str) -> Self {
        Self {
            na: Some(reason),
            ..Self::new(key, Value::Null)
        }
    }
}

/// The USB ports with a device, to notice changes.
pub fn usb_ports() -> Vec<String> {
    os::usb_ports()
}

/// A piece of hardware.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    pub id: String,
    /// `cpu`, `gpu`, `ram`, `drive`, `partition`, `network`, `sensors`, `battery`,
    /// `usb`.
    pub kind: &'static str,
    pub name: String,
    /// False for a removed drive, which stays listed with its last specs.
    pub connected: bool,
    pub specs: Vec<Spec>,
    /// Metrics of `subject` that have live values and a history.
    pub metrics: Vec<&'static str>,
    /// Subject of the live values, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Metrics this system cannot measure, with the reason.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub na: BTreeMap<&'static str, &'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Item>,
}

impl Item {
    fn new(id: impl Into<String>, kind: &'static str, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            name: name.into(),
            connected: true,
            specs: Vec::new(),
            metrics: Vec::new(),
            subject: None,
            na: BTreeMap::new(),
            children: Vec::new(),
        }
    }
}

// ------------------------------------------------------- Platform parts

/// A graphics card and how to read its live values.
#[derive(Debug, Clone)]
pub struct Gpu {
    pub name: String,
    pub vendor: String,
    pub driver: String,
    pub vram_total: Option<u64>,
    /// Bus address (Linux) or adapter key (Windows), shown in the specs.
    pub location: String,
    pub source: os::GpuSource,
}

/// Live values of a graphics card; `None` when not measurable.
#[derive(Debug, Default, Clone, Copy)]
pub struct GpuValues {
    pub usage: Option<f64>,
    pub temp: Option<f64>,
    pub vram: Option<f64>,
}

/// A partition or volume.
#[derive(Debug, Clone, PartialEq)]
pub struct Partition {
    /// Stable id, also the subject `part:<id>`.
    pub id: String,
    /// Device (`/dev/nvme0n1p2`) or volume (`C:`).
    pub device: String,
    pub label: Option<String>,
    pub fs: Option<String>,
    pub size: u64,
    pub mount: Option<String>,
}

/// A physical drive with its partitions.
#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    pub id: String,
    pub model: Option<String>,
    /// `ssd`, `hdd` or `unknown`.
    pub kind: &'static str,
    pub size: u64,
    pub removable: bool,
    pub bus: Option<String>,
    pub partitions: Vec<Partition>,
    /// Bytes read and written since boot, for the rates.
    pub io: Option<(u64, u64)>,
}

/// The battery of a laptop.
#[derive(Debug, Clone, Copy)]
pub struct Battery {
    /// Charge in percent.
    pub level: f64,
    pub charging: bool,
}

/// Whether the PC runs on its battery.
pub fn on_battery() -> bool {
    os::battery().is_some_and(|b| !b.charging && b.level < 99.0)
}

/// A memory module.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Module {
    pub slot: String,
    pub size: u64,
    pub kind: Option<String>,
    pub speed_mts: Option<u64>,
    pub vendor: Option<String>,
    pub part: Option<String>,
}

// ---------------------------------------------------------------- Collector

/// Warnings start below this share of free space …
const LOW_SPACE_SHARE: f64 = 0.05;
/// … or below this many free bytes on drives larger than 100 GB.
const LOW_SPACE_BYTES: f64 = 10e9;
const HOT_CPU: f64 = 95.0;
const HOT_GPU: f64 = 100.0;

pub struct Collector {
    sys: System,
    networks: Option<Networks>,
    disks: Option<Disks>,
    components: Option<Components>,
    gpus: Vec<Gpu>,
    drives: Vec<Drive>,
    /// Drives seen before that are gone now (removed USB drives).
    gone: Vec<Drive>,
    last_io: BTreeMap<String, (u64, u64)>,
    last_net: BTreeMap<String, (u64, u64)>,
    last: Option<Instant>,
    static_specs: StaticSpecs,
    /// The drives for the health checks of another thread.
    shared: Arc<Mutex<Vec<Drive>>>,
}

/// Specs that do not change while the service runs.
#[derive(Debug, Clone, Default)]
struct StaticSpecs {
    os: String,
    kernel: String,
    host: String,
    board: Vec<Spec>,
    cpu_brand: String,
    cpu_vendor: String,
    cores: Option<usize>,
    threads: usize,
    arch: String,
    modules: Vec<Module>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector {
    pub fn new() -> Self {
        let mut sys = System::new().expect("system information is supported");
        sys.refresh_cpu_usage();
        sys.refresh_cpu_frequency();
        sys.refresh_memory();
        let cpus = sys.cpus();
        let static_specs = StaticSpecs {
            os: System::long_os_version().unwrap_or_default(),
            kernel: System::kernel_long_version().unwrap_or_default(),
            host: System::host_name().unwrap_or_default(),
            board: os::board(),
            cpu_brand: cpus
                .first()
                .map(|c| c.brand().trim().to_string())
                .unwrap_or_default(),
            cpu_vendor: cpus
                .first()
                .map(|c| c.vendor_id().to_string())
                .unwrap_or_default(),
            cores: System::physical_core_count().ok(),
            threads: cpus.len(),
            arch: System::cpu_arch(),
            modules: os::memory_modules(),
        };
        let mut c = Self {
            sys,
            networks: Networks::new_with_refreshed_list().ok(),
            disks: Disks::new_with_refreshed_list().ok(),
            components: Components::new_with_refreshed_list().ok(),
            gpus: os::gpus(),
            drives: Vec::new(),
            gone: Vec::new(),
            last_io: BTreeMap::new(),
            last_net: BTreeMap::new(),
            last: None,
            static_specs,
            shared: Arc::default(),
        };
        c.refresh_drives();
        c
    }

    /// Lists the drives again; a drive that disappeared stays as
    /// disconnected. Returns the ids of connected and removed drives.
    pub fn refresh_drives(&mut self) -> (Vec<String>, Vec<String>) {
        if let Some(d) = self.disks.as_mut() {
            d.refresh(true);
        }
        let now = os::drives(self.disks.as_ref());
        let added: Vec<String> = now
            .iter()
            .filter(|d| !self.drives.iter().any(|o| o.id == d.id))
            .map(|d| d.id.clone())
            .collect();
        let removed: Vec<Drive> = self
            .drives
            .iter()
            .filter(|o| !now.iter().any(|d| d.id == o.id))
            .cloned()
            .collect();
        self.gone.retain(|g| !now.iter().any(|d| d.id == g.id));
        let removed_ids = removed.iter().map(|d| d.id.clone()).collect();
        self.gone.extend(removed);
        let first = self.drives.is_empty() && self.last.is_none();
        *self.shared.lock().unwrap() = now.clone();
        self.drives = now;
        (if first { Vec::new() } else { added }, removed_ids)
    }

    /// Measures everything once.
    pub fn sample(&mut self) -> Snapshot {
        let now = Instant::now();
        let elapsed = self
            .last
            .map(|l| now.duration_since(l).as_secs_f64())
            .filter(|s| *s > 0.0);
        self.last = Some(now);
        self.sys.refresh_cpu_usage();
        self.sys.refresh_cpu_frequency();
        self.sys.refresh_memory();
        if let Some(c) = self.components.as_mut() {
            c.refresh(false);
        }
        if let Some(n) = self.networks.as_mut() {
            n.refresh(true);
        }
        if let Some(d) = self.disks.as_mut() {
            // Space only; the list is refreshed by `refresh_drives`.
            d.refresh(false);
        }
        let mut out = Snapshot {
            ts_ms: now_ms(),
            subjects: BTreeMap::new(),
        };

        let freq = self.sys.cpus().iter().map(|c| c.frequency()).max();
        out.subjects.insert(
            "cpu".into(),
            Metrics::from([
                ("usage", Some(f64::from(self.sys.global_cpu_usage()))),
                ("temp", self.cpu_temp()),
                ("freq", freq.filter(|f| *f > 0).map(|f| f as f64)),
            ]),
        );
        out.subjects.insert(
            "ram".into(),
            Metrics::from([
                ("used", Some(self.sys.used_memory() as f64)),
                ("swap", Some(self.sys.used_swap() as f64)),
            ]),
        );
        for (i, g) in self.gpus.iter_mut().enumerate() {
            let v = os::gpu_values(g);
            out.subjects.insert(
                format!("gpu:{i}"),
                Metrics::from([("usage", v.usage), ("temp", v.temp), ("vram", v.vram)]),
            );
        }

        // Drive rates from the byte counters since the last sample.
        for d in &mut self.drives {
            d.io = os::drive_io(d, self.disks.as_ref());
        }
        for d in &self.drives {
            let rate =
                |now: u64, before: u64| elapsed.map(|s| now.saturating_sub(before) as f64 / s);
            let (read, write) = match (d.io, self.last_io.get(&d.id)) {
                (Some((r, w)), Some((pr, pw))) => (rate(r, *pr), rate(w, *pw)),
                _ => (None, None),
            };
            out.subjects.insert(
                format!("drive:{}", d.id),
                Metrics::from([("read", read), ("write", write)]),
            );
            for p in &d.partitions {
                let free = partition_space(p, self.disks.as_ref()).map(|(_, a)| a as f64);
                out.subjects
                    .insert(format!("part:{}", p.id), Metrics::from([("free", free)]));
            }
        }
        self.last_io = self
            .drives
            .iter()
            .filter_map(|d| Some((d.id.clone(), d.io?)))
            .collect();

        if let Some(nets) = &self.networks {
            let mut totals = BTreeMap::new();
            for (name, data) in nets.iter() {
                let name = name.to_string_lossy().into_owned();
                if !os::is_physical_adapter(&name) {
                    continue;
                }
                let (rx, tx) = (data.total_received(), data.total_transmitted());
                let rate =
                    |now: u64, before: u64| elapsed.map(|s| now.saturating_sub(before) as f64 / s);
                let (r, t) = match self.last_net.get(&name) {
                    Some((prx, ptx)) => (rate(rx, *prx), rate(tx, *ptx)),
                    None => (None, None),
                };
                out.subjects
                    .insert(format!("net:{name}"), Metrics::from([("rx", r), ("tx", t)]));
                totals.insert(name, (rx, tx));
            }
            self.last_net = totals;
        }

        if let Some(b) = os::battery() {
            out.subjects
                .insert("battery".into(), Metrics::from([("level", Some(b.level))]));
        }
        out
    }

    /// Temperature of the processor package.
    fn cpu_temp(&self) -> Option<f64> {
        let comps = self.components.as_ref()?;
        let pick = |words: &[&str]| {
            comps.iter().find_map(|c| {
                let label = c.label().to_ascii_lowercase();
                words
                    .iter()
                    .any(|w| label.contains(w))
                    .then(|| c.temperature())
                    .flatten()
            })
        };
        pick(&["package id", "tctl", "tdie"])
            .or_else(|| pick(&["coretemp", "k10temp", "zenpower", "cpu"]))
            .map(f64::from)
    }

    /// All hardware with its specs; removed drives come last, disconnected.
    pub fn items(&self) -> Vec<Item> {
        let s = &self.static_specs;
        let mut items = Vec::new();

        let mut cpu = Item::new("cpu", "cpu", s.cpu_brand.clone());
        cpu.subject = Some("cpu".into());
        cpu.metrics = vec!["usage", "temp", "freq"];
        cpu.specs = vec![
            Spec::new("vendor", s.cpu_vendor.clone()),
            s.cores
                .map_or_else(|| Spec::na("cores", "driver"), |c| Spec::new("cores", c)),
            Spec::new("threads", s.threads),
            Spec::new("arch", s.arch.clone()),
        ];
        if let Some(max) = self.sys.cpus().iter().map(|c| c.frequency()).max() {
            cpu.specs.push(Spec::with_unit("frequency", max, "MHz"));
        }
        if cfg!(windows) {
            cpu.na.insert("temp", "windows");
        } else if self.cpu_temp().is_none() {
            cpu.na.insert("temp", "driver");
        }
        items.push(cpu);

        for (i, g) in self.gpus.iter().enumerate() {
            let mut item = Item::new(format!("gpu-{i}"), "gpu", g.name.clone());
            item.subject = Some(format!("gpu:{i}"));
            item.metrics = vec!["usage", "temp", "vram"];
            item.specs = vec![
                Spec::new("vendor", g.vendor.clone()),
                Spec::new("driver", g.driver.clone()),
                g.vram_total
                    .map_or_else(|| Spec::na("vram", "driver"), |v| Spec::bytes("vram", v)),
                Spec::new("location", g.location.clone()),
            ];
            for (metric, reason) in os::gpu_unavailable(g) {
                item.na.insert(metric, reason);
            }
            items.push(item);
        }

        let mut ram = Item::new("ram", "ram", "Memory");
        ram.subject = Some("ram".into());
        ram.metrics = vec!["used", "swap"];
        ram.specs = vec![
            Spec::bytes("total", self.sys.total_memory()),
            Spec::bytes("swap", self.sys.total_swap()),
        ];
        let used: Vec<&Module> = s.modules.iter().filter(|m| m.size > 0).collect();
        if !used.is_empty() {
            ram.specs.push(Spec::new(
                "modules",
                format!("{} / {}", used.len(), s.modules.len()),
            ));
            if let Some(kind) = used.iter().find_map(|m| m.kind.clone()) {
                ram.specs.push(Spec::new("type", kind));
            }
            if let Some(speed) = used.iter().find_map(|m| m.speed_mts) {
                ram.specs.push(Spec::with_unit("speed", speed, "MT/s"));
            }
        }
        for m in &used {
            let mut module = Item::new(format!("ram-{}", slug(&m.slot)), "module", m.slot.clone());
            module.specs.push(Spec::bytes("size", m.size));
            if let Some(v) = &m.kind {
                module.specs.push(Spec::new("type", v.clone()));
            }
            if let Some(v) = m.speed_mts {
                module.specs.push(Spec::with_unit("speed", v, "MT/s"));
            }
            if let Some(v) = &m.vendor {
                module.specs.push(Spec::new("vendor", v.clone()));
            }
            if let Some(v) = &m.part {
                module.specs.push(Spec::new("part", v.clone()));
            }
            ram.children.push(module);
        }
        items.push(ram);

        for (d, connected) in self
            .drives
            .iter()
            .map(|d| (d, true))
            .chain(self.gone.iter().map(|d| (d, false)))
        {
            items.push(self.drive_item(d, connected));
        }

        if let Some(nets) = &self.networks {
            for (name, data) in nets.iter() {
                let name = name.to_string_lossy().into_owned();
                if !os::is_physical_adapter(&name) {
                    continue;
                }
                let mut item = Item::new(format!("net-{}", slug(&name)), "network", name.clone());
                item.subject = Some(format!("net:{name}"));
                item.metrics = vec!["rx", "tx"];
                item.specs.push(Spec::new(
                    "type",
                    if os::is_wireless(&name) {
                        "wifi"
                    } else {
                        "ethernet"
                    },
                ));
                if !data.mac_address().is_unspecified() {
                    item.specs
                        .push(Spec::new("mac", data.mac_address().to_string()));
                }
                let ips: Vec<String> = data
                    .ip_networks()
                    .iter()
                    .map(|n| format!("{}/{}", n.addr, n.prefix))
                    .collect();
                if !ips.is_empty() {
                    item.specs.push(Spec::new("addresses", ips.join(", ")));
                }
                if let Some(speed) = data.receive_link_speed().filter(|s| *s > 0) {
                    item.specs
                        .push(Spec::with_unit("link", speed / 1_000_000, "Mbit/s"));
                }
                items.push(item);
            }
        }

        let mut sensors = Item::new("sensors", "sensors", "Sensors");
        if let Some(comps) = &self.components {
            for c in comps.iter() {
                if let Some(t) = c.temperature() {
                    sensors.specs.push(Spec {
                        key: "sensor",
                        value: json!({ "label": c.label(), "value": t, "max": c.critical() }),
                        unit: Some("°C"),
                        na: None,
                    });
                }
            }
        }
        // Each fan links to its page in the fans tab.
        for f in crate::fans::inventory().fans {
            let Some(rpm) = f.rpm else { continue };
            sensors.specs.push(Spec {
                key: "fan",
                value: json!({ "label": f.header, "value": rpm, "fan": f.id }),
                unit: Some("rpm"),
                na: None,
            });
        }
        if sensors.specs.is_empty() {
            sensors.specs.push(Spec::na(
                "sensor",
                if cfg!(windows) { "windows" } else { "driver" },
            ));
        }
        items.push(sensors);
        items.extend(os::usb());

        if let Some(b) = os::battery() {
            let mut item = Item::new("battery", "battery", "Battery");
            item.subject = Some("battery".into());
            item.metrics = vec!["level"];
            item.specs.push(Spec::with_unit("level", b.level, "%"));
            item.specs.push(Spec::new("charging", b.charging));
            items.push(item);
        }
        items
    }

    fn drive_item(&self, d: &Drive, connected: bool) -> Item {
        let name = d.model.clone().unwrap_or_else(|| d.id.clone());
        let mut item = Item::new(format!("drive-{}", d.id), "drive", name);
        item.connected = connected;
        item.subject = Some(format!("drive:{}", d.id));
        item.metrics = vec!["read", "write"];
        item.specs = vec![
            Spec::bytes("size", d.size),
            Spec::new("type", d.kind),
            Spec::new("removable", d.removable),
        ];
        if let Some(bus) = &d.bus {
            item.specs.push(Spec::new("bus", bus.clone()));
        }
        match d.model {
            Some(_) => {}
            None if cfg!(windows) => item.specs.push(Spec::na("model", "windows")),
            None => {}
        }
        if d.io.is_none() && connected {
            let reason = if cfg!(windows) { "windows" } else { "driver" };
            item.na.insert("read", reason);
            item.na.insert("write", reason);
        }
        if cfg!(windows) {
            item.specs.push(Spec::na("health", "windows"));
        }
        for p in &d.partitions {
            let mut part = Item::new(
                format!("part-{}", p.id),
                "partition",
                p.label.clone().unwrap_or_else(|| p.device.clone()),
            );
            part.connected = connected;
            part.subject = Some(format!("part:{}", p.id));
            part.metrics = vec!["free"];
            part.specs.push(Spec::new("device", p.device.clone()));
            if let Some(fs) = &p.fs {
                part.specs.push(Spec::new("filesystem", fs.clone()));
            }
            part.specs.push(Spec::bytes("size", p.size));
            if let Some((total, avail)) = partition_space(p, self.disks.as_ref()) {
                part.specs
                    .push(Spec::bytes("used", total.saturating_sub(avail)));
                part.specs.push(Spec::bytes("free", avail));
            }
            if let Some(m) = &p.mount {
                part.specs.push(Spec::new("mount", m.clone()));
            }
            item.children.push(part);
        }
        item
    }

    /// The current drives, shared with the thread of the health checks.
    pub fn drives_handle(&self) -> Arc<Mutex<Vec<Drive>>> {
        self.shared.clone()
    }

    /// The PC summary: operating system, mainboard and processor.
    pub fn system_specs(&self) -> Vec<Spec> {
        let s = &self.static_specs;
        let mut out = vec![
            Spec::new("os", s.os.clone()),
            Spec::new(
                if cfg!(windows) { "build" } else { "kernel" },
                s.kernel.clone(),
            ),
            Spec::new("host", s.host.clone()),
        ];
        out.extend(s.board.iter().cloned());
        out
    }

    /// Warnings for the overview: drives almost full, hardware too hot.
    pub fn warnings(&self, snap: &Snapshot) -> Vec<Value> {
        let mut out = Vec::new();
        for d in &self.drives {
            for p in &d.partitions {
                let Some((total, avail)) = partition_space(p, self.disks.as_ref()) else {
                    continue;
                };
                let (total, avail) = (total as f64, avail as f64);
                let low =
                    avail < total * LOW_SPACE_SHARE || (total > 100e9 && avail < LOW_SPACE_BYTES);
                if total > 0.0 && low {
                    out.push(json!({
                        "kind": "low-space",
                        "item": format!("part-{}", p.id),
                        "name": match (&p.label, &p.mount) {
                            (Some(l), Some(m)) => format!("{l} ({m})"),
                            (_, Some(m)) => m.clone(),
                            _ => p.device.clone(),
                        },
                        "free": avail,
                    }));
                }
            }
        }
        if let Some(t) = snap.get("cpu", "temp").filter(|t| *t >= HOT_CPU) {
            out.push(json!({ "kind": "hot", "item": "cpu", "name": self.static_specs.cpu_brand, "temp": t }));
        }
        for (i, g) in self.gpus.iter().enumerate() {
            if let Some(t) = snap
                .get(&format!("gpu:{i}"), "temp")
                .filter(|t| *t >= HOT_GPU)
            {
                out.push(
                    json!({ "kind": "hot", "item": format!("gpu-{i}"), "name": g.name, "temp": t }),
                );
            }
        }
        out
    }
}

/// Health of drives, which may take a moment (Linux asks udisks2):
/// `(drive id, healthy)` for drives that report it.
pub fn drive_health(drives: &[Drive]) -> Vec<(String, bool)> {
    os::drive_health(drives)
}

/// `(total, available)` of a mounted partition.
fn partition_space(p: &Partition, disks: Option<&Disks>) -> Option<(u64, u64)> {
    let mount = p.mount.as_ref()?;
    disks?
        .iter()
        .find(|d| d.mount_point().to_string_lossy() == mount.as_str())
        .map(|d| (d.total_space(), d.available_space()))
}

/// An id made of lowercase letters, digits and dashes.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "x".into() } else { out }
}

/// Text without control characters: a terminal would obey them.
fn plain(text: &str) -> String {
    text.replace(char::is_control, "?")
}

/// The PC summary as plain text, for `specs` and "Copy as text".
pub fn summary_text(system: &[Spec], items: &[Item]) -> String {
    fn value(s: &Spec) -> String {
        if s.na.is_some() {
            return "not available".into();
        }
        let v = match &s.value {
            Value::String(t) => t.clone(),
            Value::Object(o) => format!(
                "{} {}",
                o.get("label").and_then(Value::as_str).unwrap_or_default(),
                o.get("value").map(|v| v.to_string()).unwrap_or_default()
            ),
            other => other.to_string(),
        };
        // Names come from devices, which can write anything into them.
        let v = plain(&v);
        match s.unit {
            Some("bytes") => s.value.as_u64().map_or(v, format_bytes),
            Some(unit) => format!("{v} {unit}"),
            None => v,
        }
    }
    let mut out = String::new();
    for s in system {
        out.push_str(&format!("{:<12} {}\n", s.key, value(s)));
    }
    fn walk(out: &mut String, item: &Item, depth: usize) {
        let pad = "  ".repeat(depth);
        let state = if item.connected {
            ""
        } else {
            " (disconnected)"
        };
        out.push_str(&format!(
            "\n{pad}[{}] {}{state}\n",
            item.kind,
            plain(&item.name)
        ));
        for s in &item.specs {
            out.push_str(&format!("{pad}  {:<12} {}\n", s.key, value(s)));
        }
        for c in &item.children {
            walk(out, c, depth + 1);
        }
    }
    for item in items {
        walk(&mut out, item, 0);
    }
    out
}

/// Bytes in binary units with one decimal, such as `15.6 GiB`.
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_safe_ids() {
        assert_eq!(slug("Controller0-DIMMA1"), "controller0-dimma1");
        assert_eq!(slug("enp5s0"), "enp5s0");
        assert_eq!(slug(" a b/c "), "a-b-c");
        assert_eq!(slug("ä"), "x");
    }

    #[test]
    fn bytes_are_readable() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(16 * 1024 * 1024 * 1024), "16.0 GiB");
    }

    /// Runs against the real machine: at least a processor, memory and the
    /// sensors entry, every id unique, and values in plausible ranges.
    #[test]
    fn the_collector_lists_this_machine() {
        let mut c = Collector::new();
        let items = c.items();
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert!(ids.contains(&"cpu") && ids.contains(&"ram") && ids.contains(&"sensors"));
        let mut all = ids.clone();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), ids.len(), "{ids:?}");
        std::thread::sleep(std::time::Duration::from_millis(250));
        c.sample();
        std::thread::sleep(std::time::Duration::from_millis(250));
        let snap = c.sample();
        let usage = snap.get("cpu", "usage").unwrap();
        assert!((0.0..=100.0).contains(&usage));
        assert!(snap.get("ram", "used").unwrap() > 0.0);
        let text = summary_text(&c.system_specs(), &items);
        assert!(text.contains("[cpu]"), "{text}");
    }
}
