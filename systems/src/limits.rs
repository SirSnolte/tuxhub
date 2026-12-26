//! Applies limits to the processes of programs, in a thread of its own,
//! because systemd and the helper may take a moment.
//!
//! Linux moves the processes into a systemd scope next to the other apps
//! (`app.slice/tuxhub-prog-<id>.scope`) and sets its properties; that needs
//! no administrator rights and can be undone, also for a raised priority.
//! Windows uses a job object per program. Cores are set per process.

use crate::engine::model::{NetMode, Priority};
use crate::engine::state::Limits;
use crate::helper;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Network rules are renewed this often, for new ports and after a restart
/// of the helper.
const RENEW: Duration = Duration::from_secs(10);

/// Limits and own processes of each program.
pub type Wanted = BTreeMap<String, (Limits, Vec<u32>)>;
type Traffic = Arc<Mutex<Option<(Instant, BTreeMap<String, f64>)>>>;
type Errors = Arc<Mutex<BTreeMap<String, String>>>;

pub struct Limiter {
    /// `None` once the limiter ends.
    tx: Option<Sender<(Wanted, Option<Sender<()>>)>>,
    thread: Option<JoinHandle<()>>,
    keep_net: Arc<AtomicBool>,
    traffic: Traffic,
    last: Wanted,
    errors: Errors,
}

impl Default for Limiter {
    fn default() -> Self {
        let (tx, rx) = channel::<(Wanted, Option<Sender<()>>)>();
        let errors = Errors::default();
        let shared = errors.clone();
        let (traffic, keep_net) = (Traffic::default(), Arc::new(AtomicBool::new(false)));
        let (counted, keep) = (traffic.clone(), keep_net.clone());
        let thread = std::thread::spawn(move || {
            let mut os = os::Os::start();
            let mut wanted = Wanted::new();
            let mut had_net = true;
            loop {
                let mut acks = Vec::new();
                match rx.recv_timeout(RENEW) {
                    Ok((w, ack)) => {
                        wanted = w;
                        acks.extend(ack);
                        // Only the newest state matters.
                        while let Ok((w, ack)) = rx.try_recv() {
                            wanted = w;
                            acks.extend(ack);
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        // The service ends: take everything back.
                        for p in os.programs().collect::<Vec<_>>() {
                            let _ = os.apply(&p, &Limits::default(), &[]);
                        }
                        if had_net && !keep.load(Ordering::Relaxed) {
                            let _ = helper::apply_net(&[]);
                        }
                        return;
                    }
                }
                let mut failed = BTreeMap::new();
                let known: Vec<String> =
                    os.programs().filter(|p| !wanted.contains_key(p)).collect();
                for p in known {
                    let _ = os.apply(&p, &Limits::default(), &[]);
                }
                for (p, (l, pids)) in &wanted {
                    if let Err(e) = os.apply(p, l, pids) {
                        failed.insert(p.clone(), e);
                    }
                }
                let rules: Vec<(&str, NetMode, &[u32])> = wanted
                    .iter()
                    .filter_map(|(p, (l, pids))| Some((p.as_str(), l.net?, pids.as_slice())))
                    .collect();
                if !rules.is_empty() || had_net {
                    let result = helper::apply_net(&rules);
                    had_net = !rules.is_empty();
                    #[cfg(windows)]
                    for (p, mode, _) in &rules {
                        if *mode != NetMode::Count
                            && let Some(e) = helper::uncovered(p)
                        {
                            failed.entry(p.to_string()).or_insert(e);
                        }
                    }
                    if let Err(e) = result {
                        for (p, ..) in rules {
                            failed.entry(p.to_string()).or_insert_with(|| e.clone());
                        }
                    }
                }
                let sum = |v: &serde_json::Value| {
                    v["in"].as_f64().unwrap_or(0.0) + v["out"].as_f64().unwrap_or(0.0)
                };
                *counted.lock().unwrap() = had_net.then(helper::counters).flatten().and_then(|c| {
                    Some((
                        Instant::now(),
                        c.as_object()?
                            .iter()
                            .map(|(k, v)| (k.clone(), sum(v)))
                            .collect(),
                    ))
                });
                *shared.lock().unwrap() = failed;
                for a in acks {
                    let _ = a.send(());
                }
            }
        });
        Self {
            tx: Some(tx),
            thread: Some(thread),
            keep_net,
            traffic,
            last: Wanted::new(),
            errors,
        }
    }
}

impl Limiter {
    /// Sets the state to reach; `ack` is told when it was applied.
    pub fn set(&mut self, wanted: Wanted, ack: Option<Sender<()>>) {
        if ack.is_some() || wanted != self.last {
            self.last = wanted.clone();
            if let Some(tx) = &self.tx {
                let _ = tx.send((wanted, ack));
            }
        }
    }

    pub fn traffic(&self) -> Option<(Instant, BTreeMap<String, f64>)> {
        self.traffic.lock().unwrap().clone()
    }

    pub fn keep_network(&mut self) {
        self.keep_net.store(true, Ordering::Relaxed);
    }

    /// Why the limits of programs could not be applied.
    pub fn errors(&self) -> BTreeMap<String, String> {
        self.errors.lock().unwrap().clone()
    }
}

impl Drop for Limiter {
    /// Gives the thread a moment to take the limits back.
    fn drop(&mut self) {
        self.tx = None;
        let end = Instant::now() + Duration::from_secs(3);
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Share of the processor compared to other apps, which have 100.
#[cfg_attr(windows, allow(dead_code))]
fn weight(p: Option<Priority>) -> u64 {
    match p {
        Some(Priority::Low) => 10,
        Some(Priority::BelowNormal) => 40,
        None => 100,
        Some(Priority::AboveNormal) => 300,
        Some(Priority::High) => 1000,
    }
}

#[cfg(unix)]
mod os {
    use super::*;
    use std::collections::BTreeSet;
    use zbus::Variant as Value;

    #[derive(Default)]
    struct Applied {
        props: Vec<(&'static str, u64)>,
        cores: Option<Vec<u16>>,
        /// Processes whose cores were set.
        pinned: BTreeSet<u32>,
    }

    #[derive(Default)]
    pub struct Os {
        done: BTreeMap<String, Applied>,
        conn: Option<zbus::Connection>,
    }

    fn unit(program: &str) -> String {
        format!("tuxhub-prog-{program}.scope")
    }

    fn in_unit(pid: u32, unit: &str) -> Option<bool> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
        Some(text.trim().ends_with(&format!("/{unit}")))
    }

    /// Folder of a program's scope.
    fn folder(program: &str) -> std::path::PathBuf {
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        std::path::Path::new("/sys/fs/cgroup").join(helper::rules::cgroup(uid, program))
    }

    impl Os {
        /// Knows the scopes a crashed service left, so they are reset when
        /// no automation wants them.
        pub fn start() -> Self {
            let mut os = Self::default();
            // A test must not touch the scopes of the real service.
            if helper::test_socket().is_some() {
                return os;
            }
            let scopes = folder("x").parent().map(std::fs::read_dir);
            for e in scopes.into_iter().flatten().flatten().flatten() {
                let name = e.file_name();
                let program = name
                    .to_str()
                    .and_then(|n| n.strip_prefix("tuxhub-prog-")?.strip_suffix(".scope"));
                if let Some(p) = program {
                    os.done.insert(
                        p.into(),
                        Applied {
                            props: vec![("", 0)],
                            ..Applied::default()
                        },
                    );
                }
            }
            os
        }

        pub fn programs(&self) -> impl Iterator<Item = String> {
            self.done.keys().cloned().collect::<Vec<_>>().into_iter()
        }

        pub fn apply(&mut self, program: &str, l: &Limits, pids: &[u32]) -> Result<(), String> {
            let mut done = self.done.remove(program).unwrap_or_default();
            let result = self.scope(program, l, pids, &mut done);
            set_cores(l, pids, &mut done);
            let keep = *l != Limits::default();
            if keep {
                self.done.insert(program.to_string(), done);
            }
            result
        }

        fn scope(
            &mut self,
            program: &str,
            l: &Limits,
            pids: &[u32],
            done: &mut Applied,
        ) -> Result<(), String> {
            let needed =
                l.ram.is_some() || l.cpu.is_some() || l.priority.is_some() || l.net.is_some();
            if !needed && done.props.is_empty() {
                return Ok(());
            }
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get()) as u64;
            let props = vec![
                ("MemoryMax", l.ram.unwrap_or(u64::MAX)),
                // Without this, the limit would only move memory to swap.
                ("MemorySwapMax", if l.ram.is_some() { 0 } else { u64::MAX }),
                (
                    "CPUQuotaPerSecUSec",
                    l.cpu.map_or(u64::MAX, |p| u64::from(p) * threads * 10_000),
                ),
                ("CPUWeight", weight(l.priority)),
            ];
            let unit = unit(program);
            let outside: Vec<u32> = if needed {
                pids.iter()
                    .copied()
                    .filter(|p| in_unit(*p, &unit) == Some(false))
                    .collect()
            } else {
                Vec::new()
            };
            if outside.is_empty() && props == done.props {
                return Ok(());
            }
            // Also when only a leftover process is in it.
            let exists = folder(program).is_dir();
            if needed && outside.is_empty() && !exists {
                // Not running: a new scope gets its properties later.
                done.props.clear();
                return Ok(());
            }
            let conn = match &self.conn {
                Some(c) => c.clone(),
                None => zbus::block_on(zbus::Connection::session()).map_err(|e| e.to_string())?,
            };
            self.conn = Some(conn.clone());
            zbus::block_on(async {
                let list = || {
                    props
                        .iter()
                        .map(|(k, v)| (*k, Value::from(*v)))
                        .collect::<Vec<_>>()
                };
                if exists || !needed {
                    let r = call(&conn, "SetUnitProperties", &(unit.as_str(), true, list())).await;
                    if needed {
                        r?;
                    }
                    if !outside.is_empty() {
                        call(
                            &conn,
                            "AttachProcessesToUnit",
                            &(unit.as_str(), "", outside),
                        )
                        .await?;
                    }
                } else if !outside.is_empty() {
                    let mut p = list();
                    p.push(("PIDs", Value::from(outside.clone())));
                    p.push(("Slice", Value::from("app.slice")));
                    // systemd only adds processes to delegated units.
                    p.push(("Delegate", Value::from(true)));
                    p.push(("CollectMode", Value::from("inactive-or-failed")));
                    let none: Vec<(&str, Vec<(&str, Value)>)> = Vec::new();
                    call(
                        &conn,
                        "StartTransientUnit",
                        &(unit.as_str(), "fail", p, none),
                    )
                    .await?;
                }
                Ok::<(), String>(())
            })?;
            // systemd moves the processes a moment later.
            for _ in 0..100 {
                if !needed || pids.iter().all(|p| in_unit(*p, &unit) != Some(false)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            done.props = if needed { props } else { Vec::new() };
            Ok(())
        }
    }

    async fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(
        conn: &zbus::Connection,
        method: &str,
        body: &B,
    ) -> Result<(), String> {
        conn.call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            method,
            body,
        )
        .await
        .map(|_| ())
        .map_err(|e| format!("systemd: {e}"))
    }

    fn set_cores(l: &Limits, pids: &[u32], done: &mut Applied) {
        let old = if l.cores != done.cores {
            std::mem::take(&mut done.pinned)
        } else {
            BTreeSet::new()
        };
        if l.cores.is_none() && done.cores.is_none() {
            return;
        }
        let all = std::thread::available_parallelism().map_or(1, |n| n.get()) as u16;
        let cores = l
            .cores
            .clone()
            .unwrap_or_else(|| (0..all.max(1024)).collect());
        // SAFETY: the set is plain data; every core number is below 1024.
        let set = unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            cores
                .iter()
                .filter(|c| **c < 1024)
                .for_each(|c| libc::CPU_SET(usize::from(*c), &mut set));
            set
        };
        // A release covers the processes that were pinned.
        let targets: BTreeSet<u32> = pids.iter().copied().chain(old).collect();
        for pid in &targets {
            if !done.pinned.insert(*pid) {
                continue;
            }
            for t in std::fs::read_dir(format!("/proc/{pid}/task"))
                .into_iter()
                .flatten()
                .flatten()
            {
                if let Some(tid) = t.file_name().to_str().and_then(|t| t.parse().ok()) {
                    // SAFETY: `set` is valid for the given size.
                    unsafe { libc::sched_setaffinity(tid, size_of::<libc::cpu_set_t>(), &set) };
                }
            }
        }
        done.pinned.retain(|p| pids.contains(p));
        done.cores = l.cores.clone();
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::collections::BTreeSet;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::*;

    struct Applied {
        job: OwnedHandle,
        limits: Limits,
        members: BTreeSet<u32>,
        in_job: BTreeSet<u32>,
    }

    #[derive(Default)]
    pub struct Os {
        done: BTreeMap<String, Applied>,
    }

    impl Os {
        pub fn start() -> Self {
            Self::default()
        }

        pub fn programs(&self) -> impl Iterator<Item = String> {
            self.done
                .iter()
                .filter(|(_, d)| d.limits != Limits::default())
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>()
                .into_iter()
        }

        pub fn apply(&mut self, program: &str, l: &Limits, pids: &[u32]) -> Result<(), String> {
            let error = |what: &str| format!("{what}: {}", std::io::Error::last_os_error());
            if !self.done.contains_key(program) {
                // SAFETY: an unnamed job; the handle is owned below. A job
                // stays, as processes cannot leave it; only its limits change.
                let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
                if h.is_null() {
                    return Err(error("job"));
                }
                // SAFETY: `h` is a new, valid handle.
                let job = unsafe { OwnedHandle::from_raw_handle(h) };
                self.done.insert(
                    program.into(),
                    Applied {
                        job,
                        limits: Limits::default(),
                        members: BTreeSet::new(),
                        in_job: BTreeSet::new(),
                    },
                );
            }
            let d = self.done.get_mut(program).expect("inserted above");
            let job = d.job.as_raw_handle();
            if d.limits.ram != l.ram || d.limits.cpu != l.cpu {
                // SAFETY: the structures are plain data with their own size.
                unsafe {
                    let mut e: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                    if let Some(ram) = l.ram {
                        e.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY;
                        e.JobMemoryLimit = ram as usize;
                    }
                    let mut c: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = std::mem::zeroed();
                    if let Some(cpu) = l.cpu {
                        c.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE
                            | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
                        c.Anonymous.CpuRate = cpu * 100;
                    }
                    let a = SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&raw const e).cast(),
                        size_of_val(&e) as u32,
                    );
                    let b = SetInformationJobObject(
                        job,
                        JobObjectCpuRateControlInformation,
                        (&raw const c).cast(),
                        size_of_val(&c) as u32,
                    );
                    if a == 0 || (b == 0 && l.cpu.is_some()) {
                        return Err(error("limit"));
                    }
                }
            }
            let changed = d.limits != *l;
            let mut result = Ok(());
            // A release covers the processes that had limits.
            let released = *l == Limits::default();
            let targets: BTreeSet<u32> = pids
                .iter()
                .copied()
                .chain(d.members.iter().copied().filter(|_| released))
                .collect();
            for pid in &targets {
                let new = !d.members.contains(pid);
                if !new && !changed {
                    continue;
                }
                // SAFETY: the process handle is checked and closed by its owner.
                unsafe {
                    let h = OpenProcess(
                        PROCESS_SET_QUOTA
                            | PROCESS_TERMINATE
                            | PROCESS_SET_INFORMATION
                            | PROCESS_QUERY_LIMITED_INFORMATION,
                        0,
                        *pid,
                    );
                    if h.is_null() {
                        if !released {
                            result = Err(error("process"));
                        }
                        continue;
                    }
                    let _close = OwnedHandle::from_raw_handle(h);
                    if (l.ram.is_some() || l.cpu.is_some())
                        && d.in_job.insert(*pid)
                        && AssignProcessToJobObject(job, h) == 0
                    {
                        d.in_job.remove(pid);
                        result = Err(error("limit"));
                    }
                    if l.priority != d.limits.priority || (new && l.priority.is_some()) {
                        SetPriorityClass(
                            h,
                            match l.priority {
                                Some(Priority::Low) => IDLE_PRIORITY_CLASS,
                                Some(Priority::BelowNormal) => BELOW_NORMAL_PRIORITY_CLASS,
                                None => NORMAL_PRIORITY_CLASS,
                                Some(Priority::AboveNormal) => ABOVE_NORMAL_PRIORITY_CLASS,
                                Some(Priority::High) => HIGH_PRIORITY_CLASS,
                            },
                        );
                    }
                    if l.cores != d.limits.cores || (new && l.cores.is_some()) {
                        let (mut own, mut all) = (0usize, 0usize);
                        GetProcessAffinityMask(h, &mut own, &mut all);
                        let mask = l.cores.as_ref().map_or(all, |c| {
                            c.iter()
                                .filter(|c| **c < 64)
                                .fold(0, |m, c| m | 1usize << *c)
                                & all
                        });
                        if mask != 0 {
                            SetProcessAffinityMask(h, mask);
                        }
                    }
                }
            }
            d.members = pids.iter().copied().collect();
            d.in_job.retain(|p| pids.contains(p));
            d.limits = l.clone();
            result
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Cores need no systemd: a child is pinned and released again.
    #[test]
    fn cores_are_set_and_released() {
        let mut child = std::process::Command::new("sleep")
            .arg("20")
            .spawn()
            .unwrap();
        let allowed = |pid: u32| {
            let s = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
            s.lines()
                .find_map(|l| {
                    l.strip_prefix("Cpus_allowed_list:")
                        .map(|v| v.trim().to_string())
                })
                .unwrap()
        };
        let before = allowed(child.id());
        let mut os = os::Os::default();
        os.apply(
            "x",
            &Limits {
                cores: Some(vec![0]),
                ..Limits::default()
            },
            &[child.id()],
        )
        .unwrap();
        assert_eq!(allowed(child.id()), "0");
        // As in the service: a released program comes without processes.
        os.apply("x", &Limits::default(), &[]).unwrap();
        assert_eq!(allowed(child.id()), before);
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
