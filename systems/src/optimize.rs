//! "Optimize": what can be updated, removed, made faster or repaired. A check
//! only looks. Actions run one after the other in their own thread; those
//! that need administrator rights share one password dialog.

use crate::cleanup::Quick;
use crate::live::{Failure, on_field};
use crate::progress::Activity;
use crate::service::Clients;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// One line of the page.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Point {
    pub id: String,
    /// `current`, `old`, `fast` or `problem`.
    pub section: &'static str,
    /// Names the texts of the interface.
    pub kind: &'static str,
    /// `todo`, `ok`, or `waiting` for the next restart.
    pub state: &'static str,
    /// Part of "Optimize everything": harmless or easy to undo.
    pub auto: bool,
    /// Has an action the service runs.
    pub run: bool,
    pub name: Option<String>,
    pub count: Option<usize>,
    pub size: Option<u64>,
    /// `password` or `restart`.
    pub needs: Vec<&'static str>,
    pub list: Vec<String>,
}

fn point(section: &'static str, kind: &'static str, todo: bool) -> Point {
    Point {
        id: kind.into(),
        section,
        kind,
        state: if todo { "todo" } else { "ok" },
        ..Point::default()
    }
}

#[derive(Default)]
struct State {
    /// `check` or `run`, and the point it works on.
    job: Option<&'static str>,
    step: Option<String>,
    points: Vec<Point>,
    checked: Option<i64>,
    /// What the last run did: `done`, or why not.
    results: BTreeMap<String, String>,
    quick: Option<Quick>,
    /// The points of the running job in their order, and when the job and
    /// its current point started (ms), for the progress and the time left.
    steps: Vec<String>,
    started: Option<i64>,
    step_started: Option<i64>,
    /// What the current point is doing right now.
    activity: Option<Activity>,
    /// When the interfaces heard about the activity last.
    told: Option<Instant>,
}

#[derive(Clone)]
pub struct Optimize {
    state: Arc<Mutex<State>>,
    clients: Clients,
}

/// Tests never ask or change the real system.
fn testing() -> bool {
    std::env::var_os("TUXHUB_SYSTEMS_TEST_HELPER").is_some()
}

impl Optimize {
    pub fn new(clients: Clients) -> Self {
        Self {
            state: Arc::default(),
            clients,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tell(&self) {
        self.clients.notify("optimize-changed", json!({}));
    }

    fn step(&self, id: &str) {
        let mut s = self.lock();
        s.step = Some(id.into());
        s.step_started = Some(crate::collect::now_ms());
        s.activity = None;
        drop(s);
        self.tell();
    }

    /// What the current point does now. Programs print many lines a
    /// second; the interfaces hear of it at most three times a second.
    fn report(&self, a: Activity) {
        let mut s = self.lock();
        s.activity = Some(a);
        if s.told
            .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
        {
            return;
        }
        s.told = Some(Instant::now());
        drop(s);
        self.tell();
    }

    pub fn request(&self, method: &str, params: &Value) -> Result<Value, Failure> {
        match method {
            "systems.optimize.result" => {
                let s = self.lock();
                Ok(json!({
                    "job": s.job, "step": s.step, "points": s.points,
                    "checked": s.checked, "results": s.results,
                    "steps": s.steps, "started": s.started,
                    "step_started": s.step_started, "activity": s.activity,
                    "now": crate::collect::now_ms(),
                }))
            }
            "systems.optimize.check" => {
                self.lock().results.clear();
                self.start("check", |me| me.check())
            }
            "systems.optimize.run" => {
                let ids: Vec<String> = serde_json::from_value(params["ids"].clone())
                    .map_err(|_| on_field("ids", "expected a list of points"))?;
                let chosen: Vec<Point> = {
                    let s = self.lock();
                    let find = |id: &String| {
                        let found = s.points.iter().find(|p| p.id == *id);
                        found.filter(|p| p.run && p.state == "todo").cloned()
                    };
                    ids.iter().filter_map(find).collect()
                };
                if chosen.is_empty() || chosen.len() != ids.len() {
                    return Err(on_field("ids", "unknown point, check again"));
                }
                {
                    let mut s = self.lock();
                    s.results.clear();
                    s.steps = chosen.iter().map(|p| p.id.clone()).collect();
                }
                self.start("run", move |me| {
                    me.run(&chosen);
                    me.check();
                    me.recheck(&chosen);
                })
            }
            "systems.optimize.autostart" => {
                let on = params["on"].as_bool();
                if let Some(on) = on {
                    let file = params["file"].as_str().unwrap_or_default();
                    os::set_autostart(file, on)?;
                }
                Ok(json!({ "entries": os::autostart() }))
            }
            "systems.optimize.power" => {
                if let Some(p) = params["profile"].as_str() {
                    os::set_power(p)?;
                }
                let (active, profiles) = os::power().unwrap_or_default();
                Ok(json!({ "active": active, "profiles": profiles }))
            }
            "systems.optimize.open" => {
                os::open(params["kind"].as_str().unwrap_or_default())?;
                Ok(json!(true))
            }
            "systems.optimize.restart" => {
                let upgrade = params["kind"] == "release";
                if testing() {
                    return Ok(json!(true));
                }
                if !upgrade {
                    os::restart()?;
                    return Ok(json!(true));
                }
                // The password dialog must not hold up the service.
                self.start("run", |me| {
                    let p = Point {
                        id: "release".into(),
                        kind: "release-start",
                        ..Point::default()
                    };
                    me.lock().steps = vec![p.id.clone()];
                    me.step(&p.id);
                    let results = os::as_root(&[&p], &|_, a| me.report(a));
                    me.lock().results.extend(results);
                })
            }
            other => Err(format!("unknown method {other:?}").into()),
        }
    }

    fn start(
        &self,
        job: &'static str,
        work: impl FnOnce(&Self) + Send + 'static,
    ) -> Result<Value, Failure> {
        {
            let mut s = self.lock();
            if s.job.is_some() {
                return Err("another check or action is running".into());
            }
            s.job = Some(job);
            s.started = Some(crate::collect::now_ms());
            if job == "check" {
                s.steps.clear();
            }
        }
        self.tell();
        let me = self.clone();
        std::thread::spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&me)));
            let mut s = me.lock();
            (s.job, s.step) = (None, None);
            (s.started, s.step_started, s.activity) = (None, None, None);
            s.steps.clear();
            drop(s);
            me.tell();
        });
        Ok(json!({ "started": true }))
    }

    fn check(&self) {
        let quick = Quick::look();
        let mut points = Vec::new();
        if let Some(q) = &quick {
            let size = q.safe();
            let mut p = point("old", "caches", size > 0);
            (p.size, p.auto, p.run) = (Some(size), true, true);
            points.push(p);
            let images = q.size("containers");
            if images > 0 {
                let mut p = point("old", "containers", true);
                p.size = Some(images);
                points.push(p);
            }
        }
        if !testing() {
            os::look(&mut points);
        }
        let mut s = self.lock();
        s.quick = quick;
        s.points = points;
        s.checked = Some(crate::collect::now_ms());
    }

    /// An action that worked, but whose point is still the same, did not
    /// change anything: that is said, never "done".
    fn recheck(&self, chosen: &[Point]) {
        let mut s = self.lock();
        let unchanged = |p: &Point| {
            let now = s.points.iter().find(|n| n.id == p.id);
            let same =
                now.is_some_and(|n| n.state == "todo" && n.list == p.list && n.count == p.count);
            same && s.results.get(&p.id).is_some_and(|r| r == "done") && p.kind != "caches"
        };
        let ids: Vec<String> = chosen
            .iter()
            .filter(|p| unchanged(p))
            .map(|p| p.id.clone())
            .collect();
        for id in ids {
            s.results.insert(id, "unchanged".into());
        }
    }

    fn run(&self, chosen: &[Point]) {
        let mut root = Vec::new();
        for p in chosen {
            let result = if p.kind == "caches" {
                self.step(&p.id);
                let quick = self.lock().quick.take();
                let me = self.clone();
                let hook = Arc::new(move |share: f64| {
                    me.report(Activity {
                        share: Some(share),
                        ..Activity::new("clean")
                    });
                });
                quick.map_or(Err("failed".into()), |q| q.free(&self.clients, hook))
            } else if os::needs_root(p) {
                root.push(p);
                continue;
            } else {
                self.step(&p.id);
                os::act(p, &|a| self.report(a))
            };
            let text = result.err().unwrap_or_else(|| "done".into());
            self.lock().results.insert(p.id.clone(), text);
        }
        if let Some(first) = root.first() {
            self.step(&first.id);
            let results = os::as_root(&root, &|n, a| {
                // The script says when it begins the next point.
                if let Some(p) = root.get(n)
                    && self.lock().step.as_deref() != Some(p.id.as_str())
                {
                    self.step(&p.id);
                }
                self.report(a);
            });
            self.lock().results.extend(results);
        }
    }
}

/// The program of Optimize's steps as root.
#[cfg(unix)]
pub(crate) fn root_script() -> String {
    os::script()
}

#[cfg(unix)]
mod os {
    use super::*;
    use crate::cleanup::run;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const UPOWER: [&str; 3] = [
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
        "org.freedesktop.UPower.PowerProfiles",
    ];

    fn exists(path: &str) -> bool {
        Path::new(path).exists()
    }

    // ------------------------------------------------------------ Looking

    pub fn look(points: &mut Vec<Point>) {
        let root = exists("/usr/bin/pkexec");
        if exists("/usr/bin/pkcon") {
            let waits = crate::cleanup::update_waits();
            let text = run("pkcon", &["-p", "-c", "86400", "get-updates"], 120);
            let list = updates(&text.unwrap_or_default());
            let mut p = point("current", "system", !list.is_empty());
            (p.count, p.list) = (Some(list.len()), list);
            (p.auto, p.run, p.needs) = (true, true, vec!["restart"]);
            if waits {
                (p.state, p.auto, p.run) = ("waiting", false, false);
            }
            points.push(p);
        }
        points.extend(release(points));
        if exists("/usr/bin/flatpak") {
            let columns = "--columns=application,branch,version,origin";
            let text = run("flatpak", &["remote-ls", "--updates", columns], 60);
            let local = run(
                "flatpak",
                &["list", "--columns=application,branch,version"],
                30,
            );
            let oci = run("flatpak", &["remotes", "--columns=name,options"], 10);
            let list = flatpak_updates(
                &text.unwrap_or_default(),
                &local.unwrap_or_default(),
                &oci.unwrap_or_default(),
            );
            let mut p = point("current", "flatpak", !list.is_empty());
            (p.count, p.auto, p.run) = (Some(list.len()), true, true);
            p.list = list;
            points.push(p);
        }
        if exists("/usr/bin/fwupdmgr") {
            let text = run("fwupdmgr", &["get-updates", "--json"], 40).unwrap_or_default();
            let list = firmware(&text);
            let mut p = point("current", "firmware", !list.is_empty());
            (p.count, p.list) = (Some(list.len()), list);
            points.push(p);
        }
        if root {
            for (kind, size) in crate::cleanup::system_sizes() {
                let mut p = point("old", kind, size > 10_000_000);
                (p.size, p.auto, p.run, p.needs) = (Some(size), true, true, vec!["password"]);
                // They belong to the update that waits.
                if kind == "packages" && crate::cleanup::update_waits() {
                    (p.state, p.auto, p.run) = ("waiting", false, false);
                }
                if p.state != "ok" {
                    points.push(p);
                }
            }
        }
        if root && exists("/usr/bin/dnf5") {
            let args = ["-C", "repoquery", "--unneeded", "--qf", "%{full_nevra}\n"];
            let text = run("dnf5", &args, 60).unwrap_or_default();
            let list: Vec<String> = (text.lines().map(str::trim))
                .filter(|l| is_name(l))
                .map(str::to_string)
                .collect();
            let mut p = point("old", "orphans", !list.is_empty());
            (p.count, p.run, p.needs) = (Some(list.len()), true, vec!["password"]);
            p.list = list;
            points.push(p);
        }
        points.push(memory());
        let same = duplicates(&autostart());
        let mut p = point("fast", "autostart", !same.is_empty());
        (p.auto, p.run, p.list) = (true, true, same);
        points.push(p);
        if let Some((active, _)) = power() {
            let mut p = point("fast", "power", false);
            p.name = Some(active);
            points.push(p);
        }
        if let Ok(text) = run(
            "systemctl",
            &["show", "-P", "UnitFileState", "fstrim.timer"],
            10,
        ) && !text.trim().is_empty()
        {
            let mut p = point("fast", "trim", text.trim() != "enabled");
            (p.auto, p.run, p.needs) = (root, root, vec!["password"]);
            points.push(p);
        }
        if let Ok(text) = run("systemd-analyze", &["time"], 10)
            && let Some((_, time)) = text.lines().next().unwrap_or_default().split_once("= ")
        {
            let mut p = point("fast", "boot", false);
            p.name = Some(time.trim().to_string());
            points.push(p);
        }
        problems(points, root);
    }

    /// A newer Fedora. It is downloaded first and installed at a restart.
    fn release(points: &[Point]) -> Option<Point> {
        let system = std::fs::read_to_string("/etc/os-release").ok()?;
        let value = |key: &str| {
            let line = system.lines().find_map(|l| l.strip_prefix(key));
            line.map(|v| v.trim_matches('"').to_string())
        };
        let fits =
            value("ID=")? == "fedora" && exists("/usr/bin/dnf5") && exists("/usr/bin/pkexec");
        if !fits || exists("/run/ostree-booted") {
            return None;
        }
        let now: u32 = value("VERSION_ID=")?.parse().ok()?;
        let url = "https://fedoraproject.org/releases.json";
        let text = run("curl", &["-sfL", "--max-time", "20", url], 25).ok()?;
        let next = newest(&text).filter(|n| *n > now);
        let mut p = point("current", "release", next.is_some());
        p.needs = vec!["password", "restart"];
        p.name = Some(next.unwrap_or(now).to_string());
        if next.is_none() {
            return Some(p);
        }
        // The state of dnf5 names the release it downloaded.
        let state = "/usr/lib/sysimage/libdnf5/offline/offline-transaction-state.toml";
        let state = std::fs::read_to_string(state).unwrap_or_default();
        let ready = state.contains("download-complete") && state.contains("system-upgrade");
        let current = points.iter().any(|p| p.kind == "system" && p.state == "ok");
        if ready {
            p.state = "waiting";
        } else if current {
            p.run = true;
        } else {
            p.kind = "release-updates";
        }
        Some(p)
    }

    /// The newest finished release; "45 Beta" does not count.
    pub fn newest(text: &str) -> Option<u32> {
        let v: Value = serde_json::from_str(text).ok()?;
        let number = |r: &Value| r["version"].as_str()?.parse::<u32>().ok();
        v.as_array()?.iter().filter_map(number).max()
    }

    /// Apps and runtimes with an update. Remotes that are OCI registries,
    /// such as the Flatpaks of Fedora, have no ostree commits: flatpak makes
    /// one up on each side, so `remote-ls --updates` lists them forever while
    /// `flatpak update` finds nothing. There only a new version counts.
    pub fn flatpak_updates(updates: &str, installed: &str, remotes: &str) -> Vec<String> {
        let cols = |l: &str| {
            l.split('\t')
                .map(str::trim)
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let oci: Vec<String> = (remotes.lines().map(cols))
            .filter(|c| c.get(1).is_some_and(|o| o.split(',').any(|o| o == "oci")))
            .map(|c| c[0].clone())
            .collect();
        let have: Vec<Vec<String>> = installed.lines().map(cols).collect();
        let real = |c: &Vec<String>| {
            let (id, branch, version, origin) = (&c[0], c.get(1)?, c.get(2)?, c.get(3)?);
            let same = have.iter().any(|h| {
                h.first() == Some(id) && h.get(1) == Some(branch) && h.get(2) == Some(version)
            });
            let phantom = oci.contains(origin) && (same || version.is_empty());
            (!phantom && !id.is_empty()).then(|| id.clone())
        };
        let mut list: Vec<String> = updates.lines().map(cols).filter_map(|c| real(&c)).collect();
        list.dedup();
        list
    }

    /// Packages in the output of `pkcon get-updates`.
    pub fn updates(text: &str) -> Vec<String> {
        let package = |l: &str| {
            let l = l.trim();
            let (head, _) = l.strip_suffix(')')?.rsplit_once(" (")?;
            Some(head.split_whitespace().nth(1)?.to_string())
        };
        text.lines().filter_map(package).collect()
    }

    fn firmware(text: &str) -> Vec<String> {
        let v: Value = serde_json::from_str(text).unwrap_or_default();
        let devices = v["Devices"].as_array().cloned().unwrap_or_default();
        let name = |d: &Value| d["Name"].as_str().map(str::to_string);
        devices.iter().filter_map(name).collect()
    }

    fn memory() -> Point {
        let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let kib = |key: &str| {
            let line = text.lines().find(|l| l.starts_with(key))?;
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        };
        let total = kib("MemTotal:").unwrap_or(0);
        let free = kib("MemAvailable:").unwrap_or(total);
        let mut p = point("fast", "memory", free * 100 < total * 15);
        p.size = Some(free * 1024);
        p
    }

    /// Package and unit names that are passed on to a script.
    pub(crate) fn is_name(name: &str) -> bool {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"._+-:~^@\\".contains(&b);
        !name.is_empty() && name.len() < 256 && !name.starts_with('-') && name.bytes().all(plain)
    }

    // ----------------------------------------------------------- Problems

    fn failed(scope: &str) -> Vec<String> {
        let args = [
            scope,
            "--failed",
            "--output=json",
            "--no-pager",
            "list-units",
        ];
        let v: Value = run("systemctl", &args, 10)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let units = v.as_array().cloned().unwrap_or_default();
        let name = |u: &Value| u["unit"].as_str().map(str::to_string);
        (units.iter().filter_map(name))
            .filter(|n| is_name(n))
            .collect()
    }

    /// Units that did one thing and are over: only their mark is left.
    pub fn is_leftover(unit: &str) -> bool {
        unit.ends_with(".scope") || unit.starts_with("run-") || unit.starts_with("drkonqi-")
    }

    fn problems(points: &mut Vec<Point>, root: bool) {
        for (scope, flag) in [("system", "--system"), ("user", "--user")] {
            let (old, units): (Vec<_>, Vec<_>) =
                failed(flag).into_iter().partition(|u| is_leftover(u));
            let needs = if scope == "system" {
                vec!["password"]
            } else {
                vec![]
            };
            let can = root || scope == "user";
            if !old.is_empty() {
                let mut p = point("problem", "leftovers", true);
                p.id = format!("leftovers:{scope}");
                (p.count, p.auto, p.run) = (Some(old.len()), can, can);
                (p.needs, p.list) = (needs.clone(), old);
                points.push(p);
            }
            for unit in units {
                let mut p = point("problem", "service", true);
                p.id = format!("unit:{scope}:{unit}");
                (p.auto, p.run, p.needs) = (can, can, needs.clone());
                if unit == "vmware.service" && exists("/usr/bin/vmware-modconfig") {
                    p.kind = "vmware";
                    p.auto = false;
                    let state = run("mokutil", &["--sb-state"], 5).unwrap_or_default();
                    if state.contains("SecureBoot enabled") {
                        // Own kernel modules need an own key first.
                        (p.kind, p.run) = ("vmware-secureboot", false);
                    }
                } else if scope == "user" && unit.ends_with("@autostart.service") {
                    p.kind = "autostart-failed";
                }
                p.name = Some(unit);
                points.push(p);
            }
        }
        // Fans: shown here, fixed in the fans tab.
        if let Ok(config) = crate::paths::config_dir() {
            for (kind, id, name) in crate::fans::problems(&config) {
                let mut p = point("problem", kind, true);
                p.id = format!("fan:{id}");
                p.name = name;
                if kind == "fan-driver-reboot" {
                    p.state = "waiting";
                }
                points.push(p);
            }
        }
        for (exe, count) in crashes() {
            let package = run("rpm", &["-qf", "--qf", "%{NAME}", &exe], 10);
            let package = package.ok().filter(|p| is_name(p));
            let can = root && package.is_some() && exists("/usr/bin/dnf5");
            let mut p = point("problem", "crash", true);
            p.id = format!("crash:{exe}");
            (p.run, p.needs) = (can, vec!["password"]);
            (p.name, p.count) = (Some(exe), Some(count));
            p.list = package.into_iter().collect();
            points.push(p);
        }
    }

    /// When the PC started, in seconds.
    fn boot_time() -> u64 {
        let stat = std::fs::read_to_string("/proc/stat").unwrap_or_default();
        let boot = stat.lines().find_map(|l| l.strip_prefix("btime "));
        boot.and_then(|b| b.trim().parse().ok()).unwrap_or(0)
    }

    /// Programs that crashed at least three times since the PC started. What
    /// ran before that is not known any more.
    fn crashes() -> Vec<(String, usize)> {
        let since = format!("--since=@{}", boot_time());
        let args = ["list", &since, "--json=short", "--no-pager", "-q"];
        let text = run("coredumpctl", &args, 20).unwrap_or_default();
        often(&text, &running())
    }

    /// Start of the oldest process of each program file, in microseconds.
    fn running() -> BTreeMap<String, u64> {
        let boot = boot_time();
        // SAFETY: only reads a constant of the system.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
        let mut out = BTreeMap::new();
        for p in crate::collect::procs::Tracker::new().scan(&[], false) {
            if let Some(exe) = p.exe {
                let start = (boot + p.start / ticks) * 1_000_000;
                let first = out.entry(exe).or_insert(start);
                *first = start.min(*first);
            }
        }
        out
    }

    /// Leaves out programs that kept running all the time: then only extra
    /// copies failed, for example some started without a screen.
    pub fn often(text: &str, running: &BTreeMap<String, u64>) -> Vec<(String, usize)> {
        let v: Value = serde_json::from_str(text).unwrap_or_default();
        let mut found: BTreeMap<String, (usize, u64)> = BTreeMap::new();
        for c in v.as_array().into_iter().flatten() {
            let (Some(exe), Some(time)) = (c["exe"].as_str(), c["time"].as_u64()) else {
                continue;
            };
            let f = found.entry(exe.to_string()).or_default();
            *f = (f.0 + 1, if f.1 == 0 { time } else { f.1.min(time) });
            let kept = running.get(exe).is_some_and(|start| *start < time);
            if kept {
                f.0 -= 1;
            }
        }
        let list = found.into_iter().map(|(exe, (n, _))| (exe, n));
        list.filter(|(exe, n)| *n >= 3 && Path::new(exe).is_absolute())
            .collect()
    }

    // ------------------------------------------------------------- Acting

    pub fn needs_root(p: &Point) -> bool {
        p.needs.contains(&"password")
    }

    fn quiet(program: &str, args: &[&str], seconds: u64) -> Result<(), String> {
        run(program, args, seconds)
            .map(drop)
            .map_err(|_| "failed".into())
    }

    /// Runs a program and tells what it is doing from its lines.
    fn watched(
        program: &str,
        args: &[&str],
        seconds: u64,
        mut read: impl FnMut(&str),
    ) -> Result<(), String> {
        let mut cmd = Command::new(program);
        cmd.args(args);
        match crate::progress::run_lines(&mut cmd, b"", seconds, |l| read(l)) {
            Ok((true, ..)) => Ok(()),
            _ => Err("failed".into()),
        }
    }

    pub fn act(p: &Point, report: &dyn Fn(Activity)) -> Result<(), String> {
        match p.kind {
            "flatpak" => {
                report(Activity::new("prepare"));
                let args = ["update", "-y", "--noninteractive"];
                watched("flatpak", &args, 3600, |l| {
                    if let Some(a) = crate::progress::flatpak(l) {
                        report(a);
                    }
                })
            }
            // Installed at the next restart, like the desktop does it.
            "system" => {
                let mut now = Activity::new("prepare");
                report(now.clone());
                let args = ["-p", "-y", "--only-download", "update"];
                watched("pkcon", &args, 7200, |l| {
                    if crate::progress::pkcon(l, &mut now) {
                        report(now.clone());
                    }
                })?;
                report(Activity::new("prepare"));
                quiet("pkcon", &["-p", "offline-trigger"], 120)
            }
            "autostart" => p.list.iter().try_for_each(|f| set_autostart(f, false)),
            "leftovers" => {
                let mut args = vec!["--user", "reset-failed", "--"];
                args.extend(p.list.iter().map(String::as_str));
                quiet("systemctl", &args, 20)
            }
            "autostart-failed" => {
                let unit = p.name.as_deref().unwrap_or_default();
                let id = crate::active::unit_app(unit).ok_or("failed")?;
                set_autostart(&format!("{id}.desktop"), false)?;
                quiet("systemctl", &["--user", "reset-failed", "--", unit], 20)
            }
            "service" => {
                let unit = p.name.as_deref().unwrap_or_default();
                quiet("systemctl", &["--user", "restart", "--", unit], 60)?;
                std::thread::sleep(std::time::Duration::from_secs(3));
                quiet("systemctl", &["--user", "is-active", "--", unit], 10)
                    .map_err(|_| "still-failing".into())
            }
            _ => Err("failed".into()),
        }
    }

    /// A fixed script. Names arrive as arguments and are never part of it;
    /// `is_name` allows no spaces, so packages can be one list.
    const SCRIPT: &str = r#"
export LC_ALL=C PATH=/usr/sbin:/usr/bin:/sbin:/bin
cd /
# Only what Optimize can have found, whoever started this.
orphans() {
  known=$(dnf5 -q --disablerepo='*' repoquery --unneeded --qf '%{full_nevra}\n') || return 1
  for p in $1; do printf '%s\n' "$known" | grep -qxF -- "$p" || return 1; done
}
newer() { (. /etc/os-release; case $1 in ''|*[!0-9]*) exit 1;; esac; [ "$1" -gt "$VERSION_ID" ]); }
say() { if [ "$2" = 0 ]; then echo "done $1"; else echo "${3:-failed} $1"; fi; }
while [ $# -gt 1 ]; do
  n=$1 what=$2 name=$3; shift 3
  echo "begin $n $what"
  case $what in
    reset) systemctl reset-failed -- "$name" >&2; say "$n" $?;;
    restart) systemctl is-failed --quiet -- "$name" && systemctl restart -- "$name" >&2; sleep 3; systemctl is-active --quiet -- "$name"; say "$n" $? still-failing;;
    reinstall) rpm -q -- "$name" >&2 && dnf5 -y reinstall -- "$name" >&2; say "$n" $?;;
    remove) set -f; orphans "$name" && dnf5 -y remove --no-autoremove -- $name >&2; say "$n" $?;;
    release) newer "$name" && dnf5 -y system-upgrade download --releasever="$name" >&2; say "$n" $? release-failed;;
    release-start) dnf5 -y system-upgrade reboot >&2; say "$n" $? release-failed;;
    trim) systemctl enable --now fstrim.timer >&2; say "$n" $?;;
    vmware) vmware-modconfig --console --install-all >&2 && systemctl restart vmware.service >&2; say "$n" $? still-failing;;
    coredumps) find /var/lib/systemd/coredump -xdev -type f -name 'core.*' -delete; say "$n" $?;;
    packages) ( @packages@ ) >&2; say "$n" $?;;
    journal) ( @journal@ ) >&2; say "$n" $?;;
    snaps) ( @snaps@ ) >&2; say "$n" $?;;
  esac
done
"#;

    /// The script with the texts that "Clean up" uses as well.
    pub fn script() -> String {
        ["packages", "journal", "snaps"]
            .iter()
            .fold(SCRIPT.to_string(), |s, a| {
                let text = crate::cleanup::system_script(a).unwrap_or("exit 1");
                s.replace(&format!("@{a}@"), &format!("\n{text}\n"))
            })
    }

    /// What the script does for a point: an action and its names.
    pub fn orders(p: &Point) -> (&'static str, Vec<String>) {
        let name = || p.name.clone().into_iter().collect();
        let list = || p.list.clone();
        match p.kind {
            "leftovers" => ("reset", list()),
            "service" => ("restart", name()),
            "crash" => ("reinstall", list()),
            "orphans" => ("remove", vec![p.list.join(" ")]),
            "release" => ("release", name()),
            "release-start" => ("release-start", vec!["-".into()]),
            "trim" => ("trim", vec!["-".into()]),
            "vmware" => ("vmware", vec!["-".into()]),
            "coredumps" => ("coredumps", vec!["-".into()]),
            "packages" => ("packages", vec!["-".into()]),
            "journal" => ("journal", vec!["-".into()]),
            "snaps" => ("snaps", vec!["-".into()]),
            _ => ("", Vec::new()),
        }
    }

    /// What a line of the script or its programs says about the progress.
    pub fn activity(line: &str, now: &mut (usize, &'static str)) -> Option<(usize, Activity)> {
        if let Some(rest) = line.strip_prefix("begin ") {
            let (n, what) = rest.split_once(' ')?;
            now.0 = n.parse().ok()?;
            now.1 = match what {
                "release" => "download",
                "remove" | "packages" | "journal" | "snaps" | "coredumps" => "clean",
                "reinstall" => "install",
                _ => "work",
            };
            return Some((now.0, Activity::new(now.1)));
        }
        crate::progress::dnf(line, now.1).map(|a| (now.0, a))
    }

    pub fn as_root(
        points: &[&Point],
        report: &dyn Fn(usize, Activity),
    ) -> BTreeMap<String, String> {
        let mut args = Vec::new();
        for (n, p) in points.iter().enumerate() {
            let (what, names) = orders(p);
            for name in names {
                args.extend([n.to_string(), what.into(), name]);
            }
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let detail = json!({ "steps": points.iter().map(|p| p.kind).collect::<Vec<_>>() });
        let mut now = (0, "work");
        let out = crate::elevate::run("optimize", &args, b"", 4 * 3600, detail, |l| {
            if let Some((n, a)) = activity(l, &mut now) {
                report(n, a);
            }
        });
        let text = match out {
            // A closed dialog is no failure: the steps stay to do.
            Ok(o) if o.cancelled() => return BTreeMap::new(),
            // Only the answers of the script; "begin" says the order.
            Ok(o) => (o.stdout.lines())
                .filter(|l| !l.starts_with("begin "))
                .collect::<Vec<_>>()
                .join("\n"),
            Err(_) => String::new(),
        };
        let result = |n: usize| {
            let mine: Vec<&str> = (text.lines())
                .filter_map(|l| l.split_once(' '))
                .filter(|(_, i)| *i == n.to_string())
                .map(|(r, _)| r)
                .collect();
            let bad = mine.iter().find(|r| **r != "done");
            bad.or(mine.first()).map_or("failed", |r| r).to_string()
        };
        let list = points.iter().enumerate();
        list.map(|(n, p)| (p.id.clone(), result(n))).collect()
    }

    // ---------------------------------------------------------- Autostart

    fn user_dir() -> Option<PathBuf> {
        Some(crate::paths::config_home().ok()?.join("autostart"))
    }

    fn system_dir() -> PathBuf {
        PathBuf::from("/etc/xdg/autostart")
    }

    fn value<'t>(text: &'t str, key: &str) -> Option<&'t str> {
        let main = text.split("\n[").next()?;
        let line = main
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
        line.map(str::trim)
    }

    /// What starts at login: the own entries, and those of the system that
    /// were switched off here.
    pub fn autostart() -> Vec<Value> {
        let Some(dir) = user_dir() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            let Ok(text) = std::fs::read_to_string(e.path()) else {
                continue;
            };
            if file.ends_with(".desktop") {
                out.push(json!({
                    "file": file, "name": value(&text, "Name").unwrap_or(&file),
                    "icon": value(&text, "Icon"), "command": value(&text, "Exec"),
                    "on": value(&text, "Hidden") != Some("true"),
                }));
            }
        }
        out.sort_by_key(|e| e["name"].to_string().to_lowercase());
        out
    }

    /// Entries that start the same command again; the first one stays.
    pub fn duplicates(entries: &[Value]) -> Vec<String> {
        let mut seen: Vec<&Value> = Vec::new();
        let mut out = Vec::new();
        for e in entries.iter().filter(|e| e["on"] == true) {
            if e["command"].is_null() {
                continue;
            }
            if seen.contains(&&e["command"]) {
                out.extend(e["file"].as_str().map(str::to_string));
            } else {
                seen.push(&e["command"]);
            }
        }
        out
    }

    /// Switches with `Hidden=true`, as the desktop does. The entry stays.
    pub fn set_autostart(file: &str, on: bool) -> Result<(), String> {
        let plain = file.ends_with(".desktop") && !file.contains(['/', '\0']);
        let dir = user_dir().filter(|_| plain).ok_or("unknown entry")?;
        let path = dir.join(file);
        let text = std::fs::read_to_string(&path)
            .or_else(|_| std::fs::read_to_string(system_dir().join(file)))
            .map_err(|_| "unknown entry")?;
        let text = hidden(&text, !on).ok_or("unknown entry")?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // A rename never leaves half a file behind.
        let new = dir.join(format!(".{file}.new"));
        std::fs::write(&new, text)
            .and_then(|()| std::fs::rename(&new, &path))
            .map_err(|e| e.to_string())
    }

    pub fn hidden(text: &str, yes: bool) -> Option<String> {
        let start = text.find("[Desktop Entry]")? + "[Desktop Entry]".len();
        let (head, rest) = text.split_at(start);
        let end = rest.find("\n[").unwrap_or(rest.len());
        let (main, tail) = rest.split_at(end);
        let kept: Vec<&str> = (main.split('\n'))
            .filter(|l| !l.starts_with("Hidden="))
            .collect();
        let mark = if yes { "\nHidden=true" } else { "" };
        Some(format!("{head}{mark}{}{tail}", kept.join("\n")))
    }

    // -------------------------------------------------------------- Power

    /// The active power profile and all there are.
    pub fn power() -> Option<(String, Vec<String>)> {
        if testing() {
            return None;
        }
        let get = |what: &str| -> Option<Value> {
            let args = [&["--json=short", "get-property"][..], &UPOWER, &[what]].concat();
            let v: Value = serde_json::from_str(&run("busctl", &args, 5).ok()?).ok()?;
            Some(v["data"].clone())
        };
        let active = get("ActiveProfile")?.as_str()?.to_string();
        let all = get("Profiles")?;
        let name = |p: &Value| p["Profile"]["data"].as_str().map(str::to_string);
        Some((active, all.as_array()?.iter().filter_map(name).collect()))
    }

    pub fn set_power(profile: &str) -> Result<(), String> {
        let known = power().is_some_and(|(_, all)| all.iter().any(|p| p == profile));
        if !known {
            return Err("unknown profile".into());
        }
        let args = [
            &["set-property"][..],
            &UPOWER,
            &["ActiveProfile", "s", profile],
        ]
        .concat();
        quiet("busctl", &args, 10)
    }

    /// Opens the updates of the software center.
    pub fn open(kind: &str) -> Result<(), String> {
        if !matches!(kind, "firmware" | "system") {
            return Err("unknown page".into());
        }
        for (program, args) in [
            ("/usr/bin/plasma-discover", ["--mode", "update"]),
            ("/usr/bin/gnome-software", ["--mode", "updates"]),
        ] {
            if exists(program) && !testing() {
                let mut child = crate::platform::spawn_detached(Command::new(program).args(args))
                    .map_err(|e| e.to_string())?;
                std::thread::spawn(move || child.wait());
                return Ok(());
            }
        }
        Err("no software center found".into())
    }

    pub fn restart() -> Result<(), String> {
        quiet("systemctl", &["reboot"], 60)
    }
}

#[cfg(windows)]
mod os {
    use super::*;

    /// Windows has its own pages for these.
    const PAGES: [(&str, &str, &str); 5] = [
        ("current", "system", "ms-settings:windowsupdate"),
        (
            "current",
            "drivers",
            "ms-settings:windowsupdate-optionalupdates",
        ),
        ("old", "storage", "ms-settings:storagesense"),
        ("fast", "autostart", "ms-settings:startupapps"),
        ("fast", "power", "ms-settings:powersleep"),
    ];

    pub fn look(points: &mut Vec<Point>) {
        points.extend(PAGES.map(|(section, kind, _)| point(section, kind, true)));
    }

    pub fn needs_root(_p: &Point) -> bool {
        false
    }

    pub fn act(_p: &Point, _report: &dyn Fn(Activity)) -> Result<(), String> {
        Err("failed".into())
    }

    pub fn as_root(
        _points: &[&Point],
        _report: &dyn Fn(usize, Activity),
    ) -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    pub fn autostart() -> Vec<Value> {
        Vec::new()
    }

    pub fn set_autostart(_file: &str, _on: bool) -> Result<(), String> {
        Err("unknown entry".into())
    }

    pub fn power() -> Option<(String, Vec<String>)> {
        None
    }

    pub fn set_power(_profile: &str) -> Result<(), String> {
        Err("unknown profile".into())
    }

    pub fn open(kind: &str) -> Result<(), String> {
        let page = PAGES.iter().find(|p| p.1 == kind).ok_or("unknown page")?;
        if !testing() {
            crate::platform::open_link(page.2)?;
        }
        Ok(())
    }

    pub fn restart() -> Result<(), String> {
        open("system")
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A run says its steps, the current one, when they began and what the
    /// current one does; the interfaces hear of it at most three times a second.
    #[test]
    fn a_run_tells_its_progress() {
        let o = Optimize::new(Clients::default());
        {
            let mut s = o.lock();
            s.steps = vec!["flatpak".into(), "system".into()];
            s.job = Some("run");
            s.started = Some(1);
        }
        o.step("system");
        o.report(Activity {
            share: Some(0.5),
            n: Some(3),
            of: Some(6),
            ..Activity::new("download")
        });
        // Too soon for the interfaces, but kept for the next look.
        o.report(Activity::new("install"));
        let r = o.request("systems.optimize.result", &Value::Null).unwrap();
        assert_eq!(r["steps"], json!(["flatpak", "system"]));
        assert_eq!((&r["step"], &r["started"]), (&json!("system"), &json!(1)));
        assert!(r["step_started"].as_i64().is_some_and(|t| t > 1));
        assert_eq!(r["activity"]["key"], json!("install"));
        assert!(r["now"].as_i64().is_some());
    }

    #[test]
    fn updates_are_read_from_the_package_tool() {
        let text = "Transaction:\tGetting updates\nStatus: \tFinished\nResults:\n\
                    Security    \twine-11.23-1.fc44.x86_64 (updates)\n\
                    Normal      \tqt6-6.11.2-4.fc44.noarch (updates)\n";
        assert_eq!(
            os::updates(text),
            ["wine-11.23-1.fc44.x86_64", "qt6-6.11.2-4.fc44.noarch"]
        );
        assert!(os::updates("There are no updates available.").is_empty());
    }

    /// The Flatpaks of Fedora come from an OCI registry.
    #[test]
    fn oci_updates_of_the_same_version_are_none() {
        let remotes = "fedora\toci\nflathub\t\n";
        let installed =
            "org.gnome.SoundRecorder\tstable\t43.beta\norg.fedoraproject.Platform\tf45\t45\n";
        let updates = "org.gnome.SoundRecorder\tstable\t43.beta\tfedora\n\
                       org.fedoraproject.Platform\tf45\t46\tfedora\n\
                       org.fedoraproject.Gtk3theme.Breeze\t3.22\t\tfedora\n\
                       com.discordapp.Discord\tstable\t0.1\tflathub\n";
        assert_eq!(
            os::flatpak_updates(updates, installed, remotes),
            ["org.fedoraproject.Platform", "com.discordapp.Discord"]
        );
    }

    #[test]
    fn only_finished_releases_count() {
        let list = r#"[{"version":"44"},{"version":"46 Beta"},{"version":"45"}]"#;
        assert_eq!(os::newest(list), Some(45));
        assert_eq!(os::newest("<html>"), None);
    }

    /// Copies that failed next to a running program are no problem of it.
    #[test]
    fn only_real_crashes_count() {
        let crash = |exe: &str, time: u64| json!({ "exe": exe, "time": time });
        let mut list: Vec<Value> = (100..110)
            .map(|t| crash("/usr/libexec/portal", t))
            .collect();
        list.extend((100..104).map(|t| crash("/usr/bin/game", t)));
        list.push(crash("/usr/bin/once", 100));
        let running = BTreeMap::from([
            ("/usr/libexec/portal".to_string(), 50),
            // Started again after it crashed.
            ("/usr/bin/game".to_string(), 200),
        ]);
        let found = os::often(&json!(list).to_string(), &running);
        assert_eq!(found, [("/usr/bin/game".to_string(), 4)]);
        assert!(os::often("", &running).is_empty());
    }

    #[test]
    fn names_for_the_script_are_plain() {
        for name in [
            "vmware.service",
            r"app-x\x2dy@autostart.service",
            "gcc-c++-0:15~rc1-1.x86_64",
        ] {
            assert!(os::is_name(name), "{name}");
        }
        for name in ["", "-rf", "a b", "a;b", "$(id)", "a/b", "a\nb"] {
            assert!(!os::is_name(name), "{name}");
        }
        assert!(os::is_leftover("run-p1-i2.scope") && !os::is_leftover("vmware.service"));
    }

    /// The script is complete and valid, and arguments stay arguments.
    #[test]
    fn the_script_is_valid() {
        let text = os::script();
        assert!(!text.contains("@packages@") && text.contains("vacuum-size"));
        let sh = |args: &[&str]| {
            let out = std::process::Command::new("/bin/sh").args(args).output();
            out.unwrap()
        };
        assert!(sh(&["-n", "-c", &text]).status.success());
        let out = sh(&["-c", &text, "sh", "0", "nothing", "$(echo bad)"]);
        // Only the line that names the step; the argument is never run.
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "begin 0 nothing\n");
    }

    /// Root changes only what Optimize can have found.
    #[test]
    fn the_script_checks_the_findings_itself() {
        let dir = std::env::temp_dir().join(format!("tuxhub-optimize-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("log");
        for (name, body) in [
            (
                "systemctl",
                r#"case $1 in is-failed) [ "$4" = bad.service ];; esac"#,
            ),
            (
                "dnf5",
                r#"case "$*" in *repoquery*) printf 'old-0:1-1.x86_64\nolder-0:1-1.noarch\n';; esac"#,
            ),
            ("rpm", r#"[ "$3" = glibc ]"#),
            ("sleep", ""),
        ] {
            let text = format!(
                "#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}\n",
                log.display()
            );
            std::fs::write(dir.join(name), text).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(dir.join(name), mode).unwrap();
        }
        // Not the system's own version: other systems than Fedora count differently.
        let version = dir.join("os-release");
        std::fs::write(&version, "VERSION_ID=45\n").unwrap();
        let text = os::script()
            .replace("PATH=", &format!("PATH={}:", dir.display()))
            .replace("/etc/os-release", &version.display().to_string());
        let run = |what: &str, name: &str| {
            std::fs::write(&log, "").unwrap();
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &text, "sh", "0", what, name])
                .output()
                .unwrap();
            assert!(out.status.success());
            std::fs::read_to_string(&log).unwrap()
        };
        for (what, name, runs) in [
            ("restart", "bad.service", "systemctl restart -- bad.service"),
            ("reinstall", "glibc", "dnf5 -y reinstall -- glibc"),
            (
                "remove",
                "old-0:1-1.x86_64 older-0:1-1.noarch",
                "dnf5 -y remove --no-autoremove -- old-0:1-1.x86_64 older-0:1-1.noarch",
            ),
            (
                "release",
                "9999",
                "dnf5 -y system-upgrade download --releasever=9999",
            ),
        ] {
            let calls = run(what, name);
            assert!(calls.contains(runs), "{what}: {calls}");
        }
        for (what, name, never) in [
            ("restart", "debug-shell.service", "systemctl restart"),
            ("reinstall", "own.rpm", "reinstall"),
            ("remove", "old-0:1-1.x86_64 sudo", "remove"),
            ("release", "1", "download"),
            ("release", "45", "download"),
            ("release", "rawhide", "download"),
        ] {
            let calls = run(what, name);
            assert!(!calls.contains(never), "{what}: {calls}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_script_tells_which_step_runs() {
        let mut now = (0, "work");
        let (n, a) = os::activity("begin 2 release", &mut now).unwrap();
        assert_eq!((n, a.key), (2, "download"));
        let (n, a) = os::activity("[ 5/50] kernel-7.4.0 100% | 9 MiB/s", &mut now).unwrap();
        assert_eq!((n, a.key, a.n, a.of), (2, "download", Some(5), Some(50)));
        assert_eq!(os::activity("done 2", &mut now), None);
    }

    #[test]
    fn autostart_entries_are_switched_and_kept() {
        let text = "[Desktop Entry]\nName=A\nExec=a\n\n[Desktop Action x]\nHidden=no\n";
        let off = os::hidden(text, true).unwrap();
        assert!(off.starts_with("[Desktop Entry]\nHidden=true\nName=A\n"));
        assert!(off.ends_with("[Desktop Action x]\nHidden=no\n"));
        assert_eq!(os::hidden(&off, false).unwrap(), text);
        assert_eq!(os::hidden("nothing", true), None);
        let e = |file: &str, command: &str, on: bool| json!({ "file": file, "command": command, "on": on });
        let list = [
            e("a", "x", true),
            e("b", "x", true),
            e("c", "y", true),
            e("d", "y", false),
        ];
        assert_eq!(os::duplicates(&list), ["b"]);
    }
}
